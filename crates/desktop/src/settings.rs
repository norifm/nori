//! Settings pages: the core's (`settings_pages`, desktop client), worded and drawn. Rows report back the
//! setting name and the picked value.

use crate::i18n_gen::{tr, tr_plural};
use std::collections::{HashMap, HashSet};
use nori_core::numbers::{self, POINT};
use nori_core::settings::{season_follow_value, season_of, EqLevel, Level, StoredPrefs, ThemeSeason};
use nori_core::settings_model::{self, EqStatus, KeyAction, SettingKind, SettingsState};
use nori_core::settings_pages::{self, PageFacts, RowItem, SectionId, SettingsAction, SettingsClient, SettingsLink, SettingsNote, SettingsPage, SettingsRow};
use slint::{ModelRc, SharedString, VecModel};

use nori_look::theme;

use nori_core::providers::flow::{WelcomeChoices, WelcomeService, WelcomeSource};
use nori_core::providers::Kinds;
use nori_core::settings::{ProfileIcon, ProfilePlace, SavedServer, ServerKind};
use nori_plugins::{AssetLine, AssetState, Category, ControlledDevice, Offer, OfferState, Offers, PluginCard, PluginRow, ReadmeBlock, Repo, RowKind, Value};

use crate::look::Today;
use crate::{words, Fold, IconChoice, IconPicker, Mark, MarkGlyph, PluginTool, PluginTop, SettingRow};

// Row kinds, as app.slint numbers them.
const HEADING: i32 = 0;
const TOGGLE: i32 = 1;
const CHOICE: i32 = 2;
const ACTION: i32 = 3;
const INFO: i32 = 4;
const SLIDER: i32 = 5;
pub(crate) const RANKED: i32 = 6;
pub(crate) const SERVER: i32 = 8;
const NOTE: i32 = 9;
const LINK: i32 = 11;
const BUTTON: i32 = 12;
/// The season tiles.
const SEASONS: i32 = 13;
/// What is stored, as a bar of its parts.
const USAGE: i32 = 15;
/// A plugin in a list: its tile and lines, then a switch or a button (`control`).
pub const PLUGIN: i32 = 17;
/// A plugin's README, block by block.
const README_HEADING: i32 = 18;
const README_TEXT: i32 = 19;
const README_ITEM: i32 = 20;
const README_CODE: i32 = 21;
/// One of a few, as chips sharing the row.
const SEGMENTS: i32 = 23;
/// Any of a few, as chips sharing the row, each lit while on (`lit`); a chip sends its `values` name.
const FLAGS: i32 = 24;
/// Opens a page of a plugin's: its label over its hint, a chevron at the end.
const PAGE: i32 = 25;
/// A fact: its title over its line, a word at its end (`button`), pressed where it has a name.
const FACT: i32 = 26;
/// Room between two plates of one group.
const SPACE: i32 = 29;
/// One of a few that need a line each: its name over what it means, checked while it is the one (`on`).
const PICK: i32 = 30;
/// A value typed in its row: the text in `detail`, its example in `button`, and what is wrong with it in
/// `line`. With `on` it takes the keys as it comes.
const INPUT: i32 = 31;
/// The page's main button, under a line (`detail`) saying what it is for.
const MAIN: i32 = 32;
/// Separate ranks keep a drag inside the account's role.
const LIBRARY_MEMBER: i32 = 33;
const PLAYBACK_MEMBER: i32 = 34;
/// A device of the group: pressed to rename it, its pencil at the end, where `enabled`.
const GROUP_DEVICE: i32 = 35;
/// A Home row shown: its switch, dragged to another place.
pub(crate) const HOME_ROW: i32 = 28;

/// The appearance row's name: the theme setting, offered as segments.
pub const APPEARANCE: &str = "appearance";

/// The `theme` value a pick stands for: Follow system, Day, Night or Midnight.
pub fn appearance_theme(pick: usize) -> &'static str {
    match pick {
        1 => "LIGHT",
        2 => "DARK",
        3 => "MIDNIGHT",
        _ => "SYSTEM",
    }
}

/// The season tiles and the "follow the seasons" switch under them.
struct Seasons {
    /// The tile worn (0 spring to 3 winter): the calendar's while following.
    worn: i32,
    following: bool,
    /// The switch's row name: the setting and the value flipping it sets ([`toggled`]).
    switch: String,
}

fn season_names() -> [&'static str; 4] {
    [tr("Spring"), tr("Summer"), tr("Autumn"), tr("Winter")]
}

fn seasons(p: &StoredPrefs, today: Today) -> Seasons {
    let now = theme::season_now(today.month, today.day, today.southern);
    let following = p.season == ThemeSeason::Follow;
    let worn = season_of(p.season).unwrap_or(now.season) as i32;
    let switch = format!("season={}", season_follow_value(!following, today.month, today.day, today.southern));
    Seasons { worn, following, switch }
}

/// Which appearance the settings stand for ([`appearance_theme`]'s pick).
fn appearance_pick(p: &StoredPrefs) -> i32 {
    use nori_core::settings::ThemeMode;
    match p.theme {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
        ThemeMode::Midnight => 3,
    }
}

/// Non-setting facts the pages show (sizes, counts, devices).
#[derive(Default, Clone)]
pub struct Facts {
    pub has_downloads: bool,
    pub indexed: (u32, u32, u32),
    /// Whether the server was asked for `folders`; before, those known last stay.
    pub asked: bool,
    pub stream_bytes: u64,
    pub cover_bytes: u64,
    pub lyrics_bytes: u64,
    /// Every profile's downloads: they share the computer's download folder.
    pub download_bytes: u64,
    pub all_download_songs: u32,
    /// Each profile with downloads (the id its rows are kept under) and what they hold.
    pub download_profiles: Vec<(String, u64)>,
    pub database_bytes: u64,
    pub folders: Vec<(String, String)>,
    pub devices: Vec<String>,
    pub device: String,
    /// The output playing now, as the engine names it. The selected device can be the system default.
    pub current_output: String,
    /// A sync of the library runs, and how far it is where it can say: followed by the app.
    pub syncing: bool,
    pub library_progress: Option<nori_core::providers::local::SyncProgress>,
    /// Changes waiting for the server, and dropped unsent.
    pub unsent: (u32, u32),
    /// What the open profile offers: a jam guest's settings are this computer's own.
    pub rules: nori_core::browse::ProfileRules,
    pub advanced_output_open: bool,
    pub sync: SyncFacts,
}

/// Pairing and profile sync, as Your devices and the profiles show them.
#[derive(Clone)]
pub struct SyncFacts {
    pub paired: bool,
    pub state: nori_core::sync::SyncState,
    /// The sync server, as its rows edit it.
    pub server: crate::pairing::ServerDraft,
    /// The group's other devices.
    pub devices: Vec<nori_core::sync::Seen>,
    pub keeps_copy: bool,
    /// Profiles that may be one.
    pub offers: Vec<nori_core::sync::MergeOffer>,
    pub libraries_elsewhere: Vec<String>,
    /// A backup restored here had a pairing, which it doesn't bring.
    pub not_restored: bool,
    /// This computer's id in the group, to rename it by; empty while sync doesn't run.
    pub device: String,
    /// This computer's name in the group.
    pub name: String,
    /// The plugins synced profiles need, by name, each with whether it was installed from a file on the
    /// other device (no repo to install it from); and whether Install is under way.
    pub needed: Vec<(String, bool)>,
    pub installing: bool,
    /// Unix ms, and the local time's offset from UTC in seconds, for when devices were seen.
    pub now_ms: i64,
    pub offset_s: i64,
}

impl Default for SyncFacts {
    fn default() -> SyncFacts {
        SyncFacts { paired: false, state: nori_core::sync::SyncState::Idle, server: Default::default(), devices: Vec::new(), keeps_copy: true, offers: Vec::new(), libraries_elsewhere: Vec::new(), not_restored: false, device: String::new(), name: String::new(), needed: Vec::new(), installing: false, now_ms: 0, offset_s: 0 }
    }
}

/// Before a device's id in the group: its row, which asks for its name, and the sheet's answer.
pub const RENAME_DEVICE: &str = "sync-rename:";
/// Before a device's id in the group: Unpair on that sheet, which asks first.
pub const REMOVE_DEVICE: &str = "sync-remove:";
/// Row name of the output device choice (a desktop setting, not the core's).
const DEVICE: &str = "!device";
pub const DOWNLOAD_FOLDER: &str = "downloadFolder";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Setting(&'a str),
    Device,
}

impl<'a> Target<'a> {
    pub fn of(name: &'a str) -> Target<'a> {
        if name == DEVICE { Target::Device } else { Target::Setting(name) }
    }
}

const EQUALIZER: &str = "equalizer";
const ADVANCED_OUTPUT: &str = "advanced-output";
/// The row opening Home's rows' page.
const HOME_ROWS: &str = "home-rows";
const COPY_REPORT: &str = "copy-report";
const LICENCES: &str = "licences";
/// A credit's row on the licenses page is `licence:<its place in the page>`.
const LICENCE: &str = "licence:";
pub const ADD_SERVER: &str = "add-server";
const NEW_GROUP: &str = "new-group";
/// The ask sheet's name for a new group's name.
pub const GROUP_NAME: &str = "group-name";
/// The name field asking what to call the group two profiles dropped on each other make.
pub const GROUPING_NAME: &str = "grouping-name";
/// The ask sheet opening the form of the profile whose id follows: its server refuses its login.
pub const SIGN_IN_AGAIN: &str = "sign-in-again:";
/// The ask sheet removing the group whose last member is moving out.
pub const EMPTYING_GROUP: &str = "emptying-group";
/// A place in the Move to group dialog: its place among those offered (`profile_places`) after it.
const PLACE: &str = "place:";
/// The dialog of what playback-only profile, by the id after it, can play for.
pub const USE_WITH: &str = "use-with:";
/// A line of that dialog: the playback-only profile and the library or group it plays for, `a|b`.
const PAIR_PLAYBACK: &str = "pair-playback:";
/// A line of a group's Add profile dialog: the profile and the group it joins, `a|b`.
const JOIN_GROUP: &str = "join-group:";
/// A group's name typed on its Edit page, kept as the field is left.
pub const PROFILE_NAME: &str = "profile-name";
/// Opens the group's account sheet.
const MEMBERS: &str = "members:";
const BACKUP: &str = "backup";
const RESTORE: &str = "restore";
const CHECK_UPDATE: &str = "check-update";
const YOUR_DEVICES: &str = "your-devices";
const PAIR_DEVICE: &str = "sync-pair";
const RESET_PAIRING: &str = "sync-reset";
/// nori's sync server and the user's own, one of them picked.
const SERVER_NORI: &str = "sync-server-nori";
const SERVER_OWN: &str = "sync-server-own";
/// The fields of the user's own server: what is typed goes by these names once it is done, and with
/// [`TYPING`] after them on every key.
pub const SYNC_ADDRESS: &str = "sync-address";
pub const SYNC_AUTH_KEY: &str = "sync-auth-key";
pub const TYPING: &str = ":typing";
const INSTALL_NEEDED: &str = "sync-install";
/// Your devices' kept copy switch.
pub const KEEP_COPY: &str = "sync-keep-copy";
/// The ask sheet's names: Reset pairing confirmed, Sync this profile off for profile `<id>` with it removed from the other devices or kept there.
pub const RESET_CONFIRMED: &str = "sync-reset-confirmed";
pub const SYNC_OFF_THERE: &str = "sync-off-there:";
pub const SYNC_OFF_HERE: &str = "sync-off-here:";
/// Who uses the address the open form gives a synced profile.
pub const ADDRESS_ALL: &str = "address-all";
pub const ADDRESS_HERE: &str = "address-here";
const BACKUP_PASSWORD: &str = "backup-password";
const RESTORE_PASSWORD: &str = "restore-password";

/// The name of the sheet asking for the password of the backup at `path`.
pub fn backup_password(restore: bool, path: &str) -> String {
    format!("{}:{path}", if restore { RESTORE_PASSWORD } else { BACKUP_PASSWORD })
}
/// A folder's toggle is named `musicFolders=<the value it stores>`.
const MUSIC_FOLDERS: &str = "musicFolders";

/// The setting and value a toggle row stores: its own `true`/`false`, or the value its name carries.
pub fn toggled(name: &str, on: bool) -> (&str, String) {
    name.split_once('=').map_or((name, on.to_string()), |(name, value)| (name, value.to_string()))
}

/// A link or button on the settings page.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Equalizer(crate::EqPanel),
    AdvancedOutput,
    /// Home's rows' page: which it shows, in what order.
    HomeRows,
    /// About's facts copied, for a bug report.
    CopyReport,
    /// The licenses page.
    Licences,
    /// A credit's license, by its place on the licenses page.
    Licence(usize),
    AddServer,
    /// A profile row's Edit: its page, its form, account and scrobbling.
    Edit(String),
    /// Makes a group, an empty folder, its name asked for.
    NewGroup,
    /// Show the accounts of a group.
    Members(String),
    /// A server row's Remove: asked first ([`REMOVE_PROFILE`]).
    Remove(String),
    /// A profile's Move to group: the groups it can go into, and no group.
    Move(String),
    /// Where the Move to group dialog puts the profile it is open for: its place among those offered.
    Place(usize),
    /// What a playback-only profile can play for, in a dialog.
    UseWith(String),
    /// The first profile, playback-only, plays for the second.
    PairPlayback(String, String),
    /// The first profile joins the second, a group.
    JoinGroup(String, String),
    /// Switch to the server with this id.
    Server(String),
    Chore(Chore),
    /// Asks where to save a backup, or which one to restore.
    Backup { restore: bool },
    /// Asks for the password of the backup at `path`.
    BackupPassword { restore: bool, path: String },
    CheckUpdate,
    /// Settings › Your devices.
    YourDevices,
    /// The Pair a device sheet.
    PairDevice,
    /// Asks before Reset pairing.
    ResetPairing,
    /// Asks for a device's name in the group.
    RenameDevice(String),
    /// Asks before unpairing a device.
    RemoveDevice(String),
    /// Picks the user's own sync server, or nori's.
    SyncServer { own: bool },
    /// Installs the plugins synced profiles need.
    InstallNeeded,
    /// Merges the second profile into the first, on every device.
    Merge(String, String),
    /// The two profiles are not one.
    KeepApart(String, String),
}

/// The two profiles a merge offer's row names: `a|b`.
fn pair_of(text: &str) -> Option<(String, String)> {
    text.split_once('|').map(|(a, b)| (a.to_string(), b.to_string()))
}

impl Act {
    /// Parses a row name; server rows are `server:<id>`.
    pub fn of(name: &str) -> Option<Act> {
        if let Some(id) = name.strip_prefix(RENAME_DEVICE) {
            return Some(Act::RenameDevice(id.into()));
        }
        if let Some(id) = name.strip_prefix(REMOVE_DEVICE) {
            return Some(Act::RemoveDevice(id.into()));
        }
        if let Some(id) = name.strip_prefix("server:") {
            return Some(Act::Server(id.to_string()));
        }
        if let Some(id) = name.strip_prefix("edit:") {
            return Some(Act::Edit(id.to_string()));
        }
        if let Some(id) = name.strip_prefix("remove:") {
            return Some(Act::Remove(id.to_string()));
        }
        if let Some(id) = name.strip_prefix("move:") {
            return Some(Act::Move(id.to_string()));
        }
        if let Some(at) = name.strip_prefix(PLACE) {
            return at.parse().ok().map(Act::Place);
        }
        if let Some(id) = name.strip_prefix(USE_WITH) {
            return Some(Act::UseWith(id.to_string()));
        }
        if let Some((id, library)) = name.strip_prefix(PAIR_PLAYBACK).and_then(pair_of) {
            return Some(Act::PairPlayback(id, library));
        }
        if let Some((id, group)) = name.strip_prefix(JOIN_GROUP).and_then(pair_of) {
            return Some(Act::JoinGroup(id, group));
        }
        if let Some(id) = name.strip_prefix(MEMBERS) {
            return Some(Act::Members(id.to_string()));
        }
        if let Some(at) = name.strip_prefix(LICENCE) {
            return at.parse().ok().map(Act::Licence);
        }
        if let Some((a, b)) = name.strip_prefix("merge:").and_then(pair_of) {
            return Some(Act::Merge(a, b));
        }
        if let Some((a, b)) = name.strip_prefix("keep-apart:").and_then(pair_of) {
            return Some(Act::KeepApart(a, b));
        }
        if let Some((what, path)) = name.split_once(':').filter(|(what, _)| matches!(*what, BACKUP_PASSWORD | RESTORE_PASSWORD)) {
            return Some(Act::BackupPassword { restore: what == RESTORE_PASSWORD, path: path.to_string() });
        }
        match name {
            EQUALIZER => Some(Act::Equalizer(crate::EqPanel::Bands)),
            ADVANCED_OUTPUT => Some(Act::AdvancedOutput),
            "eq-presets" => Some(Act::Equalizer(crate::EqPanel::Bands)),
            "eq-headphones" => Some(Act::Equalizer(crate::EqPanel::Headphones)),
            "eq-profiles" => Some(Act::Equalizer(crate::EqPanel::Profiles)),
            "eq-output" => Some(Act::Equalizer(crate::EqPanel::Output)),
            HOME_ROWS => Some(Act::HomeRows),
            COPY_REPORT => Some(Act::CopyReport),
            LICENCES => Some(Act::Licences),
            ADD_SERVER => Some(Act::AddServer),
            NEW_GROUP => Some(Act::NewGroup),
            BACKUP => Some(Act::Backup { restore: false }),
            RESTORE => Some(Act::Backup { restore: true }),
            CHECK_UPDATE => Some(Act::CheckUpdate),
            YOUR_DEVICES => Some(Act::YourDevices),
            PAIR_DEVICE => Some(Act::PairDevice),
            RESET_PAIRING => Some(Act::ResetPairing),
            SERVER_NORI => Some(Act::SyncServer { own: false }),
            SERVER_OWN => Some(Act::SyncServer { own: true }),
            INSTALL_NEEDED => Some(Act::InstallNeeded),
            _ => CHORES.into_iter().find(|c| chore_name(*c) == name).map(Act::Chore),
        }
    }
}

pub use nori_host::session::Chore;

pub fn library_download(mode: settings_pages::LibraryDownload) -> (bool, &'static str) {
    let enabled = matches!(mode, settings_pages::LibraryDownload::Account | settings_pages::LibraryDownload::Indexed);
    (enabled, match mode {
        settings_pages::LibraryDownload::Account => tr("Download the songs currently in your account library."),
        settings_pages::LibraryDownload::SignIn => tr("Sign in to download your library."),
        settings_pages::LibraryDownload::Unsupported => tr("Whole-library downloads are unavailable for this profile."),
        settings_pages::LibraryDownload::Indexed => tr("Every song, at the download quality."),
        settings_pages::LibraryDownload::NeedsIndex => tr("Update Offline search first, under Library."),
    })
}

const CHORES: [Chore; 8] = [Chore::SyncLibrary, Chore::DownloadLibrary, Chore::KeepLibrary, Chore::StopKeepingLibrary, Chore::ClearDownloads, Chore::ClearStream, Chore::ClearCovers, Chore::ClearLyrics];

/// A chore's row name in the UI.
pub fn chore_name(c: Chore) -> &'static str {
    match c {
        Chore::SyncLibrary => "sync-library",
        Chore::DownloadLibrary => "download-library",
        Chore::KeepLibrary => "keep-library",
        Chore::StopKeepingLibrary => "stop-keeping-library",
        Chore::ClearDownloads => "clear-downloads",
        Chore::ClearStream => "clear-stream",
        Chore::ClearCovers => "clear-covers",
        Chore::ClearLyrics => "clear-lyrics",
    }
}

#[derive(Default)]
struct Row {
    nested: bool,
    kind: i32,
    name: String,
    title: String,
    detail: String,
    on: bool,
    enabled: bool,
    options: Vec<(String, String)>,
    /// A button's words; a slider's value.
    button: String,
    value: f32,
    min: f32,
    max: f32,
    /// A ranked row's place (a lyrics service's, a profile's), and whether a lyrics service is switched on
    /// only once given a key it lacks.
    rank: i32,
    keyed: bool,
    /// A usage row's parts, as fractions of the whole.
    shares: Vec<f32>,
    /// A usage row's downloads by profile, worded.
    breakdown: Vec<String>,
    /// The option picked, where no setting holds it (a plugin's row).
    chosen: Option<i32>,
    /// A plugin row's third line, and what its switch or button sends.
    line: String,
    control: String,
    /// A plugin row's icon and the letter drawn without one, or a profile row's circle.
    icon: slint::Image,
    letter: String,
    /// The glyph the tile holds instead: a built-in source or a profile's face.
    glyph: MarkGlyph,
    /// A profile row's account picture.
    picture: slint::Image,
    /// A flags row's options that are on.
    lit: Vec<bool>,
    /// The first few account pictures on a group row.
    members: Vec<Mark>,
    /// An expandable link's state.
    fold: Fold,
}

/// The profile whose rows are kept under `profile` (`server_db`), as the server list names it.
fn profile_name(p: &StoredPrefs, kinds: &Kinds, profile: &str) -> String {
    p.servers.iter().find(|sv| nori_core::settings::server_db_id(&sv.id) == profile).map_or_else(
        || tr("A removed profile").into(),
        |sv| Some(nori_core::settings::label(&sv.name, &sv.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| crate::words::provider_of(kinds, &sv.kind).name),
    )
}

fn options(name: &str) -> Vec<String> {
    settings_model::specs().into_iter().find(|s| s.name == name).map(|s| s.options).unwrap_or_default()
}

/// A loudness level's target: "−18 LUFS".
fn lufs(l: Level) -> String {
    format!("{} LUFS", minus(&numbers::fixed(l.lufs() as f64, 0, false, POINT)))
}

fn minus(v: &str) -> String {
    v.replace('-', "−")
}

/// A category of Settings: one of the core's pages, the plugins', or the Support page, which opens over
/// Settings as Android's row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Page(SettingsPage),
    Plugins,
    Support,
}

/// The desktop's categories: the pages the profile in use opens, in the core's order (`pages`), and
/// Plugins before About, as Android lists them; a build with a support service ends with Support.
pub fn tabs(parts: &[nori_core::settings_pages::SettingsPart]) -> Vec<Tab> {
    let mut tabs: Vec<Tab> = settings_pages::pages(SettingsClient::Desktop, parts).into_iter().map(Tab::Page).collect();
    let about = tabs.iter().position(|t| *t == Tab::Page(SettingsPage::About)).unwrap_or(tabs.len());
    tabs.insert(about, Tab::Plugins);
    if nori_core::support::support_offered() {
        tabs.push(Tab::Support);
    }
    tabs
}

/// A category's name, as Android's settings list them.
pub fn tab_name(tab: Tab) -> &'static str {
    let page = match tab {
        Tab::Page(page) => page,
        Tab::Plugins => return tr("Plugins"),
        Tab::Support => return tr("Support nori"),
    };
    match page {
        SettingsPage::Servers => tr("Profiles"),
        SettingsPage::Playing => tr("Playback"),
        SettingsPage::Sound => tr("Sound"),
        SettingsPage::Look => tr("Appearance"),
        SettingsPage::HomeRows => tr("Home rows"),
        SettingsPage::SetupOnline => tr("Online extras"),
        SettingsPage::Lyrics | SettingsPage::LyricsSources => tr("Lyrics"),
        SettingsPage::Library => tr("Library"),
        SettingsPage::Devices => tr("Devices"),
        SettingsPage::Data => tr("Downloads"),
        SettingsPage::About => tr("About"),
    }
}

/// The settings page tab `tab` shows; Appearance where it shows none.
fn tab_page(f: &Facts, tab: i32) -> SettingsPage {
    match tabs(&f.rules.settings).get(tab.max(0) as usize) {
        Some(Tab::Page(page)) => *page,
        _ => SettingsPage::Look,
    }
}

fn section_title(id: SectionId) -> &'static str {
    use SectionId::*;
    match id {
        Accounts => tr("Profiles"),
        MusicFolders => tr("This profile"),
        ThisServer => tr("This profile"),
        Between => tr("Between songs"),
        Queue => tr("Queue"),
        Autoplay => tr("Autoplay"),
        Equalizer => tr("Equalizer"),
        Effects => tr("Effects"),
        Volume => tr("Volume"),
        Output => tr("Output"),
        AdvancedOutput => tr("Advanced"),
        Theme => tr("Theme"),
        Home => tr("Layout"),
        HomeRows => tr("Hold a row to move it"),
        HomeHidden => tr("Not shown"),
        Screen => tr("Window"),
        ScreenProtection => tr("Screen protection"),
        Motion => tr("Motion"),
        Display => tr("Display"),
        Sources => tr("Online lyrics"),
        AskedOrder => tr("Source order"),
        Lists => tr("Song actions"),
        Playlists => tr("Playlists"),
        Search => tr("Search"),
        History => tr("Listening history"),
        Online => tr("Online services"),
        Devices => if cfg!(unix) { tr("Apps and devices") } else { tr("Other devices") },
        Streaming => tr("Streaming"),
        Buffering => tr("Buffering"),
        Downloads => tr("Downloads"),
        Storage => tr("Storage"),
        Backup => tr("Backup"),
        Updates => tr("Updates"),
    }
}

/// A setting's title and the line under it, which says only how things stand now.
fn setting_words(name: &str, s: &SettingsState) -> (String, String) {
    let (title, detail) = match name {
        "crossfadeSec" => (tr("Crossfade"), ""),
        "autoMix" => {
            let detail = if s.uses_beat_model { tr("Uses more battery while songs are measured") } else { "" };
            return ("AutoMix".into(), detail.into());
        }
        "crossfadeKeepAlbums" => (tr("Keep albums gapless"), ""),
        "skipExplicit" => (tr("Skip explicit songs"), ""),
        "autoFill" => (tr("When the queue ends"), ""),
        "autoFillBasis" => (tr("Choose by"), ""),
        "autoFillRemote" => (tr("Include remote songs"), ""),
        "autoFillLive" => (tr("Include live songs"), ""),
        "similarListenBrainz" => (tr("Similar music from ListenBrainz"), tr("Shares artist and song names")),
        "updateCheck" => (tr("Check automatically"), tr("At most once a day, from GitHub")),
        "updateBeta" => (tr("Beta updates"), tr("Test versions of the next release. They may have bugs")),
        "offlineMode" => (tr("Offline mode"), ""),
        "bridgeOffline" => (tr("Play downloads when offline"), ""),
        "playOnBluetooth" => (tr("Resume when Bluetooth connects"), ""),
        "autoEqEnabled" => {
            let detail = if s.values.get("thirdPartyLookups").is_some_and(|v| v == "false") {
                tr("Turn on online lookups in Library.")
            } else if s.values.get("autoEqAuto").is_some_and(|v| v == "true") {
                tr("Apply a preset when headphones connect.")
            } else {
                tr("Suggest a preset when headphones connect.")
            };
            (tr("AutoEQ for headphones"), detail)
        }
        "profilePerOutput" => (tr("Separate settings for each device"), ""),
        "soundBypass" => (tr("Bypass EQ and effects"), tr("Volume leveling and transitions still apply.")),
        "closeKeepsPlaying" => (tr("Keep playing when closed"), ""),
        "trayIcon" => (if cfg!(target_os = "macos") { tr("Show in the menu bar") } else { tr("Show in the tray") }, ""),
        "headphoneSound" => {
            let detail = match s.values.get(name).map(String::as_str) {
                Some("NATURAL") if s.eq_status != EqStatus::NoProcessing => tr("Blends the left and right channels slightly."),
                Some("WIDE") if s.eq_status != EqStatus::NoProcessing => tr("Makes the stereo image wider."),
                _ => "",
            };
            (tr("Headphone sound"), detail)
        }
        "compressor" => (tr("Compressor"), ""),
        "replayGain" => (tr("Volume leveling"), ""),
        "loudnessLevel" => (tr("Target loudness"), ""),
        "volumeBoostDb" => (tr("Volume boost"), ""),
        "hiRes" => (tr("High-precision audio"), tr("Use floating point when supported.")),
        "maxRate" => (tr("Sample rate limit"), ""),
        "season" => (tr("Season"), ""),
        "language" => (tr("Language"), ""),
        "systemTitleBar" => (tr("System title bar"), ""),
        "lyricsAutoSync" => (tr("Sync lyrics automatically"), tr("Use the vocals to add or correct timing on this device")),
        "lyricsSweep" => (tr("Prefer highlighting"), ""),
        "lyricsTranslation" => (tr("Show translations"), ""),
        "lyricsOnline" => (tr("Find missing lyrics online"), ""),
        "tasteModel" => (tr("Keep listening history"), ""),
        "thirdPartyLookups" => (tr("Look things up online"), ""),
        "updateImports" => (tr("Sync imported playlists"), tr("Once a day, while nori is open")),
        "localApi" => (tr("Local API"), tr("Let local apps read your library and history and control playback")),
        "remoteControl" => (tr("Remote control and Jams"), ""),
        "castDevices" => (tr("Cast to speakers and TVs"), ""),
        "castOriginal" => (tr("Cast the original file"), tr("No equalizer or AutoMix. The device must reach your server")),
        "castVolumeStep" => (tr("Volume key step"), tr("How far a volume key moves the volume while casting")),
        "wifi" => (tr("Streaming quality"), ""),
        "download" => (tr("Quality for downloads"), ""),
        "songsAheadWifi" => (tr("Prepare songs ahead"), ""),
        "cacheMb" => (tr("Space for streamed music"), ""),
        other => (other, ""),
    };
    (crate::i18n_gen::tr_dyn(title).to_string(), crate::i18n_gen::tr_dyn(detail).to_string())
}

/// A setting's value in words.
fn option_words(name: &str, v: &str) -> String {
    match (name, v) {
        ("lyricsSweep", "false") => tr("Lines").into(),
        ("lyricsSweep", "true") => tr("Words").into(),
        ("crossfadeSec", "0") => tr("Off").into(),
        ("crossfadeSec", v) => tr("%1$s s").replace("%1$s", v),
        ("castVolumeStep", v) => format!("{v}%"),
        ("season", "FOLLOW") => tr("Follow the seasons").into(),
        ("season", "SPRING") => tr("Spring").into(),
        ("season", "SUMMER") => tr("Summer").into(),
        ("season", "AUTUMN") => tr("Autumn").into(),
        ("season", "WINTER") => tr("Winter").into(),
        ("language", "SYSTEM") => tr("System").into(),
        ("language", "ENGLISH") => "English".into(),
        ("language", "SPANISH") => "Español".into(),
        ("language", "POLISH") => "Polski".into(),
        ("language", "CHINESE_SIMPLIFIED") => "简体中文".into(),
        ("language", "CHINESE_TRADITIONAL") => "繁體中文".into(),
        ("autoFill", "OFF") => tr("Stop").into(),
        ("autoFill", "SONGS") => tr("Add songs").into(),
        ("autoFill", "ALBUMS") => tr("Add albums").into(),
        ("autoMix", "OFF") => tr("Off").into(),
        ("autoMix", "DJ") => "DJ".into(),
        ("autoFillBasis", "SIMILAR") => tr("Similar music").into(),
        ("autoFillBasis", "ARTIST") => tr("The same artist").into(),
        ("autoFillBasis", "GENRE") => tr("The same genre").into(),
        ("autoFillBasis", "ERA") => tr("The same era").into(),
        ("headphoneSound" | "replayGain" | "compressor", "OFF") => tr("Off").into(),
        ("headphoneSound", "NATURAL") => tr("Natural").into(),
        ("headphoneSound", "WIDE") => tr("Wide").into(),
        ("compressor", "LIGHT") => tr("Light").into(),
        ("compressor", "CAR") => tr("Car").into(),
        ("compressor", "NIGHT") => tr("Night").into(),
        ("replayGain", "TRACK") => tr("Song").into(),
        ("replayGain", "ALBUM") => tr("Album").into(),
        ("replayGain", "AUTO") => tr("Auto").into(),
        ("loudnessLevel", "QUIET") => tr("Quiet").into(),
        ("loudnessLevel", "NORMAL") => tr("Normal").into(),
        ("loudnessLevel", "LOUD") => tr("Loud").into(),
        ("maxRate", "AUTO") => tr("No limit").into(),
        ("maxRate", "KHZ48") => tr("48 kHz").into(),
        ("maxRate", "KHZ96") => tr("96 kHz").into(),
        ("maxRate", "KHZ192") => tr("192 kHz").into(),
        ("wifi" | "download", v) => {
            let (rate, format) = v.split_once(':').unwrap_or((v, ""));
            match format {
                "" => tr("Original").into(),
                "mp3" => format!("MP3 {rate}"),
                "opus" => format!("Opus {rate}"),
                _ => format!("{rate} {format}"),
            }
        }
        ("songsAheadWifi", "1") => tr("Next song").into(),
        ("songsAheadWifi", v) => match v.parse::<u64>() {
            Ok(n) if n.to_string() == v => tr_plural("settings_ahead_songs", n, "%d songs", "%d songs").replace("%1$d", v),
            _ => tr("{n} songs").replace("{n}", v),
        },
        ("cacheMb", v) => match v.parse::<u32>() {
            Ok(mb) if mb >= 1024 && mb % 1024 == 0 => format!("{} GB", mb / 1024),
            _ => format!("{v} MB"),
        },
        (_, v) => v.to_string(),
    }
}

fn info(title: &str, detail: String) -> Row {
    Row { kind: INFO, title: title.into(), detail, ..Default::default() }
}

fn note(text: &str) -> Row {
    Row { kind: NOTE, title: text.into(), ..Default::default() }
}

fn action(title: &str, detail: String, button: &str, enabled: bool, chore: Chore) -> Row {
    Row { kind: ACTION, name: chore_name(chore).into(), title: title.into(), detail, button: button.into(), enabled, ..Default::default() }
}

/// A set of independent flags as its title, then a switch for each (its name stores the set with the
/// flag switched); None for any other row.
fn flag_rows(r: &SettingsRow, s: &SettingsState) -> Option<Vec<Row>> {
    let RowItem::Setting { spec, value, .. } = &r.item else { return None };
    if spec.kind != SettingKind::Flags {
        return None;
    }
    let (title, detail) = setting_words(&spec.name, s);
    let switches = spec.options.iter().map(|flag| Row {
        kind: TOGGLE,
        name: format!("{}={}", spec.name, settings_model::flag_toggled(value.clone(), flag.clone())),
        title: option_words(&spec.name, flag),
        on: settings_model::flag_on(value.clone(), flag.clone()),
        enabled: r.enabled,
        ..Default::default()
    });
    Some(std::iter::once(info(&title, detail)).chain(switches).collect())
}

/// The desktop's row for one of the core's, or None for one it does not draw.
fn row_of(r: SettingsRow, p: &StoredPrefs, s: &SettingsState, f: &Facts, kinds: &Kinds, plugged: &Plugged) -> Option<Row> {
    let enabled = r.enabled;
    Some(match r.item {
        RowItem::Setting { spec, value, chips } => {
            let (title, mut detail) = setting_words(&spec.name, s);
            if spec.name == "loudnessLevel" && enabled {
                detail = lufs(p.level);
            }
            let nested = r.depth > 0;
            match spec.kind {
                SettingKind::Switch => Row { nested, kind: TOGGLE, name: spec.name, title, detail, on: value == "true", enabled, ..Default::default() },
                SettingKind::Choice => {
                    let options = spec.options.iter().map(|v| (option_words(&spec.name, v), v.clone())).collect();
                    // A few short values all on view, as Android's chips; the page falls back to the value and
                    // its chevron where they don't fit on one line.
                    let kind = if spec.name == "season" { SEASONS } else if chips { SEGMENTS } else { CHOICE };
                    Row { nested, kind, name: spec.name, title, detail, options, enabled, ..Default::default() }
                }
                SettingKind::Level => {
                    let v: f32 = value.parse().unwrap_or(spec.min);
                    let shown = if v <= 0.0 { tr("Off").to_string() } else { format!("{} dB", crate::eq::signed(v)) };
                    Row { kind: SLIDER, name: spec.name, title, button: shown, value: v.clamp(spec.min, spec.max), min: spec.min, max: spec.max, enabled, ..Default::default() }
                }
                // Drawn by `flag_rows`.
                SettingKind::Flags => return None,
            }
        }
        RowItem::Link { to: SettingsLink::Equalizer } => {
            let status = match s.eq_status {
                EqStatus::BitPerfect => tr("Off now"),
                EqStatus::NoProcessing => tr("EQ and effects bypassed"),
                EqStatus::On => tr("On"),
                EqStatus::Off => tr("Off"),
            };
            // A longer status fits underneath even with the category rail visible.
            let kind = if s.eq_status == EqStatus::NoProcessing { PAGE } else { LINK };
            Row { kind, name: EQUALIZER.into(), title: tr("Equalizer").into(), detail: status.into(), enabled: true, ..Default::default() }
        }
        RowItem::Stored => {
            let bytes = |b: u64| numbers::bytes(b as i64, POINT);
            let downloads = words::count(f.all_download_songs, "download", "downloads");
            let parts = [(tr("Streamed music"), f.stream_bytes), (downloads.as_str(), f.download_bytes), (tr("Covers"), f.cover_bytes), (tr("Lyrics"), f.lyrics_bytes), (tr("Library index"), f.database_bytes)];
            let total: u64 = parts.iter().map(|p| p.1).sum();
            Row {
                kind: USAGE,
                title: tr("Stored on this computer").into(),
                detail: bytes(total),
                options: parts.iter().map(|(name, b)| (format!("{name} · {}", bytes(*b)), String::new())).collect(),
                shares: parts.iter().map(|p| p.1 as f32 / total.max(1) as f32).collect(),
                breakdown: if f.download_profiles.len() > 1 {
                    f.download_profiles.iter().map(|(profile, b)| format!("{} · {}", profile_name(p, kinds, profile), bytes(*b))).collect()
                } else {
                    Vec::new()
                },
                enabled: true,
                ..Default::default()
            }
        }
        RowItem::Unsent { waiting, dropped } => {
            let parts = [
                (waiting > 0).then(|| tr_plural("settings_unsent_waiting", waiting as u64, "%d waiting for the server", "%d waiting for the server").replace("%1$d", &waiting.to_string())),
                (dropped > 0).then(|| tr_plural("settings_unsent_dropped", dropped as u64, "%d the server would not take", "%d the server would not take").replace("%1$d", &dropped.to_string())),
            ];
            info(tr("Changes not sent"), parts.into_iter().flatten().collect::<Vec<_>>().join(" · "))
        }
        RowItem::Link { to: SettingsLink::HomeRows } => Row { kind: LINK, name: HOME_ROWS.into(), title: tr("Home rows").into(), enabled: r.enabled, ..Default::default() },
        RowItem::Link { .. } | RowItem::CompressionMeter => return None,
        RowItem::Action { action: a } => {
            let (songs, albums, artists) = f.indexed;
            let bytes = |b: u64| numbers::bytes(b as i64, POINT);
            match a {
                SettingsAction::SyncLibrary => {
                    let counts = words::message(tr("{value1} · {value2} · {value3} on this device"), &[("value1", (words::count(songs, "song", "songs")).to_string()), ("value2", (words::count(albums, "album", "albums")).to_string()), ("value3", (words::count(artists, "artist", "artists")).to_string())]);
                    // While a scan reads files, how far it is, in the counts' place.
                    let detail = f.library_progress.filter(|_| f.syncing).map_or(counts, words::sync_line);
                    action(tr("Offline search"), detail, if f.syncing { tr("Updating…") } else { tr("Update") }, enabled, Chore::SyncLibrary)
                }
                SettingsAction::DownloadFolder => {
                    let mut options = vec![(tr("App storage").into(), String::new())];
                    if let Some(path) = &p.download_folders.selected {
                        options.push((path.clone(), path.clone()));
                    }
                    options.push((tr("Choose folder…").into(), String::new()));
                    Row { kind: CHOICE, name: DOWNLOAD_FOLDER.into(), title: tr("Download location").into(), chosen: Some(i32::from(p.download_folders.selected.is_some())), options, enabled, ..Default::default() }
                }
                SettingsAction::ClearDownloads => action(tr("Downloads"), tr("Downloaded songs for this profile.").into(), tr("Clear"), enabled, Chore::ClearDownloads),
                SettingsAction::ClearStream => action(tr("Streamed music"), tr("{value}. Oldest goes first. Downloads stay.").replace("{value}", &bytes(f.stream_bytes)), tr("Clear"), enabled, Chore::ClearStream),
                SettingsAction::ClearCovers => action(tr("Covers"), tr("{value}. Fetched again when needed.").replace("{value}", &bytes(f.cover_bytes)), tr("Clear"), enabled, Chore::ClearCovers),
                SettingsAction::ClearLyrics => action(tr("Lyrics"), tr("{value} from the web. Fetched again when needed.").replace("{value}", &bytes(f.lyrics_bytes)), tr("Clear"), enabled, Chore::ClearLyrics),
                SettingsAction::AddServer => Row { kind: BUTTON, name: ADD_SERVER.into(), title: tr("Add profile").into(), enabled: true, glyph: MarkGlyph::Plus, ..Default::default() },
                SettingsAction::MakeBackup => Row { kind: ACTION, name: BACKUP.into(), title: tr("Back up").into(), detail: tr("Settings, sound profiles and plugins, server passwords included, locked with a password.").into(), button: tr("Save").into(), enabled, ..Default::default() },
                SettingsAction::RestoreBackup => Row { kind: ACTION, name: RESTORE.into(), title: tr("Restore a backup").into(), detail: tr("Its settings replace these. Your profiles stay.").into(), button: tr("Open").into(), enabled, ..Default::default() },
                SettingsAction::CheckUpdate => Row { kind: ACTION, name: CHECK_UPDATE.into(), title: tr("Check for updates").into(), detail: tr("Version {version}").replace("{version}", env!("CARGO_PKG_VERSION")), button: tr("Check").into(), enabled: true, ..Default::default() },
                SettingsAction::JoinJam => return None,
            }
        }
        RowItem::Note { note: n } => note(match n {
            SettingsNote::HeldByDac => tr("The audio is played untouched: no mixing, skipping or effects."),
            SettingsNote::LyricsSources => tr("Your server's lyrics always come first. Among these, the best match wins; the order breaks ties."),
            SettingsNote::Dac => return None,
        }),
        RowItem::Server { index } => {
            let sv = p.servers.get(index as usize)?;
            let words = crate::words::provider_of(kinds, &sv.kind);
            let no_user = match () {
                _ if nori_core::remote::is_guest_key(&sv.api_key) => tr("Guest"),
                _ if f.sync.libraries_elsewhere.contains(&sv.id) => tr("On another device"),
                _ => words.no_user,
            };
            // A group occupies one slot. Its accounts are managed in the sheet.
            if r.depth > 0 {
                return None;
            }
            let title = words::profile_label(sv, kinds);
            let mut members = Vec::new();
            let who = if sv.is_group() {
                members = nori_core::settings::group_members(p.servers.clone(), sv.clone()).iter().take(3)
                    .map(|m| profile_mark(plugged, m, &words::profile_label(m, kinds))).collect();
                nori_core::settings::group_line(p.servers.clone(), sv.clone()).map(|line| words::members_line(&line, kinds))
            } else {
                Some(sv.user.clone())
            };
            let mut parts = Vec::new();
            parts.extend(who.map(|w| if w.is_empty() { no_user.to_string() } else { w }).filter(|w| !w.is_empty()));
            if !sv.alt_url.trim().is_empty() {
                parts.push(tr("second address").into());
            }
            let mut detail = parts.join(" · ");
            let mark = profile_mark(plugged, sv, &title);
            // A plugin's profile, synced to a computer that runs no plugins.
            let unavailable = kinds.waits(sv.clone()) == Some(nori_core::providers::ProfileWait::NoPlugins);
            if unavailable {
                detail = words::unavailable().to_string();
            } else if f.rules.signed_out.contains(&sv.id) {
                let who = std::mem::take(&mut detail);
                detail = [who.as_str(), tr("Signed out")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ");
            }
            if unused_playback(kinds, p, sv) {
                detail = tr("Not used yet").to_string();
            }
            // A jam guest switches between the profiles; changing them is not its to do.
            let edits = f.rules.settings.contains(&nori_core::settings_pages::SettingsPart::ServerOptions);
            let menu = if edits {
                vec![(tr("Edit profile").to_string(), format!("edit:{}", sv.id)), (tr("Remove").to_string(), format!("remove:{}", sv.id))]
            } else {
                Vec::new()
            };
            let control = if sv.is_group() { format!("{MEMBERS}{}", sv.id) } else { String::new() };
            Row {
                kind: SERVER, name: sv.id.clone(), title, detail, enabled: !unavailable, options: menu, control, members,
                icon: mark.icon, letter: mark.letter.into(), glyph: mark.glyph, picture: mark.picture, ..Default::default()
            }
        }
        RowItem::MusicFolder { index, on, tapped } => {
            let (name, _) = f.folders.get(index as usize)?;
            Row { kind: TOGGLE, name: format!("{MUSIC_FOLDERS}={tapped}"), title: name.clone(), on, enabled, ..Default::default() }
        }
        RowItem::HomeRow { row, on: true } => {
            let rank = p.home_rows.iter().position(|r| *r == row)? as i32;
            Row { kind: HOME_ROW, name: row.name().into(), title: words::home_row(row).into(), on: true, enabled: r.enabled, rank, ..Default::default() }
        }
        RowItem::HomeRow { row, on: false } => Row { kind: TOGGLE, name: format!("homeRow:{}", row.name()), title: words::home_row(row).into(), on: false, enabled: r.enabled, ..Default::default() },
        RowItem::LyricsSource { index } => {
            let src = s.lyrics_sources.get(index as usize)?;
            let (title, about) = service(&src.id)?;
            let button = match src.key {
                KeyAction::Change => tr("Change key"),
                KeyAction::Add => tr("Add key"),
                KeyAction::None => "",
            };
            Row { kind: RANKED, name: src.id.clone(), title: title.into(), detail: about.into(), on: src.on, enabled: r.enabled, button: button.into(), rank: index as i32, keyed: src.asks_key_on_enable, ..Default::default() }
        }
    })
}

/// A row of a profile's Edit page under its form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfilePart {
    /// Its account: the account sheet.
    Account,
    /// Its own server or provider taking its plays, switched.
    ServerScrobbles,
    /// A scrobbling account, by id, switched.
    Scrobbler(String),
    RemoveScrobbler(String),
    AddScrobbler,
    /// A group's items showing the member each comes from, switched.
    ShowSources,
    /// A group's member, by id, only plays matching songs.
    PlaybackOnly(String),
    /// A group's member, by id, is part of its library again.
    InLibrary(String),
    /// A group's member, by id, leaves it.
    Leaves(String),
    /// The dialog of the profiles a group can take in.
    AddMember,
    /// Sync this profile, switched.
    Sync,
}

impl ProfilePart {
    pub fn of(name: &str) -> Option<ProfilePart> {
        if let Some(id) = name.strip_prefix("playback-only:") {
            return Some(ProfilePart::PlaybackOnly(id.into()));
        }
        if let Some(id) = name.strip_prefix("in-library:") {
            return Some(ProfilePart::InLibrary(id.into()));
        }
        if let Some(id) = name.strip_prefix("leaves-group:") {
            return Some(ProfilePart::Leaves(id.into()));
        }
        if let Some(id) = name.strip_prefix("scrobbler-remove:") {
            return Some(ProfilePart::RemoveScrobbler(id.to_string()));
        }
        if let Some(id) = name.strip_prefix("scrobbler:") {
            return Some(ProfilePart::Scrobbler(id.to_string()));
        }
        match name {
            "profile-account" => Some(ProfilePart::Account),
            "scrobble-server" => Some(ProfilePart::ServerScrobbles),
            "scrobbler-add" => Some(ProfilePart::AddScrobbler),
            "add-member" => Some(ProfilePart::AddMember),
            "show-sources" => Some(ProfilePart::ShowSources),
            "profile-sync" => Some(ProfilePart::Sync),
            _ => None,
        }
    }

    pub fn name(&self) -> String {
        match self {
            ProfilePart::Account => "profile-account".into(),
            ProfilePart::ServerScrobbles => "scrobble-server".into(),
            ProfilePart::Scrobbler(id) => format!("scrobbler:{id}"),
            ProfilePart::RemoveScrobbler(id) => format!("scrobbler-remove:{id}"),
            ProfilePart::AddScrobbler => "scrobbler-add".into(),
            ProfilePart::ShowSources => "show-sources".into(),
            ProfilePart::PlaybackOnly(id) => format!("playback-only:{id}"),
            ProfilePart::InLibrary(id) => format!("in-library:{id}"),
            ProfilePart::Leaves(id) => format!("leaves-group:{id}"),
            ProfilePart::AddMember => "add-member".into(),
            ProfilePart::Sync => "profile-sync".into(),
        }
    }
}

/// The open session can know more than the saved profile about its account.
#[derive(Default)]
pub struct ProfileAccount {
    pub scrobbles: bool,
    pub signed_out: bool,
}

/// The profile editor below the sign-in form.
pub fn profile_rows(kinds: &Kinds, sv: &SavedServer, account: ProfileAccount, p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    // A group's members sign in and scrobble on their own.
    if sv.is_group() {
        let badges = Row { kind: TOGGLE, name: ProfilePart::ShowSources.name(), title: tr("Show source badges").into(), on: !sv.hides_sources, enabled: true, ..Default::default() };
        return model(vec![(String::new(), vec![badges])], p, f, today);
    }
    let mut groups = Vec::new();
    if unused_playback(kinds, p, sv) {
        // Its groups are among what it can be used with, so Move to group would say the same twice.
        let row = match playback_targets(kinds, p, &sv.id).is_empty() {
            true => Row { kind: BUTTON, name: ADD_SERVER.into(), title: tr("Add a library").into(), enabled: true, glyph: MarkGlyph::Plus, ..Default::default() },
            false => Row { kind: LINK, name: format!("{USE_WITH}{}", sv.id), title: tr("Use with a library").into(), detail: tr("Not used yet").into(), enabled: true, ..Default::default() },
        };
        groups.push((String::new(), vec![row]));
    } else if !nori_core::providers::profile_places(p.servers.clone(), sv.id.clone()).is_empty() {
        let group = nori_core::settings::profile_group(p.servers.clone(), sv.id.clone());
        let detail = group.as_ref().map(|g| words::profile_label(g, kinds)).unwrap_or_else(|| tr("No group").into());
        groups.push((String::new(), vec![Row { kind: LINK, title: tr("Move to group").into(), detail, name: format!("move:{}", sv.id), enabled: true, ..Default::default() }]));
    }
    if kinds.providers().into_iter().any(|i| i.kind == sv.kind && !i.sign_in.is_empty()) {
        let signed = !sv.user.is_empty() && !account.signed_out;
        let account = Row {
            kind: ACTION,
            name: ProfilePart::Account.name(),
            title: if signed { sv.user.clone() } else { tr("Not signed in").into() },
            detail: if signed { tr("Signed in").into() } else { String::new() },
            button: if signed { tr("Manage") } else { tr("Sign in") }.into(),
            enabled: true,
            ..Default::default()
        };
        groups.push((tr("Account").to_string(), vec![account]));
    }
    let mut rows = Vec::new();
    if account.scrobbles {
        let name = words::provider_of(kinds, &sv.kind).name;
        rows.push(Row { kind: TOGGLE, name: ProfilePart::ServerScrobbles.name(), title: name, detail: tr("Built in").into(), on: !sv.scrobble_off, enabled: true, ..Default::default() });
    }
    rows.extend(sv.scrobblers.iter().map(|a| Row {
        kind: TOGGLE,
        name: ProfilePart::Scrobbler(a.id.clone()).name(),
        title: words::scrobbler(a.kind).into(),
        detail: words::scrobbler_detail(a),
        on: a.on,
        enabled: true,
        options: vec![(tr("Remove").to_string(), ProfilePart::RemoveScrobbler(a.id.clone()).name())],
        ..Default::default()
    }));
    let hint = if sv.scrobblers.is_empty() && !account.scrobbles { tr("Plays go to each one that’s on, whatever this profile plays from") } else { "" };
    rows.push(Row { kind: BUTTON, name: ProfilePart::AddScrobbler.name(), title: tr("Add scrobbler").into(), detail: hint.into(), enabled: true, glyph: MarkGlyph::Plus, ..Default::default() });
    groups.push((tr("Scrobbling").to_string(), rows));
    let sync = Row { kind: TOGGLE, name: ProfilePart::Sync.name(), title: words::sync_this_profile().into(), on: !sv.sync_off, enabled: true, ..Default::default() };
    groups.push((words::advanced().to_string(), vec![sync]));
    model(groups, p, f, today)
}

/// A group sheet uses the same controls as the editor, with one ranked section per role.
pub fn member_rows(plugged: &Plugged, kinds: &Kinds, sv: &SavedServer, p: &StoredPrefs, f: &Facts) -> ModelRc<SettingRow> {
    model(group_rows(plugged, kinds, sv, p, f), p, f, Today::now())
}

fn group_rows(plugged: &Plugged, kinds: &Kinds, sv: &SavedServer, p: &StoredPrefs, f: &Facts) -> Vec<(String, Vec<Row>)> {
    let servers = kinds.profile_roles(p.servers.clone());
    let members = nori_core::settings::group_members(servers.clone(), sv.clone());
    let edits = f.rules.settings.contains(&nori_core::settings_pages::SettingsPart::ServerOptions);
    let (mut library, mut playback) = (Vec::new(), Vec::new());
    for choice in nori_core::settings::group_playback_choices(servers.clone(), sv.clone()) {
        let Some(member) = members.iter().find(|m| m.id == choice.id) else { continue };
        let title = if choice.label.is_empty() { words::provider_of(kinds, &choice.kind).name } else { choice.label };
        let mark = profile_mark(plugged, member, &words::profile_label(member, kinds));
        let mut options = Vec::new();
        if edits {
            // The last library, and a profile that has none to show, keep their role.
            if choice.enabled {
                options.push(match choice.on {
                    true => (tr("Show in library").to_string(), ProfilePart::InLibrary(choice.id.clone()).name()),
                    false => (tr("Use for playback only").to_string(), ProfilePart::PlaybackOnly(choice.id.clone()).name()),
                });
            }
            options.push((tr("Edit profile").to_string(), format!("edit:{}", choice.id)));
            let places = nori_core::providers::profile_places(servers.clone(), choice.id.clone());
            if places.iter().any(|to| matches!(to, ProfilePlace::Group { .. })) {
                options.push((tr("Move to group").to_string(), format!("move:{}", choice.id)));
            }
            if places.iter().any(|to| matches!(to, ProfilePlace::Alone { .. })) {
                options.push((tr("Move out of group").to_string(), ProfilePart::Leaves(choice.id.clone()).name()));
            }
            options.push((tr("Remove").to_string(), format!("remove:{}", choice.id)));
        }
        let detail = if let Some(wait) = kinds.waits(member.clone()) {
            use nori_core::providers::ProfileWait;
            match wait {
                ProfileWait::Install => tr("Plugin not installed"),
                ProfileWait::Update | ProfileWait::UpdateByUser => tr("Plugin update required"),
                ProfileWait::TurnOn | ProfileWait::PluginsOn => tr("Plugin turned off"),
                ProfileWait::NoPlugins => words::unavailable(),
            }.to_string()
        } else if f.rules.signed_out.contains(&choice.id) {
            tr("Signed out").to_string()
        } else {
            match nori_core::settings::member_under(members.clone(), member.clone()) {
                nori_core::settings::MemberUnder::Text { text } => text,
                nori_core::settings::MemberUnder::NoUser if f.sync.libraries_elsewhere.contains(&choice.id) => tr("On another device").into(),
                nori_core::settings::MemberUnder::NoUser => words::provider_of(kinds, &choice.kind).no_user.into(),
                nori_core::settings::MemberUnder::Nothing => String::new(),
            }
        };
        let row = Row {
            kind: if choice.on { PLAYBACK_MEMBER } else { LIBRARY_MEMBER },
            chosen: Some((if choice.on { playback.len() } else { library.len() }) as i32),
            name: choice.id, title, detail, enabled: true, options,
            icon: mark.icon, letter: mark.letter.into(), glyph: mark.glyph, picture: mark.picture, ..Default::default()
        };
        if choice.on { playback.push(row) } else { library.push(row) }
    }
    let candidates = if edits { nori_core::providers::group_candidates(servers, sv.id.clone()) } else { Vec::new() };
    let button = |title: &str, name: String| Row { kind: BUTTON, name, title: title.into(), enabled: true, glyph: MarkGlyph::Plus, ..Default::default() };
    // A group shows nothing until it has a library: with none saved to take in, one is added first.
    if edits && library.is_empty() && candidates.iter().all(|c| c.playback_provider) {
        library.push(button(tr("Add a library"), ADD_SERVER.into()));
    }
    let mut groups = Vec::new();
    if library.is_empty() {
        library.push(info(tr("No library yet"), String::new()));
    }
    groups.push((tr("Library").to_string(), library));
    if !playback.is_empty() {
        groups.push((tr("Playback only").to_string(), playback));
    }
    if !candidates.is_empty() {
        groups.push((String::new(), vec![button(tr("Add profiles"), ProfilePart::AddMember.name())]));
    }
    groups
}

/// Whether `sv` only plays other libraries' songs and none uses it yet.
pub fn unused_playback(kinds: &Kinds, p: &StoredPrefs, sv: &SavedServer) -> bool {
    matches!(sv.kind, ServerKind::Plugin { .. }) && !p.servers.iter().any(|g| g.is_group() && g.members.contains(&sv.id))
        && kinds.profile_roles(vec![sv.clone()]).iter().any(|s| s.playback_provider)
}

fn playback_targets(kinds: &Kinds, p: &StoredPrefs, id: &str) -> Vec<SavedServer> {
    nori_core::providers::playback_targets(kinds.profile_roles(p.servers.clone()), id.to_string(), p.active_server_id.clone())
}

/// The lines of the dialog asking what playback-only profile `id` plays for, the one in use first.
pub fn use_with_places(plugged: &Plugged, p: &StoredPrefs, kinds: &Kinds, id: &str) -> Vec<crate::ProfileItem> {
    playback_targets(kinds, p, id).iter().map(|to| place_item(plugged, p, kinds, to, format!("{PAIR_PLAYBACK}{id}|{}", to.id))).collect()
}

/// The lines of group `group`'s Add profile dialog.
pub fn member_places(plugged: &Plugged, p: &StoredPrefs, kinds: &Kinds, group: &str) -> Vec<crate::ProfileItem> {
    let candidates = nori_core::providers::group_candidates(kinds.profile_roles(p.servers.clone()), group.to_string());
    candidates.iter().map(|m| place_item(plugged, p, kinds, m, format!("{JOIN_GROUP}{}|{group}", m.id))).collect()
}

fn place_item(plugged: &Plugged, p: &StoredPrefs, kinds: &Kinds, sv: &SavedServer, name: String) -> crate::ProfileItem {
    let title = words::profile_label(sv, kinds);
    let on = sv.id == p.active_server_id;
    let detail = if on {
        tr("In use").to_string()
    } else if sv.is_group() {
        nori_core::settings::group_line(p.servers.clone(), sv.clone()).map(|line| words::members_line(&line, kinds)).unwrap_or_default()
    } else if sv.playback_provider {
        tr("Playback only").to_string()
    } else {
        let (who, place) = words::profile_lines(sv, kinds);
        if who == title { place } else { who }
    };
    crate::ProfileItem { name: name.into(), mark: profile_mark(plugged, sv, &title), title: title.into(), detail: detail.into(), on }
}

/// Two profiles here that may be one: both named, with Merge, and Keep both in its menu.
fn merge_row(o: &nori_core::sync::MergeOffer, p: &StoredPrefs, kinds: &Kinds) -> Option<Row> {
    let label = |id: &str| p.servers.iter().find(|s| s.id == id).map(|s| words::profile_label(s, kinds));
    let (a, b) = (label(&o.a)?, label(&o.b)?);
    let pair = format!("{}|{}", o.a, o.b);
    Some(Row {
        kind: ACTION,
        name: format!("merge:{pair}"),
        title: words::merge_title().into(),
        detail: format!("{a} · {b}"),
        button: words::merge().into(),
        enabled: true,
        options: vec![(words::keep_both().to_string(), format!("keep-apart:{pair}"))],
        ..Default::default()
    })
}

/// What a device of the group is, before its name.
fn device_mark(kind: nori_core::remote::wire::DeviceKind) -> MarkGlyph {
    use nori_core::remote::wire::DeviceKind as K;
    match kind {
        K::Desktop => MarkGlyph::Computer,
        K::Phone => MarkGlyph::Phone,
        K::Terminal => MarkGlyph::Terminal,
        K::Guest => MarkGlyph::Guest,
        K::Tv => MarkGlyph::Tv,
        K::Browser => MarkGlyph::Browser,
    }
}

/// Settings › Your devices. In no group: what pairing is for over Pair a device. In one: this computer and the
/// others with when each was last seen, Pair a device and Reset pairing, and the plugins synced profiles need
/// with Install. Then the sync server.
pub fn your_devices_rows(p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    let s = &f.sync;
    let mut devices = Vec::new();
    if s.paired {
        let state = words::sync_state(s.state, s.offset_s);
        let me = info(&s.name, [words::this_computer(), state.as_str()].iter().filter(|w| !w.is_empty()).copied().collect::<Vec<_>>().join(" · "));
        devices.push(if p.sync && !s.device.is_empty() {
            Row { kind: GROUP_DEVICE, name: format!("{RENAME_DEVICE}{}", s.device), enabled: true, glyph: MarkGlyph::Computer, ..me }
        } else {
            Row { glyph: MarkGlyph::Computer, ..me }
        });
        devices.extend(s.devices.iter().map(|d| Row {
            kind: GROUP_DEVICE,
            name: format!("{RENAME_DEVICE}{}", d.device),
            title: d.name.clone(),
            detail: words::last_seen(d, s.now_ms),
            enabled: p.sync,
            glyph: device_mark(d.kind),
            ..Default::default()
        }));
        devices.push(Row { kind: BUTTON, name: PAIR_DEVICE.into(), title: words::pair_a_device().into(), enabled: p.sync, glyph: MarkGlyph::Plus, ..Default::default() });
        if !s.devices.is_empty() {
            devices.push(space());
            devices.push(Row { kind: BUTTON, name: RESET_PAIRING.into(), title: words::unpair_this_device().into(), enabled: true, glyph: MarkGlyph::LogOut, ..Default::default() });
        }
    } else {
        let why = if s.not_restored { words::pairing_not_restored() } else { words::not_paired() };
        devices.push(Row { kind: MAIN, name: PAIR_DEVICE.into(), title: words::pair_a_device().into(), detail: why.into(), enabled: p.sync, ..Default::default() });
    }
    let mut needed: Vec<Row> = s.needed.iter().map(|(name, from_file)| info(name, if *from_file { words::installed_from_file().into() } else { String::new() })).collect();
    if s.needed.iter().any(|(_, from_file)| !from_file) {
        needed.push(Row { kind: BUTTON, name: INSTALL_NEEDED.into(), title: words::install().into(), enabled: !s.installing, ..Default::default() });
    }
    let devices_title = if s.paired { words::devices_section() } else { "" };
    let groups = [(devices_title, devices), (words::plugins_needed(), needed), (words::sync_server_section(), sync_rows(p, s))];
    model(groups.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| (title.to_string(), rows)).collect(), p, f, today)
}

fn space() -> Row {
    Row { kind: SPACE, ..Default::default() }
}

/// Use a sync server, and while it is on [`server_rows`]. In no group, the switch says how finding one by the
/// auth key goes.
fn sync_rows(p: &StoredPrefs, s: &SyncFacts) -> Vec<Row> {
    let state = if p.sync && !s.paired { words::sync_state(s.state, s.offset_s) } else { String::new() };
    let mut rows = vec![Row { kind: TOGGLE, name: "sync".into(), title: words::use_sync_server().into(), detail: state, on: p.sync, enabled: true, ..Default::default() }];
    if p.sync {
        rows.push(space());
        rows.extend(server_rows(s));
    }
    rows
}

/// nori's sync server or the user's own, whose address and auth key open under it, and the encrypted copy
/// kept there. Once other devices meet on a server, it alone is shown.
fn server_rows(s: &SyncFacts) -> Vec<Row> {
    let d = &s.server;
    let pick = |own: bool, detail: &str| {
        let (name, title) = if own { (SERVER_OWN, words::server_own()) } else { (SERVER_NORI, words::server_nori()) };
        Row { kind: PICK, name: name.into(), title: title.into(), detail: detail.into(), on: d.own == own, enabled: !d.fixed, ..Default::default() }
    };
    let input = |name: &str, title: &str, typed: &str, example: &str, wrong: Option<&str>| {
        Row { kind: INPUT, name: name.into(), title: title.into(), detail: typed.into(), button: example.into(), line: wrong.unwrap_or_default().into(), enabled: true, ..Default::default() }
    };
    let mut rows = Vec::new();
    if !d.fixed || !d.own {
        rows.push(pick(false, words::server_nori_detail()));
    }
    if !d.fixed || d.own {
        rows.push(pick(true, if d.fixed { &d.address } else { "" }));
    }
    if d.own {
        if !d.fixed {
            rows.push(Row { on: d.address.is_empty(), ..input(SYNC_ADDRESS, words::sync_address(), &d.address, words::SERVER_EXAMPLE, d.no_address.then_some(words::server_bad())) });
        }
        rows.push(input(SYNC_AUTH_KEY, words::auth_key(), &d.key, words::auth_key_placeholder(), d.no_key.then_some(words::auth_key_wrong())));
    }
    rows.push(if d.fixed { note(words::server_fixed()) } else { space() });
    rows.push(Row { kind: TOGGLE, name: KEEP_COPY.into(), title: words::keep_copy().into(), detail: words::keep_copy_detail().into(), on: s.keeps_copy, enabled: true, ..Default::default() });
    rows
}

/// The first run's pairing page: the sync server as Your devices has it.
pub fn setup_pair_rows(p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    model(vec![(String::new(), sync_rows(p, &f.sync))], p, f, today)
}

/// The dialog after the update that made devices pair: which sync server, and the copy there.
pub fn upgrade_rows(p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    model(vec![(String::new(), server_rows(&f.sync))], p, f, today)
}

/// The ask sheet's name for removing profile `id`, once confirmed.
pub const REMOVE_PROFILE: &str = "remove-profile:";

/// Display name and description of a lyrics service by core id.
fn service(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "BINILYRICS" => ("BiniLyrics", tr("Apple Music's lyrics, syllable by syllable, from a volunteer's copy. Unofficial.")),
        "BETTER_LYRICS" => ("BetterLyrics", tr("Apple Music's lyrics, syllable by syllable. Finds more with a key. Unofficial.")),
        "PAXSENIX" => ("PaxSenix", tr("Apple Music's lyrics, syllable by syllable, looked up another way. Unofficial.")),
        "LYRICS_PLUS" => ("LyricsPlus", tr("Apple Music's lyrics and others', syllable by syllable, from volunteers. Unofficial.")),
        "PAXSENIX_MUSIXMATCH" => ("PaxSenix: Musixmatch", tr("Musixmatch's lyrics, often word by word. Needs a PaxSenix key.")),
        "UNISON" => ("Unison", tr("Open, written and timed by listeners. Many songs word by word.")),
        "NETEASE" => ("NetEase Cloud Music", tr("The Chinese streaming service's own lyrics, often word by word. Unofficial.")),
        "KUGOU" => ("KuGou", tr("Strong on Chinese, Japanese and Korean music, often word by word. Unofficial.")),
        "LRCLIB" => ("LRCLIB", tr("Open and run by volunteers. Timed line by line, some songs word by word.")),
        "PAXSENIX_SPOTIFY" => ("PaxSenix: Spotify", tr("Spotify's lyrics, timed line by line. Needs a PaxSenix key.")),
        "YOUTUBE_MUSIC" => ("YouTube Music", tr("The words YouTube Music shows for the song. Not timed. Unofficial.")),
        _ => return None,
    })
}

/// The groups of settings page `page`: each section's title and rows, with the desktop's own: the output
/// device on Sound, About's facts.
fn groups(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, page: SettingsPage, today: Today) -> Vec<(String, Vec<Row>)> {
    let s = settings_model::state(p, settings_model::Output::default());
    let facts = PageFacts {
        parts: f.rules.settings.clone(),
        indexed: f.rules.indexed,
        folders: f.folders.iter().map(|(_, id)| id.clone()).collect(),
        has_downloads: f.has_downloads,
        syncing: f.syncing,
        stream_bytes: f.stream_bytes as i64,
        cover_bytes: f.cover_bytes as i64,
        lyrics_bytes: f.lyrics_bytes as i64,
        unsent_waiting: f.unsent.0,
        unsent_dropped: f.unsent.1,
        store: nori_host::store_build(),
        title_bar_choice: cfg!(not(target_os = "macos")),
        ..PageFacts::default()
    };
    let mut groups: Vec<(String, Vec<Row>)> = Vec::new();
    for sec in settings_pages::page(page, SettingsClient::Desktop, p, &s, &facts) {
        let rows: Vec<Row> = sec.rows.into_iter().filter(|r| r.shown).flat_map(|r| flag_rows(&r, &s).unwrap_or_else(|| row_of(r, p, &s, f, kinds, plugged).into_iter().collect())).flat_map(|r| {
            if r.kind != SEASONS {
                return vec![r];
            }
            // The four seasons' tiles and following the calendar as a switch under them, then the appearance:
            // the theme has no row on the desktop's page of the core, and it stands for it.
            let s = seasons(p, today);
            let tiles = Row { options: season_names().into_iter().zip(["Spring", "Summer", "Autumn", "Winter"]).map(|(label, value)| (label.into(), value.into())).collect(), ..r };
            let follow = Row { kind: TOGGLE, name: s.switch, title: option_words("season", "FOLLOW"), on: s.following, enabled: true, ..Default::default() };
            // The four modes as the core's chips for the theme are drawn (`SEGMENTS`).
            let appearance = Row { kind: SEGMENTS, chosen: Some(appearance_pick(p)), name: APPEARANCE.into(), title: tr("Appearance").into(), options: [tr("System"), tr("Day"), tr("Night"), tr("Midnight")].into_iter().zip(["System", "Day", "Night", "Midnight"]).map(|(label, value)| (label.into(), value.into())).collect(), enabled: true, ..Default::default() };
            vec![tiles, follow, appearance]
        }).collect();
        let mut rows = rows;
        match sec.id {
            SectionId::Output if page == SettingsPage::Sound => rows.insert(0, Row {
                kind: CHOICE, name: DEVICE.into(), title: tr("Output device").into(),
                detail: if f.device.is_empty() && !f.current_output.is_empty() {
                    let output = nori_core::outputs::output_look(f.current_output.clone());
                    words::output_name(output.port, output.name)
                } else {
                    String::new()
                },
                options: audio_outputs(f), enabled: true, ..Default::default()
            }),
            SectionId::Devices if page == SettingsPage::Devices => rows.insert(0, Row { kind: LINK, name: YOUR_DEVICES.into(), title: words::your_devices().into(), detail: words::your_devices_count(f.sync.paired, f.sync.devices.len()), enabled: true, ..Default::default() }),
            SectionId::Accounts => {
                for (rank, row) in rows.iter_mut().filter(|r| r.kind == SERVER).enumerate() {
                    row.rank = rank as i32;
                }
                rows.extend(f.sync.offers.iter().filter_map(|o| merge_row(o, p, kinds)));
            }
            _ => {}
        }
        // The season stands under a heading of its own, as on Android, above the rest of the theme.
        let (season, rows): (Vec<Row>, Vec<Row>) = match rows.iter().position(|r| r.kind == SEASONS) {
            Some(at) => {
                let mut rows = rows;
                let rest = rows.split_off(at + 2);
                (rows, rest)
            }
            None => (Vec::new(), rows),
        };
        if !season.is_empty() {
            groups.push((tr("Season").into(), season));
        }
        let title = section_title(sec.id);
        // Sections that share a title are one group here.
        match groups.last_mut() {
            Some((t, g)) if t == title => g.extend(rows),
            _ if rows.is_empty() => {}
            _ => groups.push((title.into(), rows)),
        }
    }
    if page == SettingsPage::About {
        return about(groups);
    }
    groups
}

/// About, as Android's: the version (pressed, it copies the report), the core's updates, what nori is built
/// with, and its license with the licenses page.
fn about(updates: Vec<(String, Vec<Row>)>) -> Vec<(String, Vec<Row>)> {
    let f = words::about_facts(env!("CARGO_PKG_VERSION"), cfg!(debug_assertions), std::env::consts::OS, std::env::consts::ARCH);
    let fact = |title: &str, detail: &str, end: &str, name: &str| Row { kind: FACT, name: name.into(), title: title.into(), detail: detail.into(), button: end.into(), enabled: true, ..Default::default() };
    let nori = vec![fact(&f.title, &f.build, tr("Copy"), COPY_REPORT)];
    let hood = f.parts.iter().map(|(what, line)| fact(what, line, "", "")).collect();
    let open = vec![
        fact(tr("nori is free software"), words::licence_line(), "AGPL-3.0", ""),
        Row { kind: PAGE, name: LICENCES.into(), title: tr("Licenses").into(), detail: tr("The libraries, fonts and data this app is made of, and their terms").into(), enabled: true, ..Default::default() },
    ];
    let mut groups = vec![("nori".to_string(), nori)];
    groups.extend(updates);
    groups.extend([(tr("Under the hood").to_string(), hood), (tr("Open source").to_string(), open)]);
    groups
}

/// The desktop's About report, as its version row copies it, with what the profile plays from
/// (`Core::source_report`) when one is open.
pub fn about_report(source: Option<String>) -> String {
    let facts = words::about_facts(env!("CARGO_PKG_VERSION"), cfg!(debug_assertions), std::env::consts::OS, std::env::consts::ARCH).report;
    match source {
        Some(source) => format!("{facts}\n{}: {}", tr("Source"), source.trim_end()),
        None => facts,
    }
}

/// A group of the licenses page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditGroup {
    Core,
    Desktop,
    Data,
}

/// Everything the desktop is built from that is not nori's, grouped (`nori_core::credits`).
fn credits() -> Vec<(CreditGroup, Vec<nori_core::credits::Credit>)> {
    use nori_core::credits::{client_credits, core_credits, data_credits, CreditClient::Desktop};
    vec![(CreditGroup::Core, core_credits(Desktop)), (CreditGroup::Desktop, client_credits(Desktop)), (CreditGroup::Data, data_credits(Desktop))]
}

/// The licenses page: each group's heading, then its credits, the license at each one's end.
pub fn licence_rows(p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    let mut at = 0;
    let groups = credits()
        .into_iter()
        .map(|(group, list)| {
            let rows = list
                .into_iter()
                .map(|c| {
                    at += 1;
                    Row { kind: FACT, name: format!("{LICENCE}{}", at - 1), title: c.name, detail: c.what, button: c.licence, enabled: true, ..Default::default() }
                })
                .collect();
            (words::credit_group(group).to_string(), rows)
        })
        .collect();
    model(groups, p, f, today)
}

/// The credit at `at` on the licenses page: its name, whose it is, its terms, and their full text.
pub fn licence(at: usize) -> Option<(String, String, String, &'static str)> {
    let c = credits().into_iter().flat_map(|(_, list)| list).nth(at)?;
    let text = c.file.as_deref().map_or(Some(tr("No license text to reproduce.")), licence_text)?;
    Some((c.name, c.copyright, c.licence, text.trim()))
}

/// The bundled text of license `file` (`Credit::file`), the same texts the Android app ships.
fn licence_text(file: &str) -> Option<&'static str> {
    macro_rules! texts {
        ($($file:literal),*) => {
            match file {
                $($file => Some(include_str!(concat!("../../../android/app/src/main/assets/licences/", $file, ".txt"))),)*
                _ => None,
            }
        };
    }
    texts!("Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "GPL-3.0", "MIT", "MPL-2.0", "OFL-1.1")
}

/// Rows of settings tab `tab`: each group's heading, then its rows with first and last marked.
pub fn rows(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, tab: i32, today: Today) -> ModelRc<SettingRow> {
    let page = tab_page(f, tab);
    let mut groups = groups(p, f, kinds, plugged, page, today);
    // Fold only the page. Search always shows matching controls directly.
    if page == SettingsPage::Sound {
        if let Some((title, rows)) = groups.iter_mut().find(|(t, _)| t == section_title(SectionId::AdvancedOutput)) {
            if !f.advanced_output_open {
                rows.clear();
            }
            let fold = if f.advanced_output_open { Fold::Open } else { Fold::Shut };
            rows.insert(0, Row { kind: LINK, name: ADVANCED_OUTPUT.into(), title: title.clone(), fold, enabled: true, ..Default::default() });
        }
    }
    self::model(groups, p, f, today)
}

/// Keep editor shortcuts on the same card as matching switches, including when
/// a localized name for "Equalizer" itself occurs in "AutoEQ".
fn equalizer_shortcuts(find: &nori_core::pages::Find) -> Vec<Row> {
    let shortcuts: [(&str, &str, &[&str]); 5] = [
        (EQUALIZER, tr("Bands"), &[tr("Frequency"), tr("Gain"), tr("Graphic"), tr("Parametric"), tr("Filter type"), tr("Audio channel")]),
        ("eq-presets", tr("Presets"), &[]),
        ("eq-headphones", tr("Headphones"), &["AutoEQ"]),
        ("eq-profiles", tr("Profiles"), &[tr("Save")]),
        ("eq-output", tr("Output"), &[tr("Auto pre-amp"), tr("Balance"), tr("Mono"), tr("Limiter"), tr("Ceiling")]),
    ];
    shortcuts.into_iter().filter(|(_, title, terms)| find.keeps(&[title]) || find.keeps(terms)).map(|(key, title, _)| {
        Row { kind: LINK, name: key.into(), title: title.into(), enabled: true, ..Default::default() }
    }).collect()
}

/// A setting in full where its row in Settings keeps to a shorter line or none: a search finds it by these words too.
fn search_hint(name: &str) -> &'static str {
    match name {
        DEVICE => tr("Audio output"),
        "hiRes" => tr("High quality output"),
        "maxRate" => tr("Highest sample rate"),
        "soundBypass" => tr("No processing on this output"),
        "profilePerOutput" => tr("Remember sound per device"),
        "loudnessLevel" => "LUFS",
        "castDevices" => tr("DLNA and Chromecast devices on your network"),
        "similarListenBrainz" => tr("Asks ListenBrainz for instant mixes and autoplay. Sends the artist and song name"),
        _ => "",
    }
}

/// Search complete sections so a dependent control always keeps its switch and context.
pub fn matching_groups(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, query: &str, today: Today) -> ModelRc<SettingRow> {
    let query = query.trim();
    let term = if query.eq_ignore_ascii_case("eq") || query.eq_ignore_ascii_case("equalizer") { tr("Equalizer") } else { query };
    let find = nori_core::pages::Find::new(term);
    let mut matched = Vec::new();
    let mut related = Vec::new();
    for tab in tabs(&f.rules.settings) {
        let Tab::Page(page) = tab else { continue };
        let category = tab_name(tab);
        for (section, mut rows) in groups(p, f, kinds, plugged, page, today) {
            let mut direct = rows.iter().any(|r| find.keeps(&[&r.title]));
            // Keep dependent switches with their parent. Some sections share a single editor
            // or ordering, or explain why a control is disabled, and only make sense as a unit.
            // Your devices holds pairing and the sync server behind its one row.
            let matches = |r: &Row| find.keeps(&[&r.title, &r.detail, search_hint(&r.name)]) || (r.name == YOUR_DEVICES && find.keeps(&[words::pair_a_device(), words::sync_server_section(), words::use_sync_server(), words::server_own(), words::sync_address(), words::auth_key(), words::keep_copy()])) || r.options.iter().any(|(label, _)| find.keeps(&[label]));
            if !find.keeps(&[category, &section]) {
                let mut links = if page == SettingsPage::Sound && rows.iter().any(|r| r.name == EQUALIZER) {
                    equalizer_shortcuts(&find)
                } else {
                    Vec::new()
                };
                if links.is_empty() && !rows.iter().any(&matches) {
                    continue;
                }
                if !rows.iter().any(|r| matches!(r.kind, NOTE | RANKED | HOME_ROW | SEASONS | SERVER) || r.name == "crossfadeSec") {
                    let mut include = Vec::with_capacity(rows.len());
                    for family in rows.chunk_by(|_, next| next.nested) {
                        include.resize(include.len() + family.len(), family.iter().any(&matches));
                    }
                    let mut keep = include.into_iter();
                    rows.retain(|_| keep.next().unwrap_or(false));
                }
                if !links.is_empty() {
                    direct = true;
                    links.retain(|link| !rows.iter().any(|r| r.name == link.name));
                    rows.splice(..0, links);
                }
            }
            let title = if section.is_empty() || section == category { category.to_owned() } else { format!("{category} · {section}") };
            let results = if direct { &mut matched } else { &mut related };
            results.push((title, rows));
        }
    }
    matched.extend(related);
    model(matched, p, f, today)
}

/// Home's rows' page, opened from Look.
pub fn home_rows(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, today: Today) -> ModelRc<SettingRow> {
    self::model(groups(p, f, kinds, plugged, SettingsPage::HomeRows, today), p, f, today)
}

/// The settings the queue offers (the core's `queue_settings`) as `modes`, those of the device playing it, have
/// them, as choice rows in Settings' words, `on` while each is lit.
pub fn queue_settings(p: &StoredPrefs, modes: Option<settings_model::QueueModes>) -> ModelRc<SettingRow> {
    let state = settings_model::state(p, settings_model::Output::default());
    let rows: Vec<SettingRow> = settings_model::queue_settings(modes)
        .into_iter()
        .map(|q| {
            let options: Vec<SharedString> = q.spec.options.iter().map(|v| option_words(&q.spec.name, v).into()).collect();
            SettingRow {
                name: q.spec.name.as_str().into(),
                title: setting_words(&q.spec.name, &state).0.into(),
                chosen: q.spec.options.iter().position(|v| *v == q.value).map_or(-1, |i| i as i32),
                options: ModelRc::new(VecModel::from(options)),
                on: q.on,
                enabled: true,
                ..Default::default()
            }
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// The first run's last page: Settings' own season group and its appearance row, as Settings draws them.
pub fn setup_look_rows(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, today: Today) -> ModelRc<SettingRow> {
    let look = groups(p, f, kinds, plugged, SettingsPage::Look, today)
        .into_iter()
        .filter_map(|(title, rows)| {
            let rows: Vec<Row> = if title == tr("Season") { rows } else { rows.into_iter().filter(|r| r.name == APPEARANCE).collect() };
            (!rows.is_empty()).then_some((title, rows))
        })
        .collect();
    self::model(look, p, f, today)
}

/// The first run's online lookups: each one's own switch, as Settings draws it.
pub fn setup_online_rows(p: &StoredPrefs, f: &Facts, kinds: &Kinds, plugged: &Plugged, today: Today) -> ModelRc<SettingRow> {
    let mut groups = groups(p, f, kinds, plugged, SettingsPage::SetupOnline, today);
    // The first question it is asked keeps the whole of what ListenBrainz is for and what it is sent.
    for row in groups.iter_mut().flat_map(|(_, rows)| rows).filter(|r| r.name == "similarListenBrainz") {
        row.detail = search_hint(&row.name).into();
    }
    self::model(groups, p, f, today)
}

/// `groups` as the page draws them: each heading, then its rows with first and last marked.
fn model(groups: Vec<(String, Vec<Row>)>, p: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    ModelRc::new(VecModel::from(lines(groups, p, f, today)))
}

/// `groups` as the page's rows: each group's heading, then its rows on their plate.
fn lines(groups: Vec<(String, Vec<Row>)>, p: &StoredPrefs, f: &Facts, today: Today) -> Vec<SettingRow> {
    let mut out = Vec::new();
    for (title, mut rows) in groups {
        // The switch governs the entire list. Keep it outside the plate and the drag order.
        if rows.first().is_some_and(|r| r.name == "lyricsOnline") && rows.iter().any(|r| r.kind == RANKED) {
            let master = rows.remove(0);
            out.push(SettingRow {
                kind: HEADING, name: master.name.into(), title: master.title.into(), on: master.on, enabled: master.enabled,
                ..Default::default()
            });
        } else if rows.first().is_some_and(|r| matches!(r.kind, LINK | PAGE) && r.title == title) {
            if !out.is_empty() {
                out.push(SettingRow { kind: SPACE, ..Default::default() });
            }
        } else if !title.is_empty() || !out.is_empty() {
            out.push(SettingRow { kind: HEADING, title: title.to_uppercase().into(), ..Default::default() });
        }
        // Rows on a plate share it; the plate's corners round where a row without one (a note, the tiles,
        // the appearance) or the group's end meets it.
        let plated: Vec<bool> = rows.iter().map(|r| !matches!(r.kind, NOTE | SEASONS | README_HEADING | README_TEXT | README_ITEM | README_CODE | SPACE | MAIN)).collect();
        let n = rows.len();
        for (i, r) in rows.into_iter().enumerate() {
            let v = match Target::of(&r.name) {
                Target::Device => f.device.clone(),
                Target::Setting(name) => settings_model::value_of(p, name).unwrap_or_default(),
            };
            let chosen = if let Some(c) = r.chosen {
                c
            } else if r.kind == SEASONS {
                seasons(p, today).worn
            } else if r.kind == RANKED || r.kind == SERVER || r.kind == HOME_ROW {
                r.rank
            } else { r.options.iter().position(|o| o.1 == v).map_or(-1, |i| i as i32) };
            let labels: Vec<SharedString> = r.options.iter().map(|o| o.0.as_str().into()).collect();
            out.push(SettingRow {
                kind: r.kind,
                nested: r.nested,
                searchable: r.kind == CHOICE && nori_core::browse::filter_search_offered(labels.len() as u32) && matches!(PluginAct::of(&r.name), Some(PluginAct::Row(..))),
                name: r.name.into(),
                title: r.title.into(),
                detail: r.detail.into(),
                on: r.on,
                enabled: r.enabled,
                options: ModelRc::new(VecModel::from(labels)),
                chosen,
                button: r.button.into(),
                value: r.value,
                min: r.min,
                max: r.max,
                keyed: r.keyed,
                shares: ModelRc::new(VecModel::from(r.shares)),
                breakdown: ModelRc::new(VecModel::from(r.breakdown.into_iter().map(SharedString::from).collect::<Vec<_>>())),
                line: r.line.into(),
                control: r.control.into(),
                values: ModelRc::new(VecModel::from(r.options.iter().map(|o| SharedString::from(o.1.as_str())).collect::<Vec<_>>())),
                icon: r.icon,
                glyph: r.glyph,
                letter: r.letter.into(),
                picture: r.picture,
                lit: ModelRc::new(VecModel::from(r.lit)),
                fold: r.fold,
                members: if r.members.is_empty() { ModelRc::default() } else { ModelRc::new(VecModel::from(r.members)) },
                first: i == 0 || !plated[i - 1],
                last: i + 1 == n || !plated[i + 1],
            });
        }
    }
    out
}

/// A page over Settings › Plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginPage {
    Browser,
    Repos,
    /// A plugin's page, installed or only offered, by its id.
    Plugin(String),
    /// One of an installed plugin's own pages: the plugin, and the page row it opens from.
    Sub { plugin: String, page: String },
}

/// What a plugin's tile shows and what its icon was asked by.
#[derive(Default)]
pub struct Icons {
    /// Each plugin's icon as last heard; None for one that has none.
    pub read: HashMap<String, Option<slint::Image>>,
    /// Asked already: the plugin, and the address its offer gave.
    pub asked: HashSet<(String, Option<String>)>,
}

/// A local package has no known plugin id until its preview arrives.
pub enum Getting {
    Picking,
    Package(String),
}

/// The plugins as Settings › Plugins shows them: installed, offered by the repos, and the repos.
#[derive(Default)]
pub struct Plugged {
    /// As their plugins said them last (`Watched::as_said`).
    pub cards: Vec<PluginCard>,
    /// Rows that show but take no input now, by plugin and row.
    pub off: HashSet<(String, String)>,
    /// Each plugin's assets, those that have some.
    pub assets: HashMap<String, Vec<AssetLine>>,
    /// The connected devices plugins control.
    pub controlled: Vec<ControlledDevice>,
    /// The plugins whose rows the devices panel shows too.
    pub panel: Vec<PluginCard>,
    /// What the dialog over the window shows.
    pub dialog: Option<PageDialog>,
    pub repos: Vec<Repo>,
    /// A repo typed is being looked for.
    pub adding_repo: bool,
    pub shelf: Shelf,
    /// The pages open over the list.
    pub stack: Vec<PluginPage>,
    /// The browser's search, and the repo it is narrowed to.
    pub query: String,
    pub repo_shown: Option<String>,
    /// The category the browser shows; none for its first.
    pub category_shown: Option<Category>,
    /// What the README was last asked for ([`Plugged::readme_wanted`]), and what came.
    pub readme_asked: Option<(String, Option<String>, Option<String>)>,
    pub readme: Vec<ReadmeBlock>,
    pub icons: Icons,
    /// The first screen shows: its offers' tiles are wanted too.
    pub choosing: bool,
    /// The switch over every plugin (the `pluginsOff` setting) is on.
    pub all_off: bool,
    /// The plugin whose package is on its way for its install sheet, or whose install is: no other
    /// version is got meanwhile.
    pub getting: Option<Getting>,
    /// The account pictures decoded (the profiles', their channels'), by their address.
    pub pictures: HashMap<String, slint::Image>,
    /// The data directory, which keeps the pictures picked for profiles.
    pub data: std::path::PathBuf,
}

impl Plugged {
    /// The system picker can leave the main window usable. Only one request may
    /// be preparing the install sheet at a time.
    pub fn begin_preview(&mut self, request: Getting) -> bool {
        if self.getting.is_some() {
            return false;
        }
        self.getting = Some(request);
        true
    }

    /// The address of the picture `sv`'s circle shows, which [`Plugged::pictures`] keeps it by: the one
    /// picked, else its account's beside its letter.
    pub fn picture_of(&self, sv: &SavedServer) -> Option<String> {
        match sv.icon {
            ProfileIcon::Picture => nori_core::covers::profile_picture(self.data.to_string_lossy().into(), sv.clone(), 0),
            _ => sv.picture.clone(),
        }
    }

    /// What the repos offer, as last read.
    pub fn offers(&self) -> &[Offer] {
        match &self.shelf {
            Shelf::Read(o) => &o.offers,
            Shelf::Asking(offers) => offers,
            Shelf::Unasked => &[],
        }
    }

    /// Plugin `id`'s tile: its icon, or the letter of `name` once it is known to have none; neither
    /// before its icon was heard of.
    fn tile(&self, id: &str, name: &str) -> (slint::Image, String) {
        match self.icons.read.get(id) {
            Some(Some(icon)) => (icon.clone(), String::new()),
            Some(None) => (slint::Image::default(), name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()),
            None => (slint::Image::default(), String::new()),
        }
    }

    /// The plugins whose tiles show now and were not asked for yet, each with its offer, marked asked.
    pub fn icons_wanted(&mut self) -> Vec<(String, Option<Offer>)> {
        let offers = self.offers();
        let offer = |id: &str| nori_plugins::offer_of(offers, id, self.cards.iter().find(|c| c.id == id)).map(|(_, o)| o.clone());
        let shown: Vec<String> = match self.stack.last() {
            None => {
                let chosen_from = if self.choosing { nori_plugins::provider_offers(offers.to_vec(), self.cards.clone(), self.all_off) } else { Vec::new() };
                self.cards.iter().map(|c| c.id.clone()).chain(chosen_from.into_iter().map(|o| o.id)).collect()
            }
            Some(PluginPage::Browser) => nori_plugins::offers_found(offers.to_vec(), self.query.clone(), self.repo_shown.clone()).into_iter().map(|o| o.id).collect(),
            Some(PluginPage::Repos) => Vec::new(),
            Some(PluginPage::Plugin(id)) => vec![id.clone()],
            Some(PluginPage::Sub { .. }) => Vec::new(),
        };
        let wanted: Vec<(String, Option<Offer>)> = shown.into_iter().map(|id| (id.clone(), offer(&id))).collect();
        let fresh: Vec<_> = wanted.into_iter().filter(|(id, o)| !self.icons.asked.contains(&(id.clone(), o.as_ref().and_then(|o| o.icon.clone())))).collect();
        self.icons.asked.extend(fresh.iter().map(|(id, o)| (id.clone(), o.as_ref().and_then(|o| o.icon.clone()))));
        fresh
    }

    /// What the open plugin page's README has to be asked for: again when the plugin's version or the
    /// offer's address changed. None when asked already.
    pub fn readme_wanted(&mut self) -> Option<(String, Option<Offer>)> {
        let Some(PluginPage::Plugin(id)) = self.stack.last() else { return None };
        let id = id.clone();
        let card = self.cards.iter().find(|c| c.id == id);
        let offer = nori_plugins::offer_of(self.offers(), &id, card).map(|(_, o)| o.clone());
        let asked = (id.clone(), card.map(|c| c.version.clone()), offer.as_ref().and_then(|o| o.readme.clone()));
        if self.readme_asked.as_ref() == Some(&asked) {
            return None;
        }
        if self.readme_asked.as_ref().is_none_or(|a| a.0 != id) {
            self.readme.clear();
        }
        self.readme_asked = Some(asked);
        Some((id, offer))
    }

    /// Plugin `id`'s README came; the page may have moved on.
    pub fn readme_came(&mut self, id: &str, blocks: Vec<ReadmeBlock>) {
        if self.readme_asked.as_ref().is_some_and(|a| a.0 == id) {
            self.readme = blocks;
        }
    }

    /// What a plugin's kind says of itself; nori's own kinds are worded by the client.
    pub fn about_of(&self, kind: &ServerKind) -> Option<&str> {
        let ServerKind::Plugin { id } = kind else { return None };
        self.cards.iter().find(|c| c.id == *id)?.about.as_deref()
    }

    /// Closes the pages of a plugin just removed.
    pub fn gone(&mut self, id: &str) {
        self.stack.retain(|p| !matches!(p, PluginPage::Plugin(top) | PluginPage::Sub { plugin: top, .. } if top == id));
    }

    /// Closes the plugin pages whose page row went, with those over them, in Settings › Plugins and in
    /// the dialog; the dialog closes once what it shows went.
    pub fn pages_settled(&mut self) {
        let mut path = Vec::new();
        let standing = self
            .stack
            .iter()
            .take_while(|p| match p {
                PluginPage::Sub { plugin, page } => {
                    path.push(page.clone());
                    self.cards.iter().find(|c| c.id == *plugin).is_some_and(|c| nori_plugins::pages_standing(&c.rows, &path) == path.len())
                }
                _ => {
                    path.clear();
                    true
                }
            })
            .count();
        self.stack.truncate(standing);
        let standing = self.dialog.as_ref().and_then(|d| Some(nori_plugins::pages_standing(&self.dialog_card()?.rows, &d.pages)));
        match (standing, &mut self.dialog) {
            (Some(n), Some(d)) => d.pages.truncate(n),
            _ => self.dialog = None,
        }
        if self.dialog.as_ref().is_some_and(|d| matches!(d.root, DialogRoot::Plugin(_)) && d.pages.is_empty()) {
            self.dialog = None;
        }
    }

    /// The plugin whose rows the dialog shows.
    fn dialog_card(&self) -> Option<&PluginCard> {
        match &self.dialog.as_ref()?.root {
            DialogRoot::Device(id) => self.controlled.iter().find(|d| d.id == *id).map(|d| &d.card),
            DialogRoot::Plugin(id) => self.panel.iter().find(|c| c.id == *id),
        }
    }

    /// Opens the dialog, opens a page in it, goes back a page or closes it.
    pub fn dialog_act(&mut self, act: PluginAct) {
        match act {
            PluginAct::DeviceOpen(device) => self.dialog = Some(PageDialog { root: DialogRoot::Device(device), pages: Vec::new() }),
            PluginAct::DeviceClose => self.dialog = None,
            PluginAct::DialogPage(plugin, page) => match &mut self.dialog {
                Some(d) => d.pages.push(page),
                None => self.dialog = Some(PageDialog { root: DialogRoot::Plugin(plugin), pages: vec![page] }),
            },
            PluginAct::DialogBack => {
                if let Some(d) = &mut self.dialog {
                    d.pages.pop();
                }
            }
            _ => return,
        }
        self.pages_settled();
    }
}

/// What the dialog over the window shows: what it opened on, and the plugin's pages opened in it since, the
/// first on the plugin's own page and each after it on the one before.
#[derive(Debug, Clone, PartialEq)]
pub struct PageDialog {
    pub root: DialogRoot,
    pub pages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DialogRoot {
    /// A controlled device's settings, by its id.
    Device(String),
    /// A page of a plugin's the devices panel opened, by the plugin's id: the dialog's first page.
    Plugin(String),
}

/// What the plugin repos offer, as far as they were asked.
#[derive(Default)]
pub enum Shelf {
    #[default]
    Unasked,
    /// Keep a partial catalog usable on the welcome while retrying the other repositories.
    Asking(Vec<Offer>),
    Read(Offers),
}

/// What a row of Settings › Plugins does, by its name.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginAct {
    /// Switches the plugin on or off.
    Turn(String),
    /// Keeps the plugin at its version, or lets it update.
    Hold(String),
    /// A row of the plugin's page, by its id.
    Row(String, String),
    Remove(String),
    /// The switch over every plugin (the `pluginsOff` setting).
    AllOff,
    /// Opens the system picker for a package or an unpacked plugin.
    Install,
    InstallFolder,
    /// Installs the plugin its sheet shows.
    InstallPreview,
    Look,
    /// Installs version `.1` (newest first) of offer `.0`.
    Get(u32, u32),
    /// The page at this address, in the browser.
    Open(String),
    /// The browser, or the repos, over what shows.
    Browser,
    Repos,
    /// A plugin's page over what shows.
    Page(String),
    /// One of a plugin's own pages over what shows: the plugin and the page row.
    SubPage(String, String),
    /// Back to what the page shown covers.
    Back,
    /// The browser's search, as typed.
    Search,
    /// The browser narrowed to a repo: its chip.
    Chip,
    /// The category the browser shows: its chip.
    Category,
    /// Asks for a repo's address, under the warning that it isn't nori's.
    AddRepo,
    RemoveRepo(String),
    /// Asks for a new name for the repo at this address.
    RenameRepo(String),
    /// A controlled device's noise control, by the device's id.
    Noise(String),
    /// A plugin's flags row: its id, the row and the bits switching this option stores.
    Flags(String, String, u64),
    /// A controlled device's settings, in a dialog over the window.
    DeviceOpen(String),
    /// Closes that dialog.
    DeviceClose,
    /// One of a plugin's pages, in the dialog over the window (opening it from the devices panel): the
    /// plugin and the page row.
    DialogPage(String, String),
    /// Back to the dialog's page before.
    DialogBack,
    /// Lets a plugin fetch its assets on mobile data.
    AllowMobile(String),
    /// Lets a plugin open the pipes it asks for, once its sheet says which.
    AllowPipes(String),
    /// Lets a plugin connect to any website, once its sheet asked.
    AllowAnyHost(String),
    /// Installs what the install sheet showed once the sheet after it allowed any website.
    InstallAnyHost,
    /// The first screen's choice: this kind's form.
    Choose(ServerKind),
    /// Turns an installed plugin on: the first screen's choice of one that is off, or a restart of one
    /// safe mode stopped.
    TurnOn(String),
    /// The first screen's choice of a plugin not installed: its page.
    OfferPage(String),
    /// Every plugin and the repos, over the first screen.
    Sheet,
    /// Back from the form to the first screen.
    ChooseAgain,
    /// A provider's page: adds it and opens its sign-in, or goes on as a guest.
    AddSigningIn,
    AddAsGuest,
}

impl PluginAct {
    /// Parses a row name of Settings › Plugins; None for any other.
    pub fn of(name: &str) -> Option<PluginAct> {
        let (what, rest) = name.split_once(':').unwrap_or((name, ""));
        let id = || rest.to_string();
        Some(match what {
            "plugin-on" => PluginAct::Turn(id()),
            "plugin-hold" => PluginAct::Hold(id()),
            "plugin-row" => {
                let (plugin, row) = rest.split_once(':')?;
                PluginAct::Row(plugin.into(), row.into())
            }
            "plugin-remove" => PluginAct::Remove(id()),
            "plugins-off" => PluginAct::AllOff,
            "plugin-install" => PluginAct::Install,
            "plugin-install-folder" => PluginAct::InstallFolder,
            "plugin-install-preview" => PluginAct::InstallPreview,
            "plugin-install-any-host" => PluginAct::InstallAnyHost,
            "plugin-look" => PluginAct::Look,
            "plugin-get" => {
                let (offer, version) = rest.split_once(':')?;
                PluginAct::Get(offer.parse().ok()?, version.parse().ok()?)
            }
            "plugin-open" => PluginAct::Open(id()),
            "plugin-browser" => PluginAct::Browser,
            "plugin-repos" => PluginAct::Repos,
            "plugin-page" => PluginAct::Page(id()),
            "plugin-subpage" => {
                let (plugin, page) = rest.split_once(':')?;
                PluginAct::SubPage(plugin.into(), page.into())
            }
            "plugin-back" => PluginAct::Back,
            "plugin-search" => PluginAct::Search,
            "plugin-chip" => PluginAct::Chip,
            "plugin-category" => PluginAct::Category,
            "repo-add" => PluginAct::AddRepo,
            "repo-remove" => PluginAct::RemoveRepo(id()),
            "repo-rename" => PluginAct::RenameRepo(id()),
            "device-noise" => PluginAct::Noise(id()),
            "plugin-flags" => {
                let (row, bits) = rest.rsplit_once(':')?;
                let (plugin, row) = row.split_once(':')?;
                PluginAct::Flags(plugin.into(), row.into(), bits.parse().ok()?)
            }
            "device-open" => PluginAct::DeviceOpen(id()),
            "device-close" => PluginAct::DeviceClose,
            "device-page" => {
                let (plugin, page) = rest.split_once(':')?;
                PluginAct::DialogPage(plugin.into(), page.into())
            }
            "device-back" => PluginAct::DialogBack,
            "plugin-mobile" => PluginAct::AllowMobile(id()),
            "plugin-pipes" => PluginAct::AllowPipes(id()),
            "plugin-any-host" => PluginAct::AllowAnyHost(id()),
            "provider-own" => PluginAct::Choose(ServerKind::Subsonic),
            "provider-jellyfin" => PluginAct::Choose(ServerKind::Jellyfin),
            "provider-local" => PluginAct::Choose(ServerKind::Local),
            "provider" => PluginAct::Choose(ServerKind::Plugin { id: id() }),
            "provider-on" => PluginAct::TurnOn(id()),
            "provider-offer" => PluginAct::OfferPage(id()),
            "plugins-sheet" => PluginAct::Sheet,
            "provider-again" => PluginAct::ChooseAgain,
            "provider-sign-in" => PluginAct::AddSigningIn,
            "provider-guest" => PluginAct::AddAsGuest,
            _ => return None,
        })
    }

    /// The row name that parses as `self`.
    pub fn name(&self) -> String {
        match self {
            PluginAct::Turn(id) => format!("plugin-on:{id}"),
            PluginAct::Hold(id) => format!("plugin-hold:{id}"),
            PluginAct::Row(id, row) => format!("plugin-row:{id}:{row}"),
            PluginAct::Remove(id) => format!("plugin-remove:{id}"),
            PluginAct::AllOff => "plugins-off".into(),
            PluginAct::Install => "plugin-install".into(),
            PluginAct::InstallFolder => "plugin-install-folder".into(),
            PluginAct::InstallPreview => "plugin-install-preview".into(),
            PluginAct::InstallAnyHost => "plugin-install-any-host".into(),
            PluginAct::Look => "plugin-look".into(),
            PluginAct::Get(offer, version) => format!("plugin-get:{offer}:{version}"),
            PluginAct::Open(url) => format!("plugin-open:{url}"),
            PluginAct::Browser => "plugin-browser".into(),
            PluginAct::Repos => "plugin-repos".into(),
            PluginAct::Page(id) => format!("plugin-page:{id}"),
            PluginAct::SubPage(plugin, page) => format!("plugin-subpage:{plugin}:{page}"),
            PluginAct::Back => "plugin-back".into(),
            PluginAct::Search => "plugin-search".into(),
            PluginAct::Chip => "plugin-chip".into(),
            PluginAct::Category => "plugin-category".into(),
            PluginAct::AddRepo => "repo-add".into(),
            PluginAct::RemoveRepo(url) => format!("repo-remove:{url}"),
            PluginAct::RenameRepo(url) => format!("repo-rename:{url}"),
            PluginAct::Noise(device) => format!("device-noise:{device}"),
            PluginAct::Flags(plugin, row, bits) => format!("plugin-flags:{plugin}:{row}:{bits}"),
            PluginAct::DeviceOpen(device) => format!("device-open:{device}"),
            PluginAct::DeviceClose => "device-close".into(),
            PluginAct::DialogPage(plugin, page) => format!("device-page:{plugin}:{page}"),
            PluginAct::DialogBack => "device-back".into(),
            PluginAct::AllowMobile(id) => format!("plugin-mobile:{id}"),
            PluginAct::AllowPipes(id) => format!("plugin-pipes:{id}"),
            PluginAct::AllowAnyHost(id) => format!("plugin-any-host:{id}"),
            PluginAct::Choose(ServerKind::Subsonic) => "provider-own".into(),
            PluginAct::Choose(ServerKind::Jellyfin) => "provider-jellyfin".into(),
            PluginAct::Choose(ServerKind::Local) => "provider-local".into(),
            PluginAct::Choose(ServerKind::Plugin { id }) => format!("provider:{id}"),
            // Never offered: a group is made of saved profiles, not added.
            PluginAct::Choose(ServerKind::Group) => String::new(),
            PluginAct::TurnOn(id) => format!("provider-on:{id}"),
            PluginAct::OfferPage(id) => format!("provider-offer:{id}"),
            PluginAct::Sheet => "plugins-sheet".into(),
            PluginAct::ChooseAgain => "provider-again".into(),
            PluginAct::AddSigningIn => "provider-sign-in".into(),
            PluginAct::AddAsGuest => "provider-guest".into(),
        }
    }
}

/// Settings › Plugins and the pages it opens, as they draw: the page's rows.
pub fn plugin_rows(p: &Plugged, prefs: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    model(plugin_groups(p, prefs.plugins_off), prefs, f, today)
}

fn plugin_groups(p: &Plugged, all_off: bool) -> Vec<(String, Vec<Row>)> {
    match p.stack.last() {
        None => plugin_list(p, all_off),
        Some(PluginPage::Browser) => browser(p),
        Some(PluginPage::Repos) => repos_page(p),
        Some(PluginPage::Plugin(id)) => plugin_page(p, id),
        Some(PluginPage::Sub { plugin, page }) => sub_page(p, plugin, page),
    }
}

/// Page `page` of installed plugin `plugin`, under its head: the rows on it.
fn sub_page(p: &Plugged, plugin: &str, page: &str) -> Vec<(String, Vec<Row>)> {
    let Some(c) = p.cards.iter().find(|c| c.id == plugin) else { return Vec::new() };
    let mut groups = card_groups(String::new(), c, Some(page), Vec::new(), &p.off, |_| true, Opens::Settings);
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

/// The first screen as it draws: what a new profile can play from, then, apart, a new group of saved profiles.
pub fn provider_rows(p: &Plugged, kinds: &Kinds, prefs: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    let group = Row { kind: PLUGIN, name: NEW_GROUP.into(), title: tr("New group").into(), detail: tr("Several profiles as one library").into(), glyph: MarkGlyph::Group, enabled: true, ..Default::default() };
    model(vec![(String::new(), provider_choices(p, kinds)), (String::new(), vec![group])], prefs, f, today)
}

/// The install has no profile yet: the first screen is the welcome.
pub fn first_run(prefs: &StoredPrefs) -> bool {
    prefs.servers.is_empty()
}

/// The first run keeps a place for each featured plugin while the repositories are being read.
pub fn welcome_choices(p: &Plugged, kinds: &Kinds) -> WelcomeChoices {
    let active = kinds.providers().into_iter().map(|i| i.kind).collect();
    let offered = nori_plugins::provider_offers(p.offers().to_vec(), p.cards.clone(), p.all_off).into_iter().map(|o| o.id).collect();
    nori_core::providers::flow::welcome_choices(active, offered)
}

/// How a welcome source's row ends, as app.slint's `SourceRow::mark` numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMark {
    /// Picked or not.
    Pick(bool),
    /// Its plugin installing.
    Installing,
    /// Its sign-in, not done yet.
    Connect,
    /// Its profile in.
    Added,
    /// Waiting for an offer, or no compatible version here.
    Unavailable,
}

impl SourceMark {
    fn number(self) -> i32 {
        match self {
            SourceMark::Pick(false) => 0,
            SourceMark::Pick(true) => 1,
            SourceMark::Installing => 2,
            SourceMark::Connect => 3,
            SourceMark::Added => 4,
            SourceMark::Unavailable => 5,
        }
    }
}

/// A welcome source as a row: its tile, its name and what it is, ending in `mark`.
pub fn source_row(p: &Plugged, kinds: &Kinds, source: &WelcomeSource, mark: SourceMark) -> crate::SourceRow {
    let mark = mark.number();
    match source {
        WelcomeSource::Kind { kind: ServerKind::Subsonic } => crate::SourceRow {
            title: "Navidrome".into(), detail: tr("Or another OpenSubsonic server").into(), glyph: MarkGlyph::Subsonic, mark, ..Default::default()
        },
        WelcomeSource::Kind { kind: kind @ ServerKind::Jellyfin } => {
            let title = words::provider_of(kinds, kind).name.into();
            crate::SourceRow { title, detail: tr("Music on your Jellyfin server").into(), glyph: MarkGlyph::Jellyfin, mark, ..Default::default() }
        }
        WelcomeSource::Kind { kind: kind @ ServerKind::Local } => {
            let title = words::provider_of(kinds, kind).name.into();
            crate::SourceRow { title, detail: tr("Music in folders on this computer").into(), glyph: MarkGlyph::Files, mark, ..Default::default() }
        }
        WelcomeSource::Kind { kind: kind @ ServerKind::Plugin { id } } => plugin_source(p, id, &words::provider_of(kinds, kind).name, mark),
        // Never a place music is found (`welcome_choices`).
        WelcomeSource::Kind { kind: ServerKind::Group } => crate::SourceRow::default(),
        WelcomeSource::Offered { plugin } => plugin_source(p, plugin, &nori_plugins::plugin_display_name(plugin.clone(), p.cards.clone(), p.offers().to_vec()), mark),
    }
}

/// Use the same local tile before and after the catalog replies.
pub fn featured_source(service: WelcomeService, mark: SourceMark) -> crate::SourceRow {
    let (name, glyph) = match service {
        WelcomeService::YouTubeMusic => ("YouTube Music", MarkGlyph::YouTubeMusic),
        WelcomeService::SoundCloud => ("SoundCloud", MarkGlyph::SoundCloud),
    };
    crate::SourceRow { title: name.into(), glyph, mark: mark.number(), ..Default::default() }
}

fn plugin_source(p: &Plugged, id: &str, name: &str, mark: i32) -> crate::SourceRow {
    let (icon, letter) = p.tile(id, name);
    crate::SourceRow { title: name.into(), icon, letter: letter.into(), mark, ..Default::default() }
}

/// The first screen's head: what it asks, and the plus to every plugin and the repos.
pub fn provider_top() -> PluginTop {
    PluginTop { title: tr("Choose a provider").into(), tools: tools(&[(TOOL_PLUS, tr("Get plugins"), PluginAct::Sheet)]), ..Default::default() }
}

/// nori's own and the plugins' providers in ink, then, quieter, those a repo offers that aren't on.
fn provider_choices(p: &Plugged, kinds: &Kinds) -> Vec<Row> {
    let active = kinds.providers().into_iter().map(|i| {
        let name = crate::words::provider_of(kinds, &i.kind).name;
        let act = PluginAct::Choose(i.kind.clone()).name();
        match &i.kind {
            ServerKind::Subsonic => Row { kind: PLUGIN, name: act, title: name, detail: tr("Navidrome and other servers").into(), glyph: MarkGlyph::Subsonic, enabled: true, ..Default::default() },
            ServerKind::Jellyfin => Row { kind: PLUGIN, name: act, title: name, detail: tr("Music on your Jellyfin server").into(), glyph: MarkGlyph::Jellyfin, enabled: true, ..Default::default() },
            ServerKind::Local => Row { kind: PLUGIN, name: act, title: name, detail: tr("Music in folders on this computer").into(), glyph: MarkGlyph::Files, enabled: true, ..Default::default() },
            ServerKind::Plugin { id } => Row { name: act, ..plugin_line(p, id, &name, None, String::new()) },
            // Never a provider: a group is made of saved profiles.
            ServerKind::Group => Row::default(),
        }
    });
    let offered = nori_plugins::provider_offers(p.offers().to_vec(), p.cards.clone(), p.all_off).into_iter().map(|o| {
        // With every plugin off none could run: it leads to the switch.
        let act = if p.all_off { PluginAct::Sheet } else if p.cards.iter().any(|c| c.id == o.id) { PluginAct::TurnOn(o.id.clone()) } else { PluginAct::OfferPage(o.id.clone()) };
        Row { name: act.name(), enabled: false, ..plugin_line(p, &o.id, &o.name, None, String::new()) }
    });
    active.chain(offered).collect()
}

/// A plugin in a list: its tile, name, what it is, a quiet `line`; opening it opens its page.
/// What a row that gets plugin `id` with `act` shows on its button, and what the button sends: nothing
/// while a package is on its way ([`Plugged::getting`]), the one coming saying so.
fn get_button(p: &Plugged, id: &str, button: &str, act: PluginAct) -> (String, String) {
    match &p.getting {
        Some(Getting::Package(getting)) if getting == id => (tr("Installing…").into(), String::new()),
        Some(_) => (button.into(), String::new()),
        None => (button.into(), act.name()),
    }
}

fn plugin_line(p: &Plugged, id: &str, name: &str, about: Option<&str>, line: String) -> Row {
    let (icon, letter) = p.tile(id, name);
    Row { kind: PLUGIN, name: PluginAct::Page(id.into()).name(), title: name.into(), detail: about.unwrap_or_default().into(), line, icon, letter, enabled: true, ..Default::default() }
}

/// A profile's mark, as its icon says: the letter of who signs in (of `label` without a user), its plugin's
/// tile, a built-in source's glyph or a face.
pub fn profile_mark(p: &Plugged, sv: &SavedServer, label: &str) -> Mark {
    let glyph = match sv.icon {
        // The letter until its picture is decoded.
        ProfileIcon::Letter | ProfileIcon::Picture => {
            let picture = p.picture_of(sv).and_then(|a| p.pictures.get(&a)).cloned().unwrap_or_default();
            return Mark { letter: nori_core::settings::profile_letter(sv.clone(), label.into()).into(), picture, ..Default::default() };
        }
        ProfileIcon::Provider => match &sv.kind {
            ServerKind::Plugin { id } => {
                let (icon, letter) = p.tile(id, label);
                return Mark { icon, letter: letter.into(), ..Default::default() };
            }
            ServerKind::Subsonic => MarkGlyph::Subsonic,
            ServerKind::Jellyfin => MarkGlyph::Jellyfin,
            ServerKind::Local => MarkGlyph::Files,
            ServerKind::Group => MarkGlyph::Group,
        },
        ProfileIcon::Sing => MarkGlyph::Sing,
        ProfileIcon::Surprise => MarkGlyph::Surprise,
        ProfileIcon::Talking => MarkGlyph::Talking,
        ProfileIcon::LookUp => MarkGlyph::LookUp,
        ProfileIcon::Satisfied => MarkGlyph::Satisfied,
        ProfileIcon::Think => MarkGlyph::Think,
    };
    Mark { glyph, ..Default::default() }
}

/// The profiles menu's lines: the groups and the profiles in no group, in their saved order, a group's
/// line its members, the one in use marked where it stands.
pub fn profile_items(p: &Plugged, prefs: &StoredPrefs, kinds: &Kinds, libraries_elsewhere: &[String], signed_out: &[String]) -> Vec<crate::ProfileItem> {
    nori_core::settings::library_profiles(kinds.profile_roles(prefs.servers.clone()))
        .iter()
        .map(|sv| {
            let (who, where_) = words::profile_lines(sv, kinds);
            let title = words::profile_label(sv, kinds);
            let mark = profile_mark(p, sv, &title);
            let detail = match sv.is_group() {
                true => match nori_core::settings::group_line(prefs.servers.clone(), sv.clone()) {
                    Some(line) if line.is_empty() => tr("No profiles yet").to_string(),
                    Some(line) => words::members_line(&line, kinds),
                    None => String::new(),
                },
                false if signed_out.contains(&sv.id) => tr("Signed out").to_string(),
                false if libraries_elsewhere.contains(&sv.id) => tr("On another device").to_string(),
                false if who == title => where_,
                false => who,
            };
            crate::ProfileItem { name: sv.id.as_str().into(), title: title.into(), detail: detail.into(), mark, on: sv.id == prefs.active_server_id }
        })
        .collect()
}

/// The places saved profile `id`'s Move to group dialog offers: each group it can go into, then No group,
/// with its own circle, where it is in one.
pub fn move_places(p: &Plugged, prefs: &StoredPrefs, kinds: &Kinds, id: &str) -> Vec<crate::ProfileItem> {
    let Some(sv) = prefs.servers.iter().find(|s| s.id == id) else { return Vec::new() };
    let places = nori_core::providers::profile_places(prefs.servers.clone(), id.to_string());
    places
        .iter()
        .enumerate()
        .filter_map(|(at, to)| {
            let (shown, title) = match to {
                ProfilePlace::Group { group, .. } => {
                    let g = prefs.servers.iter().find(|s| &s.id == group)?;
                    (g, words::profile_label(g, kinds))
                }
                ProfilePlace::Alone { .. } => (sv, tr("No group").to_string()),
            };
            let mark = profile_mark(p, shown, &words::profile_label(shown, kinds));
            Some(crate::ProfileItem { name: format!("{PLACE}{at}").into(), title: title.into(), detail: SharedString::new(), mark, on: false })
        })
        .collect()
}

/// The icons `sv`'s circle can show, each as it would show it, named (`provider` names its provider's mark):
/// those offered, then the picture picked for it where it has one.
pub fn icon_picker(p: &Plugged, sv: &SavedServer, label: &str, provider: &str) -> IconPicker {
    let icons = picker_icons(sv);
    let choices: Vec<IconChoice> = icons.iter().map(|&icon| IconChoice { name: words::profile_icon_name(icon, provider, sv.picture.is_some()).into(), mark: profile_mark(p, &SavedServer { icon, ..sv.clone() }, label) }).collect();
    let chosen = icons.iter().position(|&i| i == sv.icon).map_or(-1, |at| at as i32);
    IconPicker { choices: ModelRc::new(VecModel::from(choices)), chosen, picture: sv.own_picture.is_some() }
}

/// The icons `sv`'s picker offers, in its order: those offered, then its picture where it has one.
pub fn picker_icons(sv: &SavedServer) -> Vec<ProfileIcon> {
    ProfileIcon::ALL.into_iter().chain(sv.own_picture.as_ref().map(|_| ProfileIcon::Picture)).collect()
}

/// Updates waiting, and the installed plugins in their order, grey while every plugin is off.
fn plugin_list(p: &Plugged, all_off: bool) -> Vec<(String, Vec<Row>)> {
    // None installed: the head says so (`plugin_top`).
    if p.cards.is_empty() {
        return Vec::new();
    }
    let mut groups = Vec::new();
    let updates: Vec<Row> = nori_plugins::updates_waiting(p.offers(), &p.cards)
        .into_iter()
        .filter_map(|o| {
            let at = at_of(p.offers(), o);
            let line = words::update_line(o.installed.as_deref()?, &o.versions.first()?.version);
            let (button, control) = get_button(p, &o.id, tr("Update"), PluginAct::Get(at as u32, 0));
            Some(Row { control, button, ..plugin_line(p, &o.id, &o.name, None, line) })
        })
        .collect();
    if !updates.is_empty() {
        groups.push((tr("Updates").to_string(), updates));
    }
    let installed = p.cards.iter().enumerate().map(|(at, c)| {
        let chosen = (p.cards.len() > 1).then_some(at as i32);
        let kinds = words::plugin_is(&c.points, !c.overrides.is_empty());
        let line = match c.stopped {
            Some(s @ nori_plugins::Stopped::Incompatible) => words::plugin_stopped(s).into(),
            Some(s) => return Row { chosen, control: PluginAct::TurnOn(c.id.clone()).name(), button: tr("Restart").into(), enabled: !all_off, ..plugin_line(p, &c.id, &c.name, None, words::plugin_stopped(s).into()) },
            None => [kinds, c.version.clone()].into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" · "),
        };
        Row { chosen, control: PluginAct::Turn(c.id.clone()).name(), on: c.enabled, enabled: !all_off, ..plugin_line(p, &c.id, &c.name, None, line) }
    });
    groups.push((tr("Installed").to_string(), installed.collect()));
    groups
}

/// `o`'s place among `offers`, which an install asks by.
fn at_of(offers: &[Offer], o: &Offer) -> usize {
    offers.iter().position(|x| x.id == o.id && x.repo.url == o.repo.url).unwrap_or(0)
}

/// The categories `offers` show a page each for (none for one alone), and the one shown: `chosen` when it
/// is among them, else the first.
pub fn categories(offers: &[Offer], chosen: Option<Category>) -> (Vec<Category>, Option<Category>) {
    let all = nori_plugins::categories_shown(offers.iter().map(|o| o.category).collect());
    if all.len() < 2 {
        return (Vec::new(), None);
    }
    let shown = chosen.filter(|c| all.contains(c)).unwrap_or(all[0]);
    (all, Some(shown))
}

/// What the repos offer, as searched and narrowed to a repo.
pub fn found(p: &Plugged) -> Vec<Offer> {
    nori_plugins::offers_found(p.offers().to_vec(), p.query.clone(), p.repo_shown.clone())
}

/// What the repos offer, as searched and narrowed.
fn browser(p: &Plugged) -> Vec<(String, Vec<Row>)> {
    let mut rows = Vec::new();
    match &p.shelf {
        Shelf::Unasked | Shelf::Asking(_) => rows.push(note(tr("Looking…"))),
        Shelf::Read(Offers { offers, failed }) => {
            rows.extend(failed.iter().map(|f| note(&words::repo_failed(f))));
            let found = found(p);
            if found.is_empty() {
                rows.push(note(tr("No plugins found")));
            }
            let shown = categories(&found, p.category_shown).1;
            rows.extend(found.iter().filter(|o| shown.is_none_or(|s| o.category == s)).filter_map(|o| {
                let line = format!("{} · {}", o.versions.first()?.version, words::repo_name(&o.repo));
                let get = |button| get_button(p, &o.id, button, PluginAct::Get(at_of(offers, o) as u32, 0));
                let (button, control) = match o.state {
                    OfferState::New => get(tr("Install")),
                    OfferState::Update => get(tr("Update")),
                    OfferState::Installed => (tr("Installed").into(), String::new()),
                };
                Some(Row { button, control, ..plugin_line(p, &o.id, &o.name, o.about.as_deref(), line) })
            }));
            rows.push(Row { kind: BUTTON, name: PluginAct::Look.name(), title: tr("Look again").into(), enabled: true, ..Default::default() });
        }
    }
    vec![(String::new(), rows)]
}

/// The repos and what each offers; those added can be renamed (the row) and removed (its button).
fn repos_page(p: &Plugged) -> Vec<(String, Vec<Row>)> {
    let rows = p.repos.iter().map(|r| {
        let line = match &p.shelf {
            Shelf::Read(o) => match o.failed.iter().find(|f| f.repo.url == r.url) {
                Some(f) => words::repo_problem(f.problem).into(),
                None => words::plugin_count(o.offers.iter().filter(|x| x.repo.url == r.url).count()),
            },
            _ => tr("Looking…").into(),
        };
        match r.official {
            true => info(&words::repo_name(r), line),
            false => Row {
                kind: ACTION,
                name: PluginAct::RemoveRepo(r.url.clone()).name(),
                control: PluginAct::RenameRepo(r.url.clone()).name(),
                title: words::repo_name(r),
                detail: format!("{} · {line}", r.url),
                button: tr("Remove").into(),
                enabled: true,
                ..Default::default()
            },
        }
    });
    vec![(String::new(), rows.collect())]
}

/// A plugin's page under its head ([`plugin_top`]): its switches and rows, its README, what it may do, its
/// versions and source.
fn plugin_page(p: &Plugged, id: &str) -> Vec<(String, Vec<Row>)> {
    let card = p.cards.iter().find(|c| c.id == id);
    let found = nori_plugins::offer_of(p.offers(), id, card);
    let mut groups = Vec::new();
    if let Some(c) = card {
        let mut head = vec![match c.stopped {
            Some(s) if s != nori_plugins::Stopped::Incompatible => Row { kind: ACTION, name: PluginAct::TurnOn(c.id.clone()).name(), title: words::plugin_stopped(s).into(), button: tr("Restart").into(), enabled: true, ..Default::default() },
            reason => Row { kind: TOGGLE, name: PluginAct::Turn(c.id.clone()).name(), title: tr("On").into(), detail: reason.map(words::plugin_stopped).unwrap_or_default().into(), on: c.enabled, enabled: true, ..Default::default() },
        }];
        if c.repo.is_some() {
            head.push(Row { kind: TOGGLE, name: PluginAct::Hold(c.id.clone()).name(), title: tr("Keep this version").into(), on: c.held, enabled: true, ..Default::default() });
        }
        // A device's settings are on the device's own page.
        let controls_devices = c.points.iter().any(|p| p == "device-control");
        groups.extend(card_groups(String::new(), c, None, head, &p.off, |r| !controls_devices || !nori_plugins::row_on_device_page(r.kind), Opens::Settings));
        if let Some(assets) = p.assets.get(&c.id) {
            let mut rows: Vec<Row> = assets.iter().map(|a| info(&a.name, words::asset_state(a))).collect();
            if assets.iter().any(|a| a.state == AssetState::WaitingForWifi) {
                rows.push(Row { kind: BUTTON, name: PluginAct::AllowMobile(c.id.clone()).name(), title: tr("Download on mobile data").into(), enabled: true, ..Default::default() });
            }
            groups.push((tr("Files").to_string(), rows));
        }
    }
    groups.push((tr("About").to_string(), p.readme.iter().map(readme_row).collect()));
    if let Some(c) = card {
        let mut may: Vec<Row> = words::plugin_may(c).iter().map(|l| info(l, String::new())).collect();
        if !c.pipes_asked.is_empty() {
            may.push(Row { kind: BUTTON, name: PluginAct::AllowPipes(c.id.clone()).name(), title: tr("Allow Discord").into(), enabled: true, ..Default::default() });
        }
        if c.any_host == Some(false) && c.package_id.is_some() {
            may.push(Row { kind: BUTTON, name: PluginAct::AllowAnyHost(c.id.clone()).name(), title: tr("Allow any website").into(), enabled: true, ..Default::default() });
        }
        if !may.is_empty() {
            groups.push((tr("What it may do").to_string(), may));
        }
    }
    if let Some((at, o)) = found {
        groups.push((tr("Versions").to_string(), versions(card, at, o, p.getting.is_none())));
    }
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

fn readme_row(b: &ReadmeBlock) -> Row {
    let (kind, text) = match b {
        ReadmeBlock::Heading { text, .. } => (README_HEADING, text),
        ReadmeBlock::Text { text } => (README_TEXT, text),
        ReadmeBlock::Item { text } => (README_ITEM, text),
        ReadmeBlock::Code { text } => (README_CODE, text),
    };
    Row { kind, title: text.clone(), ..Default::default() }
}

/// Offer `o`, at place `at` among those read: its versions to install one of (when `free`: nothing
/// is on its way), and where its code is.
fn versions(card: Option<&PluginCard>, at: usize, o: &Offer, free: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = o
        .versions
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let here = card.is_some_and(|c| c.version == v.version);
            Row {
                kind: ACTION,
                name: PluginAct::Get(at as u32, i as u32).name(),
                title: v.version.clone(),
                detail: v.released.clone().unwrap_or_default(),
                button: (if here { tr("Installed") } else { tr("Install") }).into(),
                enabled: !here && free,
                ..Default::default()
            }
        })
        .collect();
    rows.extend(o.source.iter().map(|url| Row { kind: LINK, name: PluginAct::Open(url.clone()).name(), title: tr("Source").into(), detail: words::host(url).into(), enabled: true, ..Default::default() }));
    rows
}

fn strings(words: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(words.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// The tools at the top right of a plugin page, by their glyph (`PluginTool::glyph`).
const TOOL_PLUS: i32 = 0;
const TOOL_FOLDER: i32 = 1;
const TOOL_SERVER: i32 = 2;

fn tools(list: &[(i32, &str, PluginAct)]) -> ModelRc<PluginTool> {
    ModelRc::new(VecModel::from(list.iter().map(|(glyph, label, act)| PluginTool { glyph: *glyph, label: (*label).into(), name: act.name().into() }).collect::<Vec<_>>()))
}

/// The chips of the browser's categories, and the one lit.
fn category_chips(p: &Plugged) -> (ModelRc<SharedString>, i32) {
    let (all, shown) = categories(&found(p), p.category_shown);
    let lit = all.iter().position(|c| Some(*c) == shown).unwrap_or(0) as i32;
    (strings(all.into_iter().map(|c| words::category(c).to_string()).collect()), lit)
}

/// The head of what shows: its title and tools, and on a plugin's page what it is and the way to get it.
pub fn plugin_top(p: &Plugged, all_off: bool) -> PluginTop {
    let back = !p.stack.is_empty();
    match p.stack.last() {
        // Under its tab, which names it: no title. With none installed, what to do instead of the list.
        None if p.cards.is_empty() => PluginTop { back, about: tr("No plugins installed.").into(), action: tr("Get plugins").into(), action_name: PluginAct::Browser.name().into(), ..Default::default() },
        None => PluginTop { back, tools: tools(&[(TOOL_PLUS, tr("Get plugins"), PluginAct::Browser)]), every: true, all_on: !all_off, ..Default::default() },
        Some(PluginPage::Repos) => PluginTop { title: tr("Repos").into(), back, tools: tools(&[(TOOL_PLUS, tr("Add repo"), PluginAct::AddRepo)]), ..Default::default() },
        Some(PluginPage::Browser) => {
            let shown = p.repos.iter().position(|r| p.repo_shown.as_ref() == Some(&r.url)).map_or(0, |i| i as i32 + 1);
            let chips = if p.repos.len() > 1 { std::iter::once(tr("All").to_string()).chain(p.repos.iter().map(words::repo_name)).collect() } else { Vec::new() };
            let (categories, category) = category_chips(p);
            PluginTop {
                title: tr("Get plugins").into(),
                back,
                tools: tools(&[(TOOL_FOLDER, tr("Install from file"), PluginAct::Install), (TOOL_SERVER, tr("Repos"), PluginAct::Repos)]),
                menu: strings(vec![tr("Install from folder").into()]),
                menu_names: strings(vec![PluginAct::InstallFolder.name()]),
                search: tr("Search plugins").into(),
                query: p.query.as_str().into(),
                chips: strings(chips),
                chip: shown,
                categories,
                category,
                ..Default::default()
            }
        }
        Some(PluginPage::Sub { plugin, page }) => {
            let row = p.cards.iter().find(|c| c.id == *plugin).and_then(|c| c.rows.iter().find(|r| r.id == *page));
            let (title, about) = row.map(|r| (r.label.clone(), r.hint.clone().unwrap_or_default())).unwrap_or_default();
            PluginTop { title: title.into(), back, about: about.into(), ..Default::default() }
        }
        Some(PluginPage::Plugin(id)) => {
            let card = p.cards.iter().find(|c| c.id == *id);
            let found = nori_plugins::offer_of(p.offers(), id, card);
            let offer = found.map(|(_, o)| o);
            let newest = offer.and_then(|o| o.versions.first());
            let name = card.map(|c| c.name.as_str()).or(offer.map(|o| o.name.as_str())).unwrap_or(id);
            let (icon, letter) = p.tile(id, name);
            let from = match (card, offer) {
                (Some(c), _) if c.repo.is_none() => Some(tr("From a file").to_string()),
                (_, Some(o)) => Some(words::repo_name(&o.repo)),
                _ => None,
            };
            let kinds = card.map(|c| words::plugin_is(&c.points, !c.overrides.is_empty())).filter(|k| !k.is_empty());
            let line = card.map(|c| c.version.clone()).or(newest.map(|v| v.version.clone())).into_iter().chain(from).chain(kinds).collect::<Vec<_>>().join(" · ");
            let about = card.and_then(|c| c.about.as_ref()).or(offer.and_then(|o| o.about.as_ref())).cloned().unwrap_or_default();
            let get = found.zip(newest).and_then(|((offer_at, o), v)| match (card, o.state) {
                (None, _) => Some(get_button(p, id, tr("Install"), PluginAct::Get(offer_at as u32, 0))),
                (_, OfferState::Update) => Some(get_button(p, id, &words::update_to(&v.version), PluginAct::Get(offer_at as u32, 0))),
                _ => None,
            });
            let mut menu: Vec<(String, PluginAct)> = Vec::new();
            if card.is_some() {
                menu.push((tr("Remove").into(), PluginAct::Remove(id.clone())));
            }
            let (labels, names): (Vec<String>, Vec<String>) = menu.into_iter().map(|(l, a)| (l, a.name())).unzip();
            PluginTop {
                title: name.into(),
                back,
                tile: true,
                icon,
                letter: letter.into(),
                line: line.into(),
                about: about.into(),
                action: get.as_ref().map(|g| g.0.as_str()).unwrap_or_default().into(),
                action_name: get.map(|g| g.1).unwrap_or_default().into(),
                menu: strings(labels),
                menu_names: strings(names),
                ..Default::default()
            }
        }
    }
}

/// Where a plugin's page row opens its page.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Opens {
    /// Over Settings › Plugins.
    Settings,
    /// In the dialog over the window.
    Dialog,
}

/// One row of plugin `plugin`'s page, drawn as the settings' own rows are; its hint is the quiet line
/// under it. Off, it shows but takes no input. A page row opens its page where `opens` says.
fn plugin_row(plugin: &str, r: &PluginRow, off: bool, opens: Opens) -> Row {
    let name = PluginAct::Row(plugin.into(), r.id.clone()).name();
    let hint = r.hint.clone().unwrap_or_default();
    let base = Row { name, title: r.label.clone(), detail: hint.clone(), enabled: !off, ..Default::default() };
    // A value said on the quiet line, the hint after it.
    let said = |value: String| [value, hint.clone()].into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" · ");
    match r.kind {
        RowKind::Switch => Row { kind: TOGGLE, on: r.value == Some(Value::Switch(true)), ..base },
        RowKind::Choice | RowKind::Segments => {
            let chosen = match r.value {
                Some(Value::Choice(i)) => i as i32,
                _ => 0,
            };
            let kind = if r.kind == RowKind::Segments { SEGMENTS } else { CHOICE };
            Row { kind, options: r.options.iter().map(|o| (o.clone(), o.clone())).collect(), chosen: Some(chosen), ..base }
        }
        RowKind::Level => {
            let (min, max) = (r.min.unwrap_or(0.0), r.max.unwrap_or(1.0));
            let value = match r.value {
                Some(Value::Level(v)) => v,
                _ => min,
            };
            Row { kind: SLIDER, button: words::plugin_level(value, r.decimals, r.unit.as_deref()), value: value as f32, min: min as f32, max: max as f32, ..base }
        }
        RowKind::Text | RowKind::Secret => {
            let typed = match &r.value {
                Some(Value::Text(t)) if !t.is_empty() => Some(t.clone()),
                _ => None,
            };
            let detail = match typed {
                Some(_) if r.kind == RowKind::Secret => tr("Set").into(),
                Some(t) => t,
                None => tr("Not set").into(),
            };
            Row { kind: ACTION, detail: said(detail), button: tr("Change").into(), ..base }
        }
        RowKind::Action => Row { kind: BUTTON, ..base },
        RowKind::Flags => Row {
            kind: FLAGS,
            options: r.options.iter().enumerate().map(|(at, o)| (o.clone(), PluginAct::Flags(plugin.into(), r.id.clone(), r.flag_switched(at)).name())).collect(),
            lit: (0..r.options.len()).map(|at| r.flag_on(at)).collect(),
            ..base
        },
        RowKind::Page => {
            let open = match opens {
                Opens::Settings => PluginAct::SubPage(plugin.into(), r.id.clone()),
                Opens::Dialog => PluginAct::DialogPage(plugin.into(), r.id.clone()),
            };
            Row { kind: PAGE, name: open.name(), ..base }
        }
        RowKind::Status => Row { kind: INFO, detail: said(r.value.as_ref().map(|v| words::plugin_value(v, &r.options)).unwrap_or_default()), ..base },
        RowKind::Meter => {
            let shown = match r.value {
                Some(Value::Level(v)) => words::plugin_level(v, r.decimals, r.unit.as_deref()),
                _ => String::new(),
            };
            Row { kind: INFO, detail: said(shown), ..base }
        }
        RowKind::Link => match &r.url {
            Some(url) => Row { kind: LINK, name: PluginAct::Open(url.clone()).name(), ..base },
            None => Row { kind: INFO, ..base },
        },
        RowKind::Note | RowKind::Section => note(&r.label),
    }
}

/// Card `c`'s `shown` rows on `page` (none for its own) as groups: under `title` (after `head`), each
/// section under its own; those in `off` take no input, and page rows open where `opens` says.
fn card_groups(title: String, c: &PluginCard, page: Option<&str>, head: Vec<Row>, off: &HashSet<(String, String)>, shown: impl Fn(&PluginRow) -> bool, opens: Opens) -> Vec<(String, Vec<Row>)> {
    let mut groups = Vec::new();
    let (mut title, mut rows) = (title, head);
    for r in nori_plugins::page_rows(&c.rows, page).filter(|r| shown(r)) {
        match r.kind {
            RowKind::Section => groups.push((std::mem::replace(&mut title, r.label.clone()), std::mem::take(&mut rows))),
            _ => rows.push(plugin_row(&c.id, r, off.contains(&(c.id.clone(), r.id.clone())), opens)),
        }
    }
    groups.push((title, rows));
    groups
}

/// The dialog over the window as it draws.
pub struct DialogShown {
    pub title: String,
    /// It has a page to go back to.
    pub back: bool,
    pub rows: ModelRc<SettingRow>,
}

/// The dialog as it draws: a controlled device's batteries, noise modes and its plugin's rows for it under
/// the device's name, or the plugin page last opened in it under that page's name.
pub fn dialog_shown(p: &Plugged, prefs: &StoredPrefs, f: &Facts, today: Today) -> Option<DialogShown> {
    let d = p.dialog.as_ref()?;
    let card = p.dialog_card()?;
    let Some(page) = d.pages.last() else {
        let DialogRoot::Device(id) = &d.root else { return None };
        let device = p.controlled.iter().find(|c| c.id == *id)?;
        return Some(DialogShown { title: device.name.clone(), back: false, rows: dialog_lines(device_page(device, &p.off), prefs, f, today) });
    };
    let row = card.rows.iter().find(|r| r.id == *page)?;
    let hint = row.hint.iter().map(|h| note(h)).collect();
    let mut groups = card_groups(String::new(), card, Some(page), hint, &p.off, |_| true, Opens::Dialog);
    groups.retain(|(_, rows)| !rows.is_empty());
    let back = d.pages.len() > 1 || matches!(d.root, DialogRoot::Device(_));
    Some(DialogShown { title: row.label.clone(), back, rows: dialog_lines(groups, prefs, f, today) })
}

/// The devices panel's plugin rows: those of the plugins `cards` show there, but a controlled device's,
/// whose settings are in its dialog.
pub fn device_rows(cards: &[PluginCard], controlled: &[ControlledDevice], off: &HashSet<(String, String)>, prefs: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    model(panel_groups(cards, controlled, off), prefs, f, today)
}

/// `groups` as the dialog's rows.
fn dialog_lines(groups: Vec<(String, Vec<Row>)>, prefs: &StoredPrefs, f: &Facts, today: Today) -> ModelRc<SettingRow> {
    let mut rows = lines(groups, prefs, f, today);
    // The dialog's title stands over the first plate.
    if rows.first().is_some_and(|r| r.kind == HEADING && r.title.is_empty()) {
        rows.remove(0);
    }
    ModelRc::new(VecModel::from(rows))
}

fn device_controls(d: &ControlledDevice) -> Vec<Row> {
    let mut rows = Vec::new();
    let battery = words::battery(&d.battery);
    if !battery.is_empty() {
        rows.push(info(tr("Battery"), battery));
    }
    if !d.noise_modes.is_empty() {
        let options = d.noise_modes.iter().map(|m| (words::noise(*m).to_string(), String::new())).collect();
        let chosen = d.noise.and_then(|n| d.noise_modes.iter().position(|m| *m == n)).map_or(-1, |i| i as i32);
        rows.push(Row { kind: SEGMENTS, name: PluginAct::Noise(d.id.clone()).name(), options, chosen: Some(chosen), enabled: true, ..Default::default() });
    }
    rows
}

fn panel_groups(cards: &[PluginCard], controlled: &[ControlledDevice], off: &HashSet<(String, String)>) -> Vec<(String, Vec<Row>)> {
    let apart = cards.iter().filter(|c| !controlled.iter().any(|d| d.card.id == c.id));
    let mut groups: Vec<_> = apart.flat_map(|c| {
        let head = c.stopped.into_iter().map(|s| info(&c.name, words::plugin_stopped(s).into())).collect();
        card_groups(c.name.clone(), c, None, head, off, |_| true, Opens::Dialog)
    }).collect();
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

fn device_page(d: &ControlledDevice, off: &HashSet<(String, String)>) -> Vec<(String, Vec<Row>)> {
    let mut groups = vec![(String::new(), device_controls(d))];
    groups.extend(card_groups(String::new(), &d.card, None, Vec::new(), off, |r| nori_plugins::row_on_device_page(r.kind), Opens::Dialog));
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

/// Keep a disconnected pin visible. Showing System default instead would imply a route change.
pub fn audio_outputs(f: &Facts) -> Vec<(String, String)> {
    let mut rows = vec![(tr("System default").to_string(), String::new())];
    rows.extend(f.devices.iter().map(|d| (d.clone(), d.clone())));
    if !f.device.is_empty() && !f.devices.contains(&f.device) {
        rows.push((format!("{} · {}", f.device, tr("Offline")), f.device.clone()));
    }
    rows
}

/// The value of option `index` of `target`.
pub fn option_value(target: Target, index: usize, f: &Facts) -> Option<String> {
    match target {
        Target::Device => {
            if index == 0 {
                Some(String::new())
            } else {
                f.devices.get(index - 1).cloned()
            }
        }
        Target::Setting(name) => options(name).into_iter().nth(index),
    }
}

/// The in-place level a slider row edits.
pub fn level_of(name: &str) -> Option<EqLevel> {
    Some(match name {
        "volumeBoostDb" => EqLevel::VolumeBoost,
        "eqPreamp" => EqLevel::Preamp,
        "balance" => EqLevel::Balance,
        "limiter" => EqLevel::Limiter,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn settings_search_keeps_the_controls_that_enable_a_match() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let today = Today { month: 10, day: 19, southern: false };
        let search = |q| matching_groups(&StoredPrefs::default(), &facts, &Kinds::builtin(), &Plugged::default(), q, today);
        let found = search("crossfade");
        assert!(found.iter().any(|r| r.name == "crossfadeSec"));
        assert!(found.iter().any(|r| r.name == "autoMix"));
        for query in ["EQ", "equalizer", "parametric", "presets"] {
            assert!(search(query).iter().any(|r| Act::of(&r.name) == Some(Act::Equalizer(crate::EqPanel::Bands))));
        }
        for query in ["pre-amp", "balance", "mono", "limiter"] {
            assert!(search(query).iter().any(|r| Act::of(&r.name) == Some(Act::Equalizer(crate::EqPanel::Output))));
        }
        let autoeq = search("AutoEQ");
        assert!(autoeq.iter().any(|r| r.name == "eq-headphones"));
        assert!(autoeq.iter().any(|r| r.name == "autoEqEnabled"));
        assert_eq!(autoeq.iter().filter(|r| r.kind == HEADING && r.title.contains("EQUALIZER")).count(), 1);
        let autoplay = search("autoplay");
        assert!(autoplay.iter().any(|r| r.name == "autoFillBasis" && r.nested));
        assert!(autoplay.iter().any(|r| r.name == "autoFill" && !r.nested));
        let bluetooth = search(" Bluetooth ");
        assert!(bluetooth.iter().any(|r| r.name == "playOnBluetooth"));
        assert!(!bluetooth.iter().any(|r| r.name == "castOriginal"));
        for (query, name) in [("Chromecast", "castDevices"), ("instant mixes", "similarListenBrainz")] {
            assert!(search(query).iter().any(|r| r.name == name), "{query}: found by words its row leaves out");
        }
        assert!(search("Midnight").iter().any(|r| r.name == APPEARANCE));
        assert_eq!(search("zzzz-nothing-here").row_count(), 0);
    }

    /// A key that is optional has its button; one needed is asked for when switching on; one kept changes.
    #[test]
    fn lyrics_keys_are_asked_as_on_android() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let tab = tabs(&facts.rules.settings).iter().position(|t| *t == Tab::Page(SettingsPage::Lyrics)).unwrap() as i32;
        let today = Today { month: 10, day: 19, southern: false };
        let source = |p: &StoredPrefs, id: &str| {
            let rows = rows(p, &facts, &Kinds::builtin(), &Plugged::default(), tab, today);
            let r = slint::Model::iter(&rows).find(|r| r.kind == RANKED && r.name == id).unwrap();
            (r.button.to_string(), r.keyed)
        };
        let p = StoredPrefs::default();
        assert_eq!(source(&p, "BETTER_LYRICS"), ("Add key".into(), false));
        assert_eq!(source(&p, "PAXSENIX_SPOTIFY"), ("".into(), true), "asked for when switched on");
        assert_eq!(source(&p, "LRCLIB"), ("".into(), false));
        let keyed = StoredPrefs { paxsenix_key: "k".into(), ..p };
        assert_eq!(source(&keyed, "PAXSENIX_SPOTIFY"), ("Change key".into(), false));
    }

    /// Look opens Home's rows' page, where those shown are dragged in their order and those not shown
    /// switched on under them.
    #[test]
    fn home_rows_are_a_page_look_opens() {
        use nori_core::settings::HomeRow;
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let tab = tabs(&facts.rules.settings).iter().position(|t| *t == Tab::Page(SettingsPage::Look)).unwrap() as i32;
        let p = StoredPrefs { home_rows: vec![HomeRow::TopSongs, HomeRow::Recent], ..StoredPrefs::default() };
        let today = Today { month: 10, day: 19, southern: false };
        let look = rows(&p, &facts, &Kinds::builtin(), &Plugged::default(), tab, today);
        assert!(slint::Model::iter(&look).any(|r| r.kind == LINK && Act::of(&r.name) == Some(Act::HomeRows)));
        assert!(!slint::Model::iter(&look).any(|r| r.kind == HOME_ROW), "none on Look itself");
        let rows = home_rows(&p, &facts, &Kinds::builtin(), &Plugged::default(), today);
        let shown: Vec<_> = slint::Model::iter(&rows).filter(|r| r.kind == HOME_ROW).map(|r| (r.name.to_string(), r.chosen, r.on)).collect();
        assert_eq!(shown, [("TOP_SONGS".to_string(), 0, true), ("RECENT".to_string(), 1, true)]);
        assert!(slint::Model::iter(&rows).any(|r| r.kind == TOGGLE && r.name == "homeRow:RANDOM" && !r.on), "a row not shown");
    }

    #[test]
    fn storage_lists_each_profiles_downloads() {
        use nori_core::settings::SavedServer;
        let facts = |profiles: Vec<(String, u64)>| Facts {
            rules: nori_core::browse::profile_rules(false),
            download_bytes: 3 << 20,
            all_download_songs: 5,
            download_profiles: profiles,
            ..Default::default()
        };
        let p = StoredPrefs { servers: vec![SavedServer { id: "a".into(), name: "Home".into(), ..Default::default() }], active_server_id: "a".into(), ..Default::default() };
        let today = Today { month: 10, day: 19, southern: false };
        let usage = |f: &Facts| (0..8).flat_map(|tab| groups(&p, f, &Kinds::builtin(), &Plugged::default(), tab_page(f, tab), today)).flat_map(|(_, rows)| rows).find(|r| r.kind == USAGE).unwrap();
        let both = usage(&facts(vec![("a".into(), 2 << 20), ("gone".into(), 1 << 20)]));
        assert_eq!(both.options[1].0, "5 downloads · 3.0 MB");
        assert_eq!(both.breakdown, ["Home · 2.0 MB", "A removed profile · 1.0 MB"]);
        assert!(usage(&facts(vec![("a".into(), 3 << 20)])).breakdown.is_empty(), "one profile needs no split");
    }

    /// Download the whole library is off until the offline index holds songs, and says what to do (#456).
    #[test]
    fn downloading_the_library_says_what_it_waits_for() {
        use settings_pages::LibraryDownload;
        assert_eq!(library_download(LibraryDownload::NeedsIndex), (false, "Update Offline search first, under Library."));
        assert_eq!(library_download(LibraryDownload::Indexed), (true, "Every song, at the download quality."));
    }

    /// Offline search says how far a sync is, a scan of the library's files or a server's songs listed, in its
    /// counts' place, while it runs.
    #[test]
    fn offline_search_follows_a_scan() {
        let p = StoredPrefs::default();
        let today = Today { month: 10, day: 19, southern: false };
        let row = |syncing, sync| {
            let f = Facts { rules: nori_core::browse::profile_rules(false), indexed: (3, 2, 1), syncing, library_progress: sync, ..Default::default() };
            let r = (0..8).flat_map(|tab| groups(&p, &f, &Kinds::builtin(), &Plugged::default(), tab_page(&f, tab), today)).flat_map(|(_, rows)| rows).find(|r| r.name == chore_name(Chore::SyncLibrary)).expect("offline search");
            (r.detail.to_string(), r.button.to_string())
        };
        let counts = "3 songs · 2 albums · 1 artist on this device".to_string();
        use nori_core::providers::local::{SyncProgress, SyncUnit};
        let reading = Some(SyncProgress { read: 21_250, of: Some(92_925), unit: SyncUnit::Files });
        assert_eq!(row(false, None), (counts.clone(), "Update".into()));
        assert_eq!(row(true, None), (counts, "Updating…".into()), "still listing the files");
        assert_eq!(row(true, reading), ("Reading files: 21250 of 92925 (23%)".into(), "Updating…".into()));
        let listing = Some(SyncProgress { read: 12_500, of: Some(87_431), unit: SyncUnit::Songs });
        assert_eq!(row(true, listing).0, "Updating the offline index: 12500 of 87431 songs (14%)", "a server's songs");
        let uncounted = Some(SyncProgress { read: 12_500, of: None, unit: SyncUnit::Songs });
        assert_eq!(row(true, uncounted).0, "Updating the offline index: 12500 songs", "a server that can't say how many");
    }

    /// A profile's Edit page under its form: its own server first where it takes plays, each account with its
    /// switch and Remove, then adding one; the hint only where nothing takes them.
    #[test]
    fn a_profiles_edit_rows_say_where_its_plays_go() {
        use nori_core::settings::{SavedScrobbler, ScrobblerKind};
        let kinds = Kinds::builtin();
        let account = SavedScrobbler { id: "a".into(), kind: ScrobblerKind::ListenBrainz, on: true, user: "me".into(), ..Default::default() };
        let sv = SavedServer { id: "p".into(), scrobblers: vec![account], scrobble_off: true, ..Default::default() };
        let shown = |sv: &SavedServer, itself: bool| -> Vec<(i32, String, bool, Vec<String>, String)> {
            profile_rows(&kinds, sv, ProfileAccount { scrobbles: itself, signed_out: false }, &StoredPrefs::default(), &Facts::default(), OCTOBER)
                .iter()
                .map(|r| (r.kind, r.name.to_string(), r.on, r.values.iter().map(|v| v.to_string()).collect(), r.detail.to_string()))
                .collect()
        };
        let rows = shown(&sv, true);
        let names: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(names, ["", "scrobble-server", "scrobbler:a", "scrobbler-add", "", "profile-sync"], "a singular profile shows no Sources group on Edit");
        assert!(!rows[1].2, "the server's switch is off where its plays are off");
        assert_eq!(rows[2].3, ["scrobbler-remove:a"]);
        assert_eq!(rows[3].4, "", "accounts take the plays");
        assert!(rows[5].2, "Sync this profile is on by default");
        assert!(!shown(&SavedServer { sync_off: true, ..sv.clone() }, true)[5].2, "and off where the profile stays here");
        let alone = shown(&SavedServer { scrobblers: Vec::new(), ..sv }, false);
        assert_eq!(alone.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["", "scrobbler-add", "", "profile-sync"]);
        assert_eq!(alone[1].4, crate::words::scrobbling_hint(), "nothing takes the plays yet");
        for part in [ProfilePart::Account, ProfilePart::ServerScrobbles, ProfilePart::Scrobbler("a".into()), ProfilePart::RemoveScrobbler("a".into()), ProfilePart::AddScrobbler, ProfilePart::Sync, ProfilePart::PlaybackOnly("a".into()), ProfilePart::InLibrary("a".into()), ProfilePart::Leaves("a".into()), ProfilePart::AddMember] {
            assert_eq!(ProfilePart::of(&part.name()), Some(part.clone()));
        }
    }

    /// Members have a single home in their group's sheet. The list still ranks and removes whole profiles.
    #[test]
    fn a_group_has_one_place_in_profiles() {
        let kinds = Kinds::builtin();
        let plugged = Plugged::default();
        let saved = |id: &str| SavedServer { id: id.into(), name: id.into(), ..Default::default() };
        let local = SavedServer { id: "l".into(), kind: ServerKind::Local, ..Default::default() };
        let home = SavedServer { kind: ServerKind::Group, members: vec!["a".into(), "l".into()], ..saved("home") };
        let prefs = StoredPrefs { servers: vec![home, saved("a"), local, saved("c")], ..Default::default() };
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let listed = groups(&prefs, &facts, &kinds, &plugged, SettingsPage::Servers, OCTOBER)
            .into_iter().flat_map(|(_, rs)| rs).filter(|r| r.kind == SERVER).collect::<Vec<_>>();
        assert_eq!(listed.iter().map(|r| (r.name.as_str(), r.rank)).collect::<Vec<_>>(), [("home", 0), ("c", 1)]);
        assert_eq!(listed[0].members.len(), 2);
        assert_eq!(listed[0].detail, "a, Local files");
        assert_eq!(Act::of(&listed[0].control), Some(Act::Members("home".into())));
        assert_eq!(listed[0].options[1].1, "remove:home");
        assert!(listed[1].control.is_empty() && listed[1].members.is_empty());
        let facts = Facts { sync: SyncFacts { libraries_elsewhere: vec!["l".into()], ..Default::default() }, ..facts };
        let rows = member_rows(&plugged, &kinds, &prefs.servers[0], &prefs, &facts);
        assert_eq!(rows.iter().find(|r| r.name == "l").unwrap().detail, "On another device");
        let places = |id: &str| move_places(&plugged, &prefs, &kinds, id).into_iter().map(|o| (o.name.to_string(), o.title.to_string())).collect::<Vec<_>>();
        assert_eq!(places("c"), [("place:0".to_string(), "home".to_string())]);
        assert_eq!(places("a"), [("place:0".to_string(), "No group".to_string())]);
        assert_eq!(places("home"), []);
        assert_eq!(Act::of("place:1"), Some(Act::Place(1)));
        assert_eq!(Act::of(NEW_GROUP), Some(Act::NewGroup));
    }

    /// A group's sheet lists its members by what they do. The last library and a playback plugin keep
    /// their role, and only profiles in no group can be added.
    #[test]
    fn a_groups_sheet_parts_its_library_from_playback() {
        let kinds = Kinds::builtin();
        let plugged = Plugged::default();
        let saved = |id: &str| SavedServer { id: id.into(), name: id.into(), ..Default::default() };
        let studio = SavedServer { kind: ServerKind::Plugin { id: "studio".into() }, playback_provider: true, ..saved("studio") };
        let group = SavedServer { kind: ServerKind::Group, members: vec!["a".into(), "studio".into(), "b".into()], ..saved("home") };
        let shown = |group: &SavedServer, others: Vec<SavedServer>| {
            let prefs = StoredPrefs { servers: std::iter::once(group.clone()).chain(others).collect(), ..Default::default() };
            group_rows(&plugged, &kinds, group, &prefs, &Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() })
                .into_iter()
                .map(|(title, rows)| (title, rows.into_iter().filter(|r| r.kind != NOTE).map(|r| (r.title, r.options.into_iter().map(|(_, v)| v).collect::<Vec<_>>())).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        let member = |id: &str, role: Option<&str>| (id.to_string(), role.map(|r| format!("{r}:{id}")).into_iter().chain([format!("edit:{id}"), format!("leaves-group:{id}"), format!("remove:{id}")]).collect::<Vec<_>>());
        let line = |title: &str| (title.to_string(), Vec::new());
        let others = vec![saved("a"), studio.clone(), saved("b"), saved("c")];
        assert_eq!(shown(&group, others.clone()), [
            ("Library".to_string(), vec![member("a", Some("playback-only")), member("b", Some("playback-only"))]),
            ("Playback only".to_string(), vec![member("studio", None)]),
            (String::new(), vec![line("Add profiles")]),
        ]);
        let one = SavedServer { playback_only: vec!["b".into()], ..group.clone() };
        let rows = shown(&one, others);
        assert_eq!(rows[0].1, [member("a", None)], "the last library stays one");
        assert_eq!(rows[1].1, [member("studio", None), member("b", Some("in-library"))]);
        let empty = SavedServer { members: Vec::new(), ..group };
        assert_eq!(shown(&empty, vec![studio])[0], ("Library".to_string(), vec![line("Add a library")]));
    }

    /// A playback-only profile nothing uses says so, and offers what it can play for, the one in use first.
    #[test]
    fn an_unused_playback_profile_offers_what_to_use_it_with() {
        let kinds = Kinds::builtin();
        let plugged = Plugged::default();
        let saved = |id: &str| SavedServer { id: id.into(), name: id.into(), ..Default::default() };
        let studio = SavedServer { kind: ServerKind::Plugin { id: "studio".into() }, playback_provider: true, ..saved("studio") };
        let names = |p: &StoredPrefs| profile_rows(&kinds, &studio, ProfileAccount::default(), p, &Facts::default(), OCTOBER).iter().map(|r| r.name.to_string()).collect::<Vec<_>>();
        let mut prefs = StoredPrefs { servers: vec![studio.clone()], ..Default::default() };
        assert!(names(&prefs).iter().any(|n| n == ADD_SERVER), "no library yet");
        prefs.servers.extend([saved("a"), saved("b")]);
        prefs.active_server_id = "b".into();
        assert!(names(&prefs).iter().any(|n| n == "use-with:studio"));
        let offered = use_with_places(&plugged, &prefs, &kinds, "studio");
        assert_eq!(offered.iter().map(|o| (o.title.as_str(), o.on)).collect::<Vec<_>>(), [("b", true), ("a", false)]);
        assert_eq!(Act::of(&offered[0].name), Some(Act::PairPlayback("studio".into(), "b".into())));
        prefs.servers.push(SavedServer { kind: ServerKind::Group, members: vec!["a".into(), "studio".into()], ..saved("home") });
        assert!(!unused_playback(&kinds, &prefs, &studio));
        assert!(!names(&prefs).iter().any(|n| n.starts_with(USE_WITH)));
        assert_eq!(member_places(&plugged, &prefs, &kinds, "home").iter().map(|o| Act::of(&o.name)).collect::<Vec<_>>(), [Some(Act::JoinGroup("b".into(), "home".into()))]);
    }

    #[test]
    fn a_missing_named_output_does_not_select_the_default() {
        let mut f = Facts { devices: vec!["Speakers".into()], device: "Virtual Cable".into(), ..Default::default() };
        let rows = audio_outputs(&f);
        assert_eq!(rows[2].1, f.device);
        assert_eq!(option_value(Target::Device, 0, &f).as_deref(), Some(""));
        assert_eq!(option_value(Target::Device, 1, &f).as_deref(), Some("Speakers"));
        assert!(option_value(Target::Device, 2, &f).is_none());
        f.devices.push(f.device.clone());
        assert_eq!(audio_outputs(&f).len(), 3);
        assert_eq!(option_value(Target::Device, 2, &f), Some(f.device));
    }

    #[test]
    fn autoeq_explains_what_happens_on_connection() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let switch = |p: &StoredPrefs| {
            let mut rows = groups(p, &facts, &Kinds::builtin(), &Plugged::default(), SettingsPage::Sound, OCTOBER)
                .into_iter().flat_map(|(_, rows)| rows).filter(|r| r.name.starts_with("autoEq"));
            let row = rows.next().unwrap();
            assert!(rows.next().is_none());
            (row.enabled, row.detail)
        };
        let mut p = StoredPrefs { auto_eq_auto: true, profile_per_output: true, ..StoredPrefs::default() };
        assert_eq!(switch(&p), (true, "Apply a preset when headphones connect.".into()));
        p.profile_per_output = false;
        assert_eq!(switch(&p), (true, "Suggest a preset when headphones connect.".into()));
        p.third_party_lookups = false;
        assert_eq!(switch(&p), (false, "Turn on online lookups in Library.".into()));
    }

    /// Routing stays on Sound. Search can open the equalizer's output controls directly.
    #[test]
    fn the_output_device_is_in_sounds_output_group() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), current_output: "USB: K3".into(), ..Default::default() };
        let page = |page| groups(&StoredPrefs::default(), &facts, &Kinds::builtin(), &Plugged::default(), page, OCTOBER);
        let sound = page(SettingsPage::Sound);
        let (_, output) = sound.iter().find(|(t, _)| t == "Output").expect("Sound's Output group");
        let names: Vec<&str> = output.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, [DEVICE, "profilePerOutput"]);
        assert_eq!(output[0].detail, "K3", "name the device behind the system default");
        assert!(!sound.iter().flat_map(|(_, rows)| rows).any(|r| r.name == "eq-output"));
        for other in [SettingsPage::Look, SettingsPage::Devices] {
            assert!(page(other).iter().flat_map(|(_, rows)| rows).all(|r| r.name != DEVICE), "{other:?} holds no output picker");
        }
    }

    #[test]
    fn advanced_sound_is_searchable_while_folded_and_can_restore_effects() {
        let mut f = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let tab = tabs(&f.rules.settings).iter().position(|t| *t == Tab::Page(SettingsPage::Sound)).unwrap() as i32;
        let p = StoredPrefs { sound_bypass: true, ..StoredPrefs::default() };
        let page = |f: &Facts| rows(&p, f, &Kinds::builtin(), &Plugged::default(), tab, OCTOBER);
        let closed = page(&f);
        assert!(closed.iter().any(|r| r.name == ADVANCED_OUTPUT && r.fold == Fold::Shut));
        assert!(!closed.iter().any(|r| matches!(r.name.as_str(), "compressor" | "volumeBoostDb" | "soundBypass")));
        assert!(closed.iter().any(|r| r.name == EQUALIZER && r.detail == "EQ and effects bypassed"));
        for (query, key) in [("compressor", "compressor"), ("volume boost", "volumeBoostDb")] {
            let found = matching_groups(&p, &f, &Kinds::builtin(), &Plugged::default(), query, OCTOBER);
            assert!(found.iter().any(|r| r.name == key && !r.enabled));
        }
        for (query, key) in [("sample rate", "maxRate"), ("High quality output", "hiRes"), ("No processing", "soundBypass")] {
            let found = matching_groups(&p, &f, &Kinds::builtin(), &Plugged::default(), query, OCTOBER);
            assert!(found.iter().any(|r| r.name == key && r.enabled));
        }
        f.advanced_output_open = true;
        let open = page(&f);
        assert!(open.iter().any(|r| r.name == ADVANCED_OUTPUT && r.fold == Fold::Open));
        assert!(open.iter().any(|r| r.name == "volumeBoostDb" && !r.enabled));
        assert!(open.iter().any(|r| r.name == "compressor" && !r.enabled));
        assert!(open.iter().any(|r| r.name == "soundBypass" && r.on && r.enabled));
    }

    /// The core's presentation reaches the page: a choice it shows as chips is drawn as chips (a longer one as
    /// its value), and a dependent stands in under its setting, still drawn, with its value, while it can't act.
    #[test]
    fn chips_and_dependents_are_drawn_as_the_core_says() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let p = StoredPrefs { auto_fill: None, replay_gain: nori_core::settings::GainMode::Off, ..StoredPrefs::default() };
        let rows: Vec<Row> = [SettingsPage::Playing, SettingsPage::Sound].into_iter().flat_map(|page| groups(&p, &facts, &Kinds::builtin(), &Plugged::default(), page, OCTOBER)).flat_map(|(_, rows)| rows).collect();
        let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("{name} is drawn"));
        let drawn = |name: &str| (row(name).kind, row(name).nested, row(name).enabled);
        assert_eq!(drawn("autoMix"), (SEGMENTS, false, true));
        assert_eq!(drawn("crossfadeSec"), (CHOICE, false, true));
        assert_eq!(drawn("autoFill"), (SEGMENTS, false, true));
        assert_eq!(drawn("autoFillBasis"), (CHOICE, true, false), "autoplay stopped: its basis stays, in a step, unable to act");
        assert_eq!(drawn("autoFillRemote"), (TOGGLE, true, false));
        assert_eq!(drawn("headphoneSound"), (SEGMENTS, false, true));
        assert_eq!(drawn("replayGain"), (SEGMENTS, false, true));
        assert_eq!(drawn("loudnessLevel"), (CHOICE, true, false), "leveling off: the nested target menu stays disabled");
        assert_eq!(drawn("compressor"), (CHOICE, false, true));
        let model = lines(vec![("Up next".into(), rows.into_iter().filter(|r| r.name == "autoFillBasis").collect())], &p, &facts, OCTOBER);
        assert_eq!((model[1].nested, model[1].chosen), (true, 0), "the value kept while it can't act: Similar music");
    }

    /// With no plugin installed the tab says so in its head, with the way to get some; nothing under it.
    #[test]
    fn the_plugins_tab_without_plugins_offers_to_get_some() {
        let top = plugin_top(&Plugged::default(), false);
        assert_eq!((top.title.as_str(), top.about.as_str(), top.action.as_str()), ("", words::no_plugins(), words::get_plugins()));
        assert_eq!(PluginAct::of(&top.action_name), Some(PluginAct::Browser));
        assert!(plugin_list(&Plugged::default(), false).is_empty());
    }

    fn seen(name: &str, ago_ms: i64, online: bool) -> nori_core::sync::Seen {
        nori_core::sync::Seen { device: name.to_lowercase(), name: name.into(), kind: nori_core::remote::wire::DeviceKind::Phone, last_ms: NOW - ago_ms, online, own_name: name.into(), chosen_name: None }
    }

    /// 2026-11-24 13:00 UTC.
    const NOW: i64 = 1_795_525_200_000;

    fn devices_page(p: &StoredPrefs, sync: SyncFacts) -> Vec<(i32, String, String, bool, bool)> {
        let f = Facts { sync, ..Default::default() };
        your_devices_rows(p, &f, OCTOBER).iter().map(|r| (r.kind, r.title.to_string(), r.detail.to_string(), r.on, r.enabled)).collect()
    }

    /// Your devices, not paired: Pair a device under what it is for; after a restore, that pairing wasn't
    /// restored. Paired: this computer and the group's others, and Reset pairing. The sync server under them,
    /// with the copy kept there to turn off before any pairing.
    #[test]
    fn your_devices_lists_the_group_or_offers_to_pair() {
        use crate::pairing::ServerDraft;
        let on = StoredPrefs { sync: true, ..Default::default() };
        let titles = |rows: &[(i32, String, String, bool, bool)]| rows.iter().filter(|r| r.0 != SPACE).map(|r| r.1.clone()).collect::<Vec<_>>();
        let row = |rows: &[(i32, String, String, bool, bool)], title: &str| rows.iter().find(|r| r.1 == title).unwrap_or_else(|| panic!("{title} is drawn")).clone();
        let alone = devices_page(&on, SyncFacts { name: "Desk".into(), now_ms: NOW, ..Default::default() });
        assert_eq!(titles(&alone), ["Pair a device", "SYNC SERVER", "Use a sync server", "nori’s server", "Your own server", "Keep an encrypted copy"]);
        assert_eq!(alone[0], (MAIN, "Pair a device".into(), words::not_paired().into(), false, true));
        assert!(row(&alone, "nori’s server").3 && !row(&alone, "Your own server").3 && row(&alone, "Keep an encrypted copy").3);
        let restored = devices_page(&on, SyncFacts { not_restored: true, ..Default::default() });
        assert_eq!(restored[0].2, "Pairing wasn’t restored.");
        let own = ServerDraft { own: true, address: "https://sync.example".into(), ..Default::default() };
        let mine = devices_page(&on, SyncFacts { server: own.clone(), ..Default::default() });
        assert_eq!(titles(&mine)[3..], ["nori’s server", "Your own server", "Sync server address", "Auth key", "Keep an encrypted copy"]);
        assert_eq!((row(&mine, "Sync server address").2.as_str(), row(&mine, "Your own server").3), ("https://sync.example", true));
        let group = SyncFacts {
            paired: true,
            state: nori_core::sync::SyncState::Connected,
            devices: vec![seen("Pixel 8", 0, true), seen("iPod", 3 * 3_600_000, false)],
            server: ServerDraft { fixed: true, ..own.clone() },
            keeps_copy: false,
            device: "desk".into(),
            name: "Desk".into(),
            now_ms: NOW,
            ..Default::default()
        };
        let paired = devices_page(&on, group.clone());
        let lines: Vec<(String, String)> = paired.iter().map(|r| (r.1.clone(), r.2.clone())).collect();
        assert_eq!(lines[1..4], [("Desk".into(), "This computer · Connected".into()), ("Pixel 8".into(), "Online".into()), ("iPod".into(), "Seen 3 hours ago".into())]);
        assert_eq!(titles(&paired)[4..], ["Pair a device", "Unpair this device", "SYNC SERVER", "Use a sync server", "Your own server", "Auth key", words::server_fixed(), "Keep an encrypted copy"], "the devices meet there: no other is offered");
        assert_eq!(row(&paired, "Your own server").2, "https://sync.example");
        assert_eq!(paired[1..4].iter().map(|r| (r.0, r.4)).collect::<Vec<_>>(), [(GROUP_DEVICE, true); 3], "each can be renamed, this one too");
        assert!(!row(&paired, "Keep an encrypted copy").3, "the switch says whether the group keeps one");
        let nori = devices_page(&on, SyncFacts { server: ServerDraft { fixed: true, ..Default::default() }, ..group.clone() });
        assert_eq!(titles(&nori)[7..], ["Use a sync server", "nori’s server", words::server_fixed(), "Keep an encrypted copy"][..]);
        let looking = SyncFacts { server: own, state: nori_core::sync::SyncState::Stopped { refused: nori_core::sync::Refusal::AuthKey }, ..Default::default() };
        assert_eq!(row(&devices_page(&on, looking), "Use a sync server").2, "Check the sync server’s auth key.", "in no group, the switch says what the key came to");
        let off = devices_page(&StoredPrefs { sync: false, ..Default::default() }, SyncFacts { state: nori_core::sync::SyncState::Idle, ..group });
        assert_eq!(off[1].2, "This computer");
        assert!(off[1].0 == INFO && !off[2].4, "none is renamed with sync off");
        assert!(!row(&off, "Pair a device").4, "nothing pairs with the sync server off");
        assert_eq!(titles(&off)[6..], ["SYNC SERVER", "Use a sync server"], "nor has it an address or a copy");
    }

    /// The plugins synced profiles need are listed with one Install for them all; one installed from a
    /// file on the other device says so, and alone has nothing to install.
    #[test]
    fn your_devices_lists_the_plugins_profiles_need_with_one_install() {
        let on = StoredPrefs { sync: true, ..Default::default() };
        let needing = |needed: Vec<(&str, bool)>, installing: bool| devices_page(&on, SyncFacts { paired: true, needed: needed.into_iter().map(|(n, f)| (n.to_string(), f)).collect(), installing, ..Default::default() });
        let rows = needing(vec![("YouTube Music", false), ("Mine", true)], false);
        let at = rows.iter().position(|r| r.1 == "PLUGINS YOUR PROFILES NEED").expect("the group");
        let group: Vec<(String, String, bool)> = rows[at + 1..at + 4].iter().map(|r| (r.1.clone(), r.2.clone(), r.4)).collect();
        assert_eq!(group, [("YouTube Music".into(), String::new(), false), ("Mine".into(), "Installed from a file on your other device".into(), false), ("Install".into(), String::new(), true)]);
        assert!(!needing(vec![("YouTube Music", false)], true).iter().find(|r| r.1 == "Install").unwrap().4, "not twice at once");
        assert!(!needing(vec![("Mine", true)], false).iter().any(|r| r.1 == "Install"), "nothing to fetch");
        assert!(!needing(vec![], false).iter().any(|r| r.1 == "PLUGINS YOUR PROFILES NEED"));
    }

    /// Settings › Devices leads to Your devices, saying whether this computer is paired.
    #[test]
    fn the_devices_section_opens_your_devices() {
        let f = |paired: bool| Facts { rules: nori_core::browse::profile_rules(false), sync: SyncFacts { paired, devices: vec![seen("Pixel 8", 0, true)], ..Default::default() }, ..Default::default() };
        let link = |f: &Facts| {
            (0..8).flat_map(|tab| groups(&StoredPrefs::default(), f, &Kinds::builtin(), &Plugged::default(), tab_page(f, tab), OCTOBER)).flat_map(|(_, rows)| rows).find(|r| r.name == YOUR_DEVICES).map(|r| (r.kind, r.title, r.detail)).unwrap()
        };
        assert_eq!(link(&f(false)), (LINK, "Your devices".into(), "Not paired".into()));
        assert_eq!(link(&f(true)).2, "2 devices");
        let alone = Facts { sync: SyncFacts { devices: Vec::new(), ..f(true).sync }, ..f(true) };
        assert_eq!(link(&alone).2, "1 device", "after Reset pairing, a group of its own");
        assert_eq!(Act::of(YOUR_DEVICES), Some(Act::YourDevices));
    }

    /// Two profiles that may be one show both, with Merge, and Keep both in the row's menu; a plugin's
    /// profile on a computer that runs no plugins is grayed, Unavailable.
    #[test]
    fn the_profiles_offer_merges_and_gray_what_cannot_play() {
        let sv = |id: &str, name: &str, kind: ServerKind| SavedServer { id: id.into(), name: name.into(), kind, ..Default::default() };
        let p = StoredPrefs {
            servers: vec![sv("a", "Home", ServerKind::Subsonic), sv("b", "Away", ServerKind::Subsonic), sv("c", "Tube", ServerKind::Plugin { id: "fm.nori.yt".into() })],
            active_server_id: "a".into(),
            ..Default::default()
        };
        let f = Facts { rules: nori_core::browse::profile_rules(false), sync: SyncFacts { offers: vec![nori_core::sync::MergeOffer { a: "a".into(), b: "b".into() }], ..Default::default() }, ..Default::default() };
        let rows: Vec<Row> = groups(&p, &f, &Kinds::builtin(), &Plugged::default(), SettingsPage::Servers, OCTOBER).into_iter().flat_map(|(_, r)| r).collect();
        let merge = rows.iter().find(|r| r.name.starts_with("merge:")).expect("the offer");
        assert_eq!((merge.title.as_str(), merge.detail.as_str(), merge.button.as_str()), ("The same account?", "Home · Away", "Merge"));
        assert_eq!(Act::of(&merge.name), Some(Act::Merge("a".into(), "b".into())));
        assert_eq!(Act::of(&merge.options[0].1), Some(Act::KeepApart("a".into(), "b".into())));
        assert_eq!(merge.options[0].0, "Keep both");
        let tube = rows.iter().find(|r| r.name == "c").unwrap();
        assert_eq!((tube.detail.as_str(), tube.enabled), ("Unavailable", false));
        assert!(rows.iter().find(|r| r.name == "b").unwrap().enabled, "a server's profile plays");
    }

    #[test]
    fn tabs_are_the_pages_the_profile_opens() {
        let names = |guest| tabs(&nori_core::browse::profile_rules(guest).settings).into_iter().map(tab_name).collect::<Vec<_>>();
        let mut expected = vec!["Profiles", "Playback", "Sound", "Appearance", "Lyrics", "Library", "Devices", "Downloads", "Plugins", "About"];
        // A build given the support service's address (the nightly, a release) ends with its tab.
        if nori_core::support::support_offered() {
            expected.push(words::support_title());
        }
        assert_eq!(names(false), expected);
        assert!(!names(true).contains(&"Library"), "a jam guest has no library settings to show");
    }

    /// About is Android's: the version that copies the report, the core's updates, what nori is built with,
    /// and its license with the licenses page.
    #[test]
    fn about_holds_the_version_updates_and_licenses() {
        let facts = Facts { rules: nori_core::browse::profile_rules(false), ..Default::default() };
        let about = groups(&StoredPrefs::default(), &facts, &Kinds::builtin(), &Plugged::default(), SettingsPage::About, OCTOBER);
        let titles: Vec<&str> = about.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["nori", "Updates", words::under_the_hood(), words::open_source()]);
        let version = &about[0].1[0];
        assert_eq!((version.kind, version.title.as_str(), version.button.as_str()), (FACT, concat!("nori ", env!("CARGO_PKG_VERSION")), words::copy_it()));
        assert!(version.detail.starts_with("Desktop "), "the client and platform under it: {}", version.detail);
        assert_eq!(Act::of(&version.name), Some(Act::CopyReport));
        assert_eq!(about[2].1.len(), 4, "playback, library, AutoMix and the interface");
        let open = &about[3].1;
        assert_eq!((open[0].title.as_str(), open[0].button.as_str()), (words::free_software(), "AGPL-3.0"));
        assert_eq!((open[1].kind, Act::of(&open[1].name)), (PAGE, Some(Act::Licences)));
    }

    /// The licenses page lists the core's, the desktop's and the data's credits, and each opens its full text.
    #[test]
    fn every_credit_opens_its_licence() {
        use slint::Model;
        let rows = licence_rows(&StoredPrefs::default(), &Facts::default(), OCTOBER);
        let headings: Vec<String> = rows.iter().filter(|r| r.kind == HEADING).map(|r| r.title.to_string()).collect();
        assert_eq!(headings, ["RUST CORE", "DESKTOP", "FONTS AND DATA"]);
        let credits: Vec<SettingRow> = rows.iter().filter(|r| r.kind == FACT).collect();
        for name in ["Slint", "cpal", "Symphonia", "rusqlite", "Inter"] {
            assert!(credits.iter().any(|r| r.title == name), "{name} is credited");
        }
        for r in &credits {
            let Some(Act::Licence(at)) = Act::of(&r.name) else { panic!("{} opens nothing", r.title) };
            let (name, owner, terms, text) = licence(at).unwrap_or_else(|| panic!("{} has no license text", r.title));
            assert_eq!((name.as_str(), terms.as_str()), (r.title.as_str(), r.button.as_str()));
            assert!(!owner.is_empty() && !text.is_empty(), "{name}");
        }
        let slint = credits.iter().find(|r| r.title == "Slint").and_then(|r| match Act::of(&r.name) { Some(Act::Licence(at)) => licence(at), _ => None });
        assert!(slint.is_some_and(|(_, _, _, text)| text.starts_with("GNU GENERAL PUBLIC LICENSE")), "Slint's own terms in full");
    }

    #[test]
    fn an_appearance_sets_the_theme_and_reads_back() {
        use nori_core::settings::ThemeMode;
        for (pick, theme) in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark, ThemeMode::Midnight].into_iter().enumerate() {
            let p = nori_core::settings::set_by_name(&StoredPrefs::default(), "theme", appearance_theme(pick)).expect("a setting").prefs;
            assert_eq!(p.theme, theme, "pick {pick}");
            assert_eq!(appearance_pick(&p), pick as i32, "pick {pick}");
        }
    }

    const OCTOBER: Today = Today { month: 10, day: 19, southern: false };

    #[test]
    fn the_look_page_has_season_tiles_then_the_theme() {
        use slint::Model;
        let facts = Facts::default();
        let look = tabs(&facts.rules.settings).iter().position(|t| *t == Tab::Page(SettingsPage::Look)).map_or(0, |i| i as i32);
        let rows = rows(&StoredPrefs::default(), &facts, &Kinds::builtin(), &Plugged::default(), look, OCTOBER);
        let kinds: Vec<_> = rows.iter().map(|r| r.kind).collect();
        let at = kinds.iter().position(|k| *k == SEASONS).expect("a season row");
        assert_eq!(kinds[at - 1..at + 4], [HEADING, SEASONS, TOGGLE, HEADING, SEGMENTS], "the season under its heading, then the theme's");
        let tiles = rows.row_data(at).unwrap();
        assert_eq!((tiles.options.row_count(), tiles.chosen), (4, 2), "the four seasons, autumn worn while following");
        let follow = rows.row_data(at + 1).unwrap();
        assert!(follow.on && follow.detail.is_empty());
        // Turned off, it keeps the calendar's season.
        assert_eq!(toggled(&follow.name, false), ("season", "AUTUMN".to_string()));
        let fixed = StoredPrefs { season: ThemeSeason::Spring, ..StoredPrefs::default() };
        let s = seasons(&fixed, OCTOBER);
        assert_eq!((s.worn, s.following, toggled(&s.switch, true).1.as_str()), (0, false, "FOLLOW"));
    }

    #[test]
    fn a_toggle_stores_its_state_or_the_value_its_name_carries() {
        assert_eq!(toggled("mono", true), ("mono", "true".to_string()));
        assert_eq!(toggled("musicFolders=1,3", false), ("musicFolders", "1,3".to_string()));
        assert_eq!(toggled("musicFolders=", true), ("musicFolders", String::new()));
    }

    #[test]
    fn music_folder_toggles_flip_and_keep_the_last_one() {
        use slint::Model;
        let dir = nori_testdir::TempDir::new("desktop-music-folders");
        let store = nori_core::settings_store::Settings::new();
        store.open(dir.join("nori.db").to_str().unwrap()).unwrap();
        let profile = SavedServer { id: "s1".into(), url: "https://music.example".into(), user: "me".into(), ..Default::default() };
        store.put(StoredPrefs { servers: vec![profile], active_server_id: "s1".into(), ..store.current().unwrap() });
        let facts = Facts { folders: vec![("Music".into(), "1".into()), ("Other".into(), "2".into())], ..Facts::default() };
        let tab = tabs(&facts.rules.settings).iter().position(|t| *t == Tab::Page(SettingsPage::Servers)).unwrap() as i32;
        let toggles = || {
            let p = store.current().unwrap();
            rows(&p, &facts, &Kinds::builtin(), &Plugged::default(), tab, OCTOBER)
                .iter()
                .filter(|r| r.kind == TOGGLE)
                .map(|r| (r.title.to_string(), r.name.to_string(), r.on, r.enabled))
                .collect::<Vec<_>>()
        };
        let before = toggles();
        assert_eq!(before, [("Music".into(), "musicFolders=2".into(), true, true), ("Other".into(), "musicFolders=1".into(), true, true)]);
        let (name, value) = toggled(&before[0].1, false);
        assert!(store.edit_by_name(name, &value).is_some());
        let after = toggles();
        assert_eq!(after, [("Music".into(), "musicFolders=".into(), false, true), ("Other".into(), "musicFolders=2".into(), true, true)]);
        let (name, value) = toggled(&after[0].1, true);
        assert!(store.edit_by_name(name, &value).is_some());
        assert_eq!(toggles(), before);
    }

    #[test]
    fn row_names_resolve() {
        let p = StoredPrefs { auto_mix: nori_core::settings::AutoMixMode::Dj, auto_fill: Some(nori_core::settings::AutoFillKind::Songs), compressor: Some(nori_core::settings::CompressorPreset::Light), ..StoredPrefs::default() };
        let f = Facts::default();
        let specs: Vec<String> = settings_model::specs().into_iter().map(|s| s.name).collect();
        for tab in 0..7 {
            for (_, rows) in groups(&p, &f, &Kinds::builtin(), &Plugged::default(), tab_page(&f, tab), OCTOBER) {
                for r in rows.iter().filter(|r| matches!(r.kind, TOGGLE | CHOICE | SEGMENTS) && ![DEVICE, DOWNLOAD_FOLDER, APPEARANCE].contains(&r.name.as_str())) {
                    let name = toggled(&r.name, r.on).0;
                    assert!(specs.iter().any(|s| s == name), "{name} is not a core setting");
                    assert!(!setting_words(name, &settings_model::state(&p, settings_model::Output::default())).0.eq(name), "{name} has no words");
                }
                for r in rows.iter().filter(|r| r.kind == SLIDER) {
                    assert!(level_of(&r.name).is_some(), "{}", r.name);
                }
            }
        }
        for c in CHORES {
            assert_eq!(Act::of(chore_name(c)), Some(Act::Chore(c)));
        }
        assert_eq!(Act::of(EQUALIZER), Some(Act::Equalizer(crate::EqPanel::Bands)));
        assert_eq!(Act::of(ADD_SERVER), Some(Act::AddServer));
        assert_eq!(Act::of("server:7"), Some(Act::Server("7".into())));
        assert_eq!(Act::of("edit:7"), Some(Act::Edit("7".into())));
        assert_eq!(Act::of(&backup_password(true, "C:/b:k.noribackup")), Some(Act::BackupPassword { restore: true, path: "C:/b:k.noribackup".into() }), "a path with colons");
        assert_eq!(Act::of(&backup_password(false, "/a")), Some(Act::BackupPassword { restore: false, path: "/a".into() }));
    }

    use nori_plugins::{Offer, Version};

    fn plugin_card(id: &str, rows: Vec<PluginRow>) -> PluginCard {
        PluginCard { id: id.into(), version: "1.0.0".into(), name: id.into(), about: Some("Does it".into()), enabled: true, repo: Some(nori_plugins::OFFICIAL.into()), held: false, stopped: None, points: Vec::new(), overrides: Vec::new(), net: Vec::new(), server: false, any_host: None, lan: false, pipes: Vec::new(), pipes_asked: Vec::new(), package_id: None, bluetooth: false, usb: false, permissions: Vec::new(), hooks: Vec::new(), wakes: Vec::new(), commands: Vec::new(), cache_bytes: 0, asset_bytes: 0, rows }
    }

    fn official() -> Repo {
        Repo { url: nori_plugins::OFFICIAL.into(), official: true, name: None }
    }

    fn offer(id: &str, repo: &Repo, state: OfferState) -> Offer {
        let version = |v: &str| Version { repo: repo.url.clone(), version: v.into(), released: None, url: String::new(), sha256: String::new(), key: None, signature: None };
        let installed = (state != OfferState::New).then(|| "1.0.0".to_string());
        Offer { repo: repo.clone(), id: id.into(), name: id.into(), about: None, source: Some("https://code.example/x".into()), readme: None, icon: Some(format!("https://i.example/{id}.png")), points: Vec::new(), category: Category::Other, versions: vec![version("2.0.0"), version("1.0.0")], installed, state }
    }

    fn row(id: &str, kind: RowKind, value: Option<Value>) -> PluginRow {
        PluginRow { id: id.into(), kind, label: id.into(), options: vec!["a".into(), "b".into()], min: Some(0.0), max: Some(2.0), step: Some(0.5), value, hint: None, unit: None, decimals: 1, url: None, page: None, glyph: None }
    }

    fn read(offers: Vec<Offer>) -> Shelf {
        Shelf::Read(Offers { offers, failed: Vec::new() })
    }

    /// While a package is on its way its plugin says so and no other version is got: on a slow connection
    /// each click fetched the plugin again, and each fetch asked to install it once more.
    #[test]
    fn nothing_is_got_while_a_package_is_on_its_way() {
        let official = official();
        let mut p = Plugged {
            shelf: read(vec![offer("a.one", &official, OfferState::New), offer("b.two", &official, OfferState::Update)]),
            stack: vec![PluginPage::Browser],
            ..Default::default()
        };
        let offered = |p: &Plugged| -> Vec<(String, String, String)> {
            plugin_groups(p, false).into_iter().flat_map(|(_, rows)| rows).filter(|r| r.kind == PLUGIN).map(|r| (r.title, r.button, r.control)).collect()
        };
        let row = |id: &str, button: &str, control: &str| (id.to_string(), button.to_string(), control.to_string());
        assert!(p.begin_preview(Getting::Picking));
        assert!(!p.begin_preview(Getting::Picking));
        assert!(!p.begin_preview(Getting::Package("a.one".into())));
        assert_eq!(offered(&p), [row("a.one", words::install(), ""), row("b.two", words::update(), "")]);

        // Canceling the picker lets the next request through.
        p.getting = None;
        assert!(p.begin_preview(Getting::Package("a.one".into())));
        assert!(!p.begin_preview(Getting::Picking));
        assert_eq!(offered(&p), [row("a.one", words::installing(), ""), row("b.two", words::update(), "")]);
        p.stack = vec![PluginPage::Plugin("a.one".into())];
        let top = plugin_top(&p, false);
        assert_eq!((top.action.as_str(), top.action_name.as_str()), (words::installing(), ""));
        let versions: Vec<bool> = plugin_groups(&p, false).into_iter().flat_map(|(_, rows)| rows).filter(|r| r.kind == ACTION).map(|r| r.enabled).collect();
        assert_eq!(versions, [false, false]);

        p.getting = None;
        assert_eq!(PluginAct::of(&plugin_top(&p, false).action_name), Some(PluginAct::Get(0, 0)));
        p.stack = vec![PluginPage::Browser];
        assert_eq!(offered(&p), [row("a.one", words::install(), "plugin-get:0:0"), row("b.two", words::update(), "plugin-get:1:0")]);
    }

    /// The list is a line per plugin, whose control is apart from what opening it does, and updates
    /// waiting above: not its rows, not what the repos offer.
    #[test]
    fn the_plugins_list_is_a_line_per_plugin() {
        let rows = vec![row("on", RowKind::Switch, Some(Value::Switch(true)))];
        let held = PluginCard { held: true, ..plugin_card("a.held", Vec::new()) };
        let official = official();
        let p = Plugged {
            cards: vec![plugin_card("a.one", rows), held],
            shelf: read(vec![offer("a.one", &official, OfferState::Update), offer("a.held", &official, OfferState::Update), offer("b.new", &official, OfferState::New)]),
            ..Default::default()
        };
        let groups = plugin_groups(&p, true);
        let titles: Vec<&str> = groups.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, [words::updates(), words::installed_list()]);
        let update = &groups[0].1;
        assert_eq!(update.len(), 1, "one kept at its version waits for nothing");
        assert_eq!((update[0].line.as_str(), PluginAct::of(&update[0].control)), ("1.0.0 → 2.0.0", Some(PluginAct::Get(0, 0))));
        assert_eq!(update[0].chosen, None, "an update is not a second movable row");
        assert_eq!(groups[1].1.iter().map(|row| row.chosen).collect::<Vec<_>>(), [Some(0), Some(1)]);
        let one = &groups[1].1[0];
        assert_eq!((one.kind, PluginAct::of(&one.name), PluginAct::of(&one.control), one.on), (PLUGIN, Some(PluginAct::Page("a.one".into())), Some(PluginAct::Turn("a.one".into())), true));
        assert!(!one.enabled, "grey while every plugin is off");
        let top = plugin_top(&p, true);
        assert!(top.every && !top.all_on, "the switch over every plugin in the head");
        assert!(!top.back);
        assert_eq!(PluginAct::of(&slint::Model::row_data(&top.tools, 0).unwrap().name), Some(PluginAct::Browser), "the plus opens the browser");
    }

    /// A plugin safe mode stopped says why and offers a restart in place of its switch, in the list and
    /// on its page.
    #[test]
    fn a_plugin_safe_mode_stopped_offers_a_restart() {
        let crashed = PluginCard { enabled: false, stopped: Some(nori_plugins::Stopped::Crashed), ..plugin_card("a.crashed", Vec::new()) };
        let p = Plugged { cards: vec![crashed], ..Default::default() };
        let row = &plugin_groups(&p, false)[0].1[0];
        assert_eq!((row.line.as_str(), row.button.as_str(), PluginAct::of(&row.control)), (words::plugin_stopped(nori_plugins::Stopped::Crashed), words::restart(), Some(PluginAct::TurnOn("a.crashed".into()))));
        let head = &plugin_page(&p, "a.crashed")[0].1[0];
        assert_eq!((head.kind, head.button.as_str(), PluginAct::of(&head.name)), (ACTION, words::restart(), Some(PluginAct::TurnOn("a.crashed".into()))));
    }

    #[test]
    fn an_incompatible_plugin_explains_its_missing_device_rows_without_offering_restart() {
        let reason = nori_plugins::Stopped::Incompatible;
        let card = PluginCard { stopped: Some(reason), ..plugin_card("a.old", Vec::new()) };
        let p = Plugged { cards: vec![card], ..Default::default() };
        let row = &plugin_groups(&p, false)[0].1[0];
        assert_eq!((row.line.as_str(), row.on, row.button.as_str()), (words::plugin_stopped(reason), true, ""));
        let head = &plugin_page(&p, "a.old")[0].1[0];
        assert_eq!((head.kind, head.detail.as_str()), (TOGGLE, words::plugin_stopped(reason)));
        let groups = panel_groups(&p.cards, &[], &Default::default());
        // The flat output picker omits group headings.
        let row = &groups[0].1[0];
        assert_eq!((row.kind, row.title.as_str(), row.detail.as_str()), (INFO, "a.old", words::plugin_stopped(reason)));
    }

    /// The browser searches through the core and shows by name, while a row's Install still names the
    /// offer by its place among those read.
    #[test]
    fn the_browser_shows_what_is_found_and_installs_the_offer_shown() {
        let friend = Repo { url: "https://friend.example/index.json".into(), official: false, name: Some("friend.example".into()) };
        let official = official();
        let mut p = Plugged {
            repos: vec![official.clone(), friend.clone()],
            stack: vec![PluginPage::Browser],
            shelf: read(vec![offer("z.last", &official, OfferState::New), offer("a.first", &friend, OfferState::Update), offer("m.mid", &official, OfferState::Installed)]),
            ..Default::default()
        };
        let lines = |p: &Plugged| plugin_groups(p, false)[0].1.iter().filter(|r| r.kind == PLUGIN).map(|r| (r.title.clone(), r.button.clone(), r.control.clone())).collect::<Vec<_>>();
        let offers: [(String, String, String); 3] = [
            ("a.first".into(), "Update".into(), "plugin-get:1:0".into()),
            ("m.mid".into(), "Installed".into(), String::new()),
            ("z.last".into(), "Install".into(), "plugin-get:0:0".into()),
        ];
        assert_eq!(lines(&p), offers);
        let top = plugin_top(&p, false);
        assert_eq!(slint::Model::row_count(&top.chips), 3, "All and one per repo");
        p.repo_shown = Some(friend.url.clone());
        assert_eq!(plugin_top(&p, false).chip, 2);
        assert_eq!(lines(&p), offers[..1], "the friend's update");
        p.repo_shown = None;
        p.query = "z.la".into();
        assert_eq!(lines(&p), offers[2..], "the matching install");
        p.query = "nothing".into();
        assert_eq!(plugin_groups(&p, false)[0].1[0].title, words::none_found());
        p.repos.truncate(1);
        assert_eq!(slint::Model::row_count(&plugin_top(&p, false).chips), 0, "one repo needs no chips");
    }

    /// What the repos offer in several categories shows one category at a time, by its chip.
    #[test]
    fn the_browser_shows_one_category_at_a_time() {
        let official = official();
        let of = |id: &str, category| Offer { category, ..offer(id, &official, OfferState::New) };
        let mut p = Plugged { repos: vec![official.clone()], shelf: read(vec![of("tube", Category::Service), of("orbit", Category::Playback), of("speed", Category::Playback)]), stack: vec![PluginPage::Browser], ..Default::default() };
        let listed = |p: &Plugged| plugin_groups(p, false).into_iter().flat_map(|g| g.1).filter(|r| r.kind == PLUGIN).map(|r| r.title.to_string()).collect::<Vec<_>>();
        let top = plugin_top(&p, false);
        assert_eq!((slint::Model::row_count(&top.categories), top.category), (2, 0), "Services and Playback");
        assert_eq!(listed(&p), ["tube"]);
        p.category_shown = Some(Category::Playback);
        assert_eq!((listed(&p), plugin_top(&p, false).category), (vec!["orbit".to_string(), "speed".to_string()], 1));
    }

    /// Repos say what each offers, or why they couldn't be read; only those added can be renamed or go.
    #[test]
    fn the_repos_say_what_they_offer() {
        let friend = Repo { url: "https://friend.example/index.json".into(), official: false, name: Some("Friend".into()) };
        let official = official();
        let gone = Repo { url: "https://gone.example/index.json".into(), official: false, name: Some("gone.example".into()) };
        let p = Plugged {
            repos: vec![official.clone(), friend.clone(), gone.clone()],
            stack: vec![PluginPage::Repos],
            shelf: Shelf::Read(Offers { offers: vec![offer("a", &official, OfferState::New), offer("b", &official, OfferState::New), offer("c", &friend, OfferState::New)], failed: vec![nori_plugins::RepoFailure { repo: gone, problem: nori_plugins::RepoProblem::NotFound }] }),
            ..Default::default()
        };
        let groups = plugin_groups(&p, false);
        let rows = &groups[0].1;
        assert_eq!((rows[0].kind, rows[0].detail.as_str()), (INFO, "2 plugins"));
        assert_eq!((rows[1].title.as_str(), rows[1].button.as_str(), PluginAct::of(&rows[1].name)), ("Friend", "Remove", Some(PluginAct::RemoveRepo(friend.url.clone()))));
        assert_eq!(PluginAct::of(&rows[1].control), Some(PluginAct::RenameRepo(friend.url.clone())), "the row renames it");
        assert!(rows[1].detail.ends_with("1 plugin"), "{}", rows[1].detail);
        assert!(rows[2].detail.ends_with("Repository index missing. Check the address."), "{}", rows[2].detail);
        assert_eq!(rows[0].control, "", "nori's own keeps its name");
        assert_eq!(PluginAct::of(&slint::Model::row_data(&plugin_top(&p, false).tools, 0).unwrap().name), Some(PluginAct::AddRepo));
    }

    /// A plugin's page draws each kind of row with the settings' own, each named so it parses back to
    /// the plugin and row it sets; then its README, what it may do, its versions and source.
    #[test]
    fn a_plugins_page_has_its_rows_readme_and_versions() {
        let rows = vec![
            row("on", RowKind::Switch, Some(Value::Switch(true))),
            row("pick", RowKind::Choice, Some(Value::Choice(1))),
            row("gain", RowKind::Level, Some(Value::Level(1.5))),
            row("key", RowKind::Secret, Some(Value::Text("hunter2".into()))),
            row("go", RowKind::Action, None),
            row("more", RowKind::Section, None),
            row("state", RowKind::Status, Some(Value::Text("Fine".into()))),
        ];
        let official = official();
        let buds = ControlledDevice { id: "AA".into(), name: "Buds".into(), battery: nori_plugins::Battery { single: Some(80), ..Default::default() }, level: Some(80), noise: None, noise_modes: Vec::new(), noise_cycle: Vec::new(), card: plugin_card("a.one", Vec::new()) };
        let mut p = Plugged {
            cards: vec![plugin_card("a.one", rows), plugin_card("a.two", Vec::new())],
            off: HashSet::from([("a.one".to_string(), "pick".to_string())]),
            assets: HashMap::from([("a.one".to_string(), vec![AssetLine { name: "model".into(), size: 3 << 20, state: AssetState::WaitingForWifi }])]),
            controlled: vec![buds],
            repos: vec![official.clone()],
            shelf: read(vec![offer("a.one", &official, OfferState::Update)]),
            stack: vec![PluginPage::Plugin("a.one".into())],
            readme: vec![ReadmeBlock::Heading { level: 2, text: "Use".into() }, ReadmeBlock::Text { text: "Hello".into() }, ReadmeBlock::Item { text: "One".into() }, ReadmeBlock::Code { text: "x".into() }],
            ..Default::default()
        };
        let groups = plugin_groups(&p, false);
        let titles: Vec<&str> = groups.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["", "more", "Files", "About", "Versions"], "nothing to say of what it may do, no group");
        let one: Vec<(i32, &str)> = groups[0].1.iter().map(|r| (r.kind, r.name.as_str())).collect();
        assert_eq!(one, [(TOGGLE, "plugin-on:a.one"), (TOGGLE, "plugin-hold:a.one"), (TOGGLE, "plugin-row:a.one:on"), (CHOICE, "plugin-row:a.one:pick"), (SLIDER, "plugin-row:a.one:gain"), (ACTION, "plugin-row:a.one:key"), (BUTTON, "plugin-row:a.one:go")]);
        assert!(!groups[0].1[3].enabled, "a row its plugin turned off takes no input");
        assert_eq!(groups[0].1[3].chosen, Some(1));
        assert_eq!(groups[0].1[5].detail, "Set", "a secret stays hidden");
        assert_eq!((groups[1].1[0].kind, groups[1].1[0].detail.as_str()), (INFO, "Fine"));
        let files: Vec<(i32, &str, &str)> = groups[2].1.iter().map(|r| (r.kind, r.title.as_str(), r.detail.as_str())).collect();
        assert_eq!(files, [(INFO, "model", "Waiting for Wi-Fi"), (BUTTON, "Download on mobile data", "")]);
        assert_eq!(PluginAct::of(&groups[2].1[1].name), Some(PluginAct::AllowMobile("a.one".into())));
        assert_eq!(groups[3].1.iter().map(|r| r.kind).collect::<Vec<_>>(), [README_HEADING, README_TEXT, README_ITEM, README_CODE]);
        let versions: Vec<(&str, &str, bool)> = groups[4].1.iter().map(|r| (r.title.as_str(), r.button.as_str(), r.enabled)).collect();
        assert_eq!(versions, [("2.0.0", "Install", true), ("1.0.0", "Installed", false), ("Source", "", true)]);
        assert_eq!(groups[4].1[2].detail, "code.example");
        for r in groups.iter().flat_map(|(_, rows)| rows).filter(|r| !r.name.is_empty()) {
            assert_eq!(PluginAct::of(&r.name).map(|a| a.name()), Some(r.name.clone()), "{} parses back", r.name);
        }

        let top = plugin_top(&p, false);
        assert!(top.back && top.tile);
        assert_eq!((top.title.as_str(), top.action.as_str(), PluginAct::of(&top.action_name)), ("a.one", "Update to 2.0.0", Some(PluginAct::Get(0, 0))));
        let menu: Vec<String> = slint::Model::iter(&top.menu_names).map(|n| n.to_string()).collect();
        assert_eq!(menu, ["plugin-remove:a.one"]);

        // Only offered, it has Install, no menu, no switches.
        p.cards.clear();
        p.controlled.clear();
        p.assets.clear();
        let top = plugin_top(&p, false);
        assert_eq!((top.action.as_str(), slint::Model::row_count(&top.menu)), ("Install", 0));
        let groups = plugin_groups(&p, false);
        assert_eq!(groups.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["About", "Versions"]);
        assert_eq!(groups[1].1[1].button, "Install", "no version is the one here");
    }

    /// A removed plugin's page closes; the browser it was opened from stays.
    #[test]
    fn removing_a_plugin_closes_its_page() {
        let mut p = Plugged { stack: vec![PluginPage::Browser, PluginPage::Plugin("a.one".into())], ..Default::default() };
        p.gone("a.one");
        assert_eq!(p.stack, [PluginPage::Browser]);
    }

    /// A README is asked once per plugin, version and address, and one that comes for a page left since
    /// is dropped.
    #[test]
    fn a_readme_is_asked_when_what_it_shows_changes() {
        let official = official();
        let with = |readme: &str| Offer { readme: Some(readme.into()), ..offer("a.one", &official, OfferState::New) };
        let mut p = Plugged { stack: vec![PluginPage::Plugin("a.one".into())], ..Default::default() };
        assert_eq!(p.readme_wanted().map(|w| w.0), Some("a.one".to_string()), "its package's, before any offer");
        assert!(p.readme_wanted().is_none());
        p.shelf = read(vec![with("https://r.example/a.md")]);
        assert_eq!(p.readme_wanted().and_then(|w| w.1).and_then(|o| o.readme).as_deref(), Some("https://r.example/a.md"), "once the offer says where");
        p.readme_came("a.one", vec![ReadmeBlock::Text { text: "Hello".into() }]);
        assert_eq!(p.readme.len(), 1);
        p.readme_came("a.other", Vec::new());
        assert_eq!(p.readme.len(), 1, "another page's");
        p.cards = vec![PluginCard { version: "3.0.0".into(), ..plugin_card("a.one", Vec::new()) }];
        assert!(p.readme_wanted().is_some(), "installed, its package's own");
        assert_eq!(p.readme.len(), 1, "kept until the next comes");
        p.stack = vec![PluginPage::Plugin("a.two".into())];
        assert!(p.readme_wanted().is_some());
        assert!(p.readme.is_empty(), "another plugin's isn't shown");
    }

    fn provider_offer(id: &str) -> Offer {
        Offer { points: vec!["provider".into()], ..offer(id, &official(), OfferState::New) }
    }

    /// With `offers` read and the plugins `cards` installed.
    fn offering(offers: Vec<Offer>, cards: Vec<PluginCard>) -> Plugged {
        Plugged { cards, shelf: Shelf::Read(Offers { offers, failed: Vec::new() }), ..Default::default() }
    }

    /// nori's own provider in ink, on its glyph; an offer quiet, opening its page or, installed, turning on.
    #[test]
    fn offers_are_quiet_and_say_what_choosing_does() {
        let installed = PluginCard { enabled: false, ..plugin_card("b.off", Vec::new()) };
        let mut plugged = offering(vec![provider_offer("a.new"), provider_offer("b.off"), provider_offer("c.on"), offer("d.sound", &official(), OfferState::New)], vec![installed, plugin_card("c.on", Vec::new())]);
        let rows = provider_choices(&plugged, &Kinds::builtin());
        plugged.all_off = true;
        let off = provider_choices(&plugged, &Kinds::builtin());
        let acts: Vec<Option<PluginAct>> = off[2..].iter().map(|r| PluginAct::of(&r.name)).collect();
        assert_eq!(acts, [Some(PluginAct::Sheet), Some(PluginAct::Sheet), Some(PluginAct::Sheet)], "with every plugin off, all three quiet, leading to the switch");
        assert!(off[2..].iter().all(|r| !r.enabled));
        let got: Vec<(&str, bool, MarkGlyph)> = rows.iter().map(|r| (r.title.as_str(), r.enabled, r.glyph)).collect();
        assert_eq!(got, [("OpenSubsonic", true, MarkGlyph::Subsonic), ("Jellyfin", true, MarkGlyph::Jellyfin), ("a.new", false, MarkGlyph::None), ("b.off", false, MarkGlyph::None)], "only providers not on");
        let acts: Vec<_> = rows.iter().map(|r| PluginAct::of(&r.name)).collect();
        assert_eq!(acts, [Some(PluginAct::Choose(ServerKind::Subsonic)), Some(PluginAct::Choose(ServerKind::Jellyfin)), Some(PluginAct::OfferPage("a.new".into())), Some(PluginAct::TurnOn("b.off".into()))]);
    }

    /// The welcome offers nori's own kind and every provider a repo offers that isn't on, each named as it is.
    #[test]
    fn the_welcome_offers_every_source() {
        let installed = PluginCard { enabled: false, ..plugin_card("b.off", Vec::new()) };
        let plugged = offering(vec![provider_offer("a.new"), provider_offer("b.off"), offer("d.sound", &official(), OfferState::New)], vec![installed]);
        let choices = welcome_choices(&plugged, &Kinds::builtin());
        let sources: Vec<_> = choices.library.into_iter().chain(choices.more).collect();
        let offered = |id: &str| WelcomeSource::Offered { plugin: id.into() };
        assert_eq!(sources, [WelcomeSource::Kind { kind: ServerKind::Subsonic }, WelcomeSource::Kind { kind: ServerKind::Jellyfin }, offered("a.new"), offered("b.off")], "no sound plugin");
        let rows: Vec<(String, MarkGlyph, i32)> = sources.iter().zip([SourceMark::Pick(true), SourceMark::Pick(false), SourceMark::Installing, SourceMark::Pick(false)]).map(|(s, m)| source_row(&plugged, &Kinds::builtin(), s, m)).map(|r| (r.title.to_string(), r.glyph, r.mark)).collect();
        assert_eq!(rows, [("Navidrome".into(), MarkGlyph::Subsonic, 1), ("Jellyfin".into(), MarkGlyph::Jellyfin, 0), ("a.new".into(), MarkGlyph::None, 2), ("b.off".into(), MarkGlyph::None, 0)]);
    }

    /// An active plugin's provider is chosen as its kind, in ink.
    #[test]
    fn an_active_provider_chooses_its_kind() {
        let dir = nori_testdir::TempDir::new("desktop-providers");
        let host = nori_plugins::open(dir.path().join("plugins"), nori_core::settings_store::Settings::new(), std::sync::Arc::new(nori_host::desktop::Watched::default()));
        let id = host.install_from(nori_plugins::testing::fixture("").to_string_lossy().into_owned()).unwrap();
        host.turn(id.clone(), true);
        let rows = provider_choices(&Plugged::default(), &Kinds::with_plugins(host));
        assert_eq!((rows.len(), rows[2].enabled, rows[2].glyph), (3, true, MarkGlyph::None));
        assert_eq!(PluginAct::of(&rows[2].name), Some(PluginAct::Choose(ServerKind::Plugin { id })));
    }

    /// Repos that can't be read, or not read yet, leave the providers there are.
    #[test]
    fn providers_show_without_the_repos() {
        let failed = Plugged { shelf: Shelf::Read(Offers { offers: Vec::new(), failed: vec![nori_plugins::RepoFailure { repo: official(), problem: nori_plugins::RepoProblem::Unreachable }] }), ..Default::default() };
        for p in [failed, Plugged { shelf: Shelf::Asking(Vec::new()), ..Default::default() }] {
            assert_eq!(provider_choices(&p, &Kinds::builtin()).iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["OpenSubsonic", "Jellyfin"]);
        }
    }

    /// The first screen's tiles are asked for, and only while it shows.
    #[test]
    fn the_first_screen_wants_its_offers_tiles() {
        let mut p = offering(vec![provider_offer("a.new")], Vec::new());
        assert!(p.icons_wanted().is_empty());
        p.choosing = true;
        assert_eq!(p.icons_wanted().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["a.new"]);
    }

    /// The first screen's row names parse back to what they do.
    #[test]
    fn provider_acts_round_trip() {
        for act in [PluginAct::Choose(ServerKind::Subsonic), PluginAct::Choose(ServerKind::Jellyfin), PluginAct::Choose(ServerKind::Plugin { id: "a.b".into() }), PluginAct::TurnOn("a.b".into()), PluginAct::OfferPage("a.b".into()), PluginAct::Sheet, PluginAct::ChooseAgain, PluginAct::AddSigningIn, PluginAct::AddAsGuest] {
            assert_eq!(PluginAct::of(&act.name()), Some(act));
        }
    }

    /// A profile's mark is who signs in, else its name; a plugin's tile or a built-in source's glyph
    /// when its icon is its provider's; else its face.
    #[test]
    fn a_profile_mark_is_its_user_its_plugin_or_its_face() {
        let mut p = Plugged::default();
        p.icons.read.insert("a.one".into(), None);
        let server = |user: &str, icon| SavedServer { user: user.into(), icon, ..Default::default() };
        let plugin = |icon| SavedServer { user: "zoe".into(), kind: ServerKind::Plugin { id: "a.one".into() }, icon, ..Default::default() };
        let profiles = [
            server("admin", ProfileIcon::Letter),
            server("", ProfileIcon::Letter),
            server("admin", ProfileIcon::Provider),
            SavedServer { kind: ServerKind::Jellyfin, ..server("ada", ProfileIcon::Provider) },
            server("admin", ProfileIcon::Sing),
            plugin(ProfileIcon::Letter),
            plugin(ProfileIcon::Provider),
            plugin(ProfileIcon::Think),
        ];
        let marks: Vec<(String, MarkGlyph)> = profiles.iter().map(|sv| profile_mark(&p, sv, "home")).map(|m| (m.letter.into(), m.glyph)).collect();
        let want = [("A", MarkGlyph::None), ("H", MarkGlyph::None), ("", MarkGlyph::Subsonic), ("", MarkGlyph::Jellyfin), ("", MarkGlyph::Sing), ("Z", MarkGlyph::None), ("H", MarkGlyph::None), ("", MarkGlyph::Think)];
        assert_eq!(marks, want.map(|(l, g)| (l.to_string(), g)), "the plugin's tile has its own letter without an icon");
    }

    /// The menu keeps the saved order whichever profile is in use.
    #[test]
    fn the_profiles_menu_keeps_the_saved_order() {
        let sv = |id: &str| SavedServer { id: id.into(), name: id.to_uppercase(), url: format!("http://{id}"), ..Default::default() };
        let prefs = StoredPrefs { servers: vec![sv("a"), sv("b"), sv("c")], active_server_id: "b".into(), ..Default::default() };
        let items = profile_items(&Plugged::default(), &prefs, &Kinds::builtin(), &[], &["b".into()]);
        let lines: Vec<(String, bool)> = items.iter().map(|i| (i.title.to_string(), i.on)).collect();
        assert_eq!(lines, [("A".into(), false), ("B".into(), true), ("C".into(), false)]);
        assert_eq!(items.iter().map(|i| i.detail == "Signed out").collect::<Vec<_>>(), [false, true, false], "the server that refuses its login says so");
    }

    /// The picker offers every icon in its order, each as the circle would show it, the provider's named for it,
    /// and points at the one shown.
    #[test]
    fn the_icon_picker_shows_each_icon_and_the_one_shown() {
        let sv = SavedServer { user: "zoe".into(), icon: ProfileIcon::Satisfied, ..Default::default() };
        let picker = icon_picker(&Plugged::default(), &sv, "home", "OpenSubsonic");
        let choices: Vec<IconChoice> = slint::Model::iter(&picker.choices).collect();
        let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Letter", "OpenSubsonic", "Singing", "Surprised", "Talking", "Looking up", "Smiling", "Thinking"]);
        let glyphs: Vec<MarkGlyph> = choices.iter().map(|c| c.mark.glyph).collect();
        let faces = [MarkGlyph::Sing, MarkGlyph::Surprise, MarkGlyph::Talking, MarkGlyph::LookUp, MarkGlyph::Satisfied, MarkGlyph::Think];
        assert_eq!(glyphs, [[MarkGlyph::None, MarkGlyph::Subsonic].as_slice(), &faces].concat());
        assert_eq!((choices[0].mark.letter.as_str(), picker.chosen), ("Z", 6));
    }

    /// A profile with a picture shows it where its letter would be, so that choice is named for the picture.
    #[test]
    fn the_icon_picker_names_a_picture_for_what_it_is() {
        let sv = SavedServer { user: "zoe".into(), picture: Some("https://example.com/zoe.jpg".into()), ..Default::default() };
        let picker = icon_picker(&Plugged::default(), &sv, "home", "YouTube Music");
        assert_eq!(slint::Model::row_data(&picker.choices, 0).map(|c| c.name.to_string()).as_deref(), Some("Picture"));
    }

    /// A tile is empty until the icon is heard of, then the icon, or the letter for a plugin with none;
    /// icons are asked for what shows, once per address.
    #[test]
    fn a_tile_waits_for_its_icon() {
        let official = official();
        let mut p = Plugged { cards: vec![plugin_card("a.one", Vec::new())], ..Default::default() };
        assert_eq!(p.tile("a.one", "one").1, "");
        p.icons.read.insert("a.one".into(), None);
        assert_eq!(p.tile("a.one", "one").1, "O");
        let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::new(2, 2));
        p.icons.read.insert("a.one".into(), Some(image));
        let (icon, letter) = p.tile("a.one", "one");
        assert_eq!((icon.size().width, letter.as_str()), (2, ""));

        assert_eq!(p.icons_wanted().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["a.one"]);
        assert!(p.icons_wanted().is_empty(), "asked once");
        p.shelf = read(vec![offer("a.one", &official, OfferState::Installed), offer("b.new", &official, OfferState::New)]);
        let wanted = p.icons_wanted();
        assert_eq!(wanted.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["a.one"], "the offer's address; the list doesn't show what is only offered");
        p.stack = vec![PluginPage::Browser];
        assert_eq!(p.icons_wanted().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["b.new"]);
    }

    /// A level says its value with its digits and unit, a hint is the quiet line, and a link opens its page.
    #[test]
    fn a_plugin_row_says_its_hint_unit_and_link() {
        let row = |kind, value, hint: Option<&str>, unit: Option<&str>, url: Option<&str>| PluginRow {
            id: "r".into(),
            kind,
            label: "Gain".into(),
            options: Vec::new(),
            min: Some(0.0),
            max: Some(10.0),
            step: None,
            value,
            hint: hint.map(Into::into),
            unit: unit.map(Into::into),
            decimals: 2,
            url: url.map(Into::into),
            page: None,
            glyph: None,
        };
        let level = plugin_row("p", &row(RowKind::Level, Some(Value::Level(1.5)), Some("Before the limiter"), Some("dB"), None), false, Opens::Settings);
        assert_eq!((level.title.as_str(), level.button.as_str(), level.detail.as_str()), ("Gain", "1.50 dB", "Before the limiter"));
        let status = plugin_row("p", &row(RowKind::Status, Some(Value::Text("Fine".into())), Some("Checked hourly"), None, None), false, Opens::Settings);
        assert_eq!(status.detail, "Fine · Checked hourly");
        let meter = plugin_row("p", &row(RowKind::Meter, Some(Value::Level(8.0)), None, Some("%"), None), false, Opens::Settings);
        assert_eq!(meter.detail, "8.00 %");
        let link = plugin_row("p", &row(RowKind::Link, None, None, None, Some("https://x.example/help")), false, Opens::Settings);
        assert_eq!((link.kind, PluginAct::of(&link.name)), (LINK, Some(PluginAct::Open("https://x.example/help".into()))));
    }

    /// A controlled device's card heads the devices panel, as Android's: its name over its batteries, its
    /// noise modes as chips (named so they parse back to the device) and a way on to its settings, which
    /// its dialog shows under its name.
    #[test]
    fn a_controlled_device_has_its_battery_noise_and_settings_in_its_dialog() {
        use nori_plugins::{Battery, Noise};
        use slint::Model;
        let card = |id: &str| PluginCard { id: id.into(), version: "1.0.0".into(), name: id.into(), about: None, enabled: true, repo: None, held: false, stopped: None, points: Vec::new(), overrides: Vec::new(), net: Vec::new(), server: false, any_host: None, lan: false, pipes: Vec::new(), pipes_asked: Vec::new(), package_id: None, bluetooth: true, usb: false, permissions: Vec::new(), hooks: Vec::new(), wakes: Vec::new(), commands: Vec::new(), cache_bytes: 0, asset_bytes: 0, rows: vec![PluginRow { id: "wear".into(), kind: RowKind::Switch, label: "Wear detection".into(), options: Vec::new(), min: None, max: None, step: None, value: Some(Value::Switch(true)), hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None }] };
        let d = ControlledDevice { id: "AA".into(), name: "WH-1000XM5".into(), battery: Battery { single: Some(80), ..Default::default() }, level: Some(80), noise: Some(Noise::Canceling), noise_modes: vec![Noise::Off, Noise::Canceling], noise_cycle: vec![Noise::Off, Noise::Canceling], card: card("dev.sony") };
        let on = PluginRow { id: "on".into(), label: "Touch".into(), kind: RowKind::Switch, ..row_blank() };
        let d = ControlledDevice { card: PluginCard { rows: vec![on], ..d.card.clone() }, ..d };
        let controlled = std::slice::from_ref(&d);

        assert!(panel_groups(&[card(&d.card.id), card("dev.other")], controlled, &HashSet::new()).iter().all(|(title, _)| title == "dev.other"), "its plugin's rows wait in its dialog");

        let mut p = Plugged { controlled: controlled.to_vec(), ..Default::default() };
        p.dialog_act(PluginAct::DeviceOpen("gone".into()));
        assert_eq!(p.dialog, None, "the device gone, no dialog");
        p.dialog_act(PluginAct::DeviceOpen("AA".into()));
        let shown = dialog_shown(&p, &Default::default(), &Default::default(), Today { month: 10, day: 19, southern: false }).unwrap();
        assert_eq!((shown.title.as_str(), shown.back), ("WH-1000XM5", false));
        let page: Vec<_> = shown.rows.iter().map(|r| (r.kind, r.detail.to_string(), r.name.to_string())).collect();
        assert_eq!(page[..2].iter().map(|r| (r.0, r.1.as_str())).collect::<Vec<_>>(), [(INFO, "80%"), (SEGMENTS, "")], "the title names it: its batteries alone, then the chips");
        assert_eq!(page[2..].iter().map(|r| (r.0, r.2.as_str())).collect::<Vec<_>>(), [(HEADING, ""), (TOGGLE, "plugin-row:dev.sony:on")]);
    }

    /// A plugin's segments are chips, as Android's; its choice is the popover's.
    #[test]
    fn a_plugins_segments_are_chips_and_its_choice_a_popover() {
        let r = |kind| PluginRow { id: "mode".into(), label: "Mode".into(), kind, options: vec!["A".into(), "B".into()], value: Some(Value::Choice(1)), ..row_blank() };
        let kinds: Vec<(i32, Option<i32>)> = [RowKind::Segments, RowKind::Choice].into_iter().map(|k| plugin_row("p", &r(k), false, Opens::Settings)).map(|row| (row.kind, row.chosen)).collect();
        assert_eq!(kinds, [(SEGMENTS, Some(1)), (CHOICE, Some(1))]);
    }

    /// A flags row is one row of chips under its label, as Android's, each lit while on and storing the bits
    /// with it switched.
    #[test]
    fn a_plugins_flags_are_chips() {
        let r = PluginRow { id: "cycle".into(), label: "Cycle".into(), kind: RowKind::Flags, options: vec!["A".into(), "B".into()], value: Some(Value::Flags(0b01)), ..row_blank() };
        let row = plugin_row("p", &r, false, Opens::Settings);
        assert_eq!((row.kind, row.title.as_str(), row.lit.as_slice()), (FLAGS, "Cycle", [true, false].as_slice()));
        let sends: Vec<_> = row.options.iter().map(|o| (o.0.as_str(), PluginAct::of(&o.1))).collect();
        assert_eq!(sends, [("A", Some(PluginAct::Flags("p".into(), "cycle".into(), 0b00))), ("B", Some(PluginAct::Flags("p".into(), "cycle".into(), 0b11)))]);
    }

    fn row_blank() -> PluginRow {
        PluginRow { id: String::new(), label: String::new(), kind: RowKind::Note, options: Vec::new(), value: None, hint: None, min: None, max: None, step: None, decimals: 0, unit: None, url: None, page: None, glyph: None }
    }
}
