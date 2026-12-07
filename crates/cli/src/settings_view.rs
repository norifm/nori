//! The settings page (one scrolling page of groups, sections and rows) and the equalizer's rows. The
//! pages, their rows and values are the core's (`settings_pages`, terminal client); this words and
//! draws them. Rows send back a setting name and value (`setting_set`) or a level edit (`edit_level`).

use crate::i18n_gen::{tr, tr_plural};
use crate::text;
use nori_core::settings::{season_follow_value, EqLevel, EqMode, HomeEdit, HomeKind, HomeSize, LibrarySection, ProfileIcon, ProfilePlace, SavedServer, SoundBand, StoredPrefs, ThemeSeason, EQ_RANGES};
use nori_core::settings_model::{self, BeatModel, EqStatus, KeyAction, LyricsSource, SettingKind, SettingsState};
use nori_core::settings_pages::{self, PageFacts, RowItem, SectionId, SettingsAction, SettingsClient, SettingsLink, SettingsNote, SettingsPage, SettingsPart};
use nori_core::numbers::{self, POINT};
use nori_core::providers::Kinds;
use nori_core::MusicFolder;
use std::collections::{HashMap, HashSet};

use nori_plugins::{AssetLine, AssetState, Category, ControlledDevice, Offer, OfferState, Offers, PluginCard, PluginRow, ReadmeBlock, Repo, RowKind, Value};

use crate::app::{Cmd, Overlay, PluginCmd, Sel, SoundToolCmd, Target, View};
use crate::art::Day;

/// A group of the page: the terminal's own, one of the core's pages, the plugins, About, or the way to the
/// Support page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gid {
    Own,
    Core(SettingsPage),
    Plugins,
    About,
    Support,
}

/// What opening a row does.
pub enum Opened {
    Cmds(Vec<Cmd>),
    Overlay(Overlay),
    View(View),
    /// A terminal-only switch (never `Switch::Setting`).
    Own(Switch),
    /// One of the plugin pages.
    Plugins(PluginPage),
    Login,
}

/// What a toggle row switches: a core setting by name, or a terminal-only switch.
#[derive(Debug, Clone, PartialEq)]
pub enum Switch {
    Setting(String),
    /// A setting and the value switching the row stores.
    Stores(String, String),
    Mouse,
    Images,
    /// The terminal's own background instead of the season's page.
    Transparent,
    /// A plugin's switch row.
    Plugin { plugin: String, row: String },
    /// A plugin itself, on its page.
    Turn(String),
    /// Keeps a plugin at its version: no automatic updates.
    Hold(String),
    /// Every plugin off (the `pluginsOff` setting), the plugins read again after.
    AllOff,
}

/// A settings group: a headed part of the page, and what it holds in a few words.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: Gid,
    pub title: &'static str,
    pub summary: &'static str,
}

/// The groups in page order: the core's pages in its order, the terminal's own after the look, Support last
/// (only in a build with a support service, `groups`).
macro_rules! settings_groups {
    ($(($id:expr, tr($title:literal), tr($summary:literal))),* $(,)?) => {
        pub const GROUPS: [Group; 11] = [
            $(Group { id: $id, title: $title, summary: $summary }),*
        ];

        fn localized_groups() -> &'static [Group; 11] {
            use std::sync::OnceLock;

            static ES: OnceLock<[Group; 11]> = OnceLock::new();
            static PL: OnceLock<[Group; 11]> = OnceLock::new();
            let groups = match crate::i18n_gen::language() {
                "es" => &ES,
                "pl" => &PL,
                _ => return &GROUPS,
            };
            groups.get_or_init(|| [$(Group { id: $id, title: tr($title), summary: tr($summary) }),*])
        }
    };
}

settings_groups! {
    (Gid::Core(SettingsPage::Servers), tr("Profiles"), tr("Accounts and music folder")),
    (Gid::Core(SettingsPage::Playing), tr("Playback"), tr("Crossfade, AutoMix, queue")),
    (Gid::Core(SettingsPage::Sound), tr("Sound"), tr("Equalizer, volume, output")),
    (Gid::Core(SettingsPage::Look), tr("Appearance"), tr("Theme, colors, size")),
    (Gid::Own, tr("Terminal"), tr("Mouse, covers, output device")),
    (Gid::Core(SettingsPage::Lyrics), tr("Lyrics"), tr("Display and sources")),
    (Gid::Core(SettingsPage::Library), tr("Library"), tr("Lists, search, history")),
    (Gid::Core(SettingsPage::Data), tr("Downloads and storage"), tr("Quality, downloads, space")),
    (Gid::Plugins, tr("Plugins"), tr("Installed plugins and their settings")),
    (Gid::About, tr("About"), tr("Version, licenses")),
    (Gid::Support, tr("Support nori"), tr("")),
}

/// The groups this build shows: Support only with a support service.
pub fn groups() -> impl Iterator<Item = &'static Group> {
    let supported = nori_core::support::support_service().is_some();
    localized_groups().iter().filter(move |g| supported || g.id != Gid::Support)
}

/// What a link or button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Equalizer,
    Downloads,
    /// The login, for another server.
    AddServer,
    Chore(Chore),
    /// Asks for a plugin's file or folder to install.
    InstallPlugin,
    /// A plugin's action row.
    PluginAction { plugin: String, row: String },
    /// Asks the repos what they offer.
    LookForPlugins,
    /// One of the plugin pages.
    Page(PluginPage),
    /// Installs version `version` (newest first) of the offer at place `offer` in those last read.
    GetPlugin { offer: u32, version: u32 },
    /// Asks for a repo's address to add.
    AddRepo,
    /// Lets a plugin fetch its assets on mobile data.
    AllowMobileAssets(String),
    /// Asks before a plugin (its id and name) opens the pipes it asks for, these, its package being this.
    AllowPipes { plugin: String, name: String, package: nori_plugins::PackageId, pipes: Vec<nori_plugins::PipeGrant> },
    /// Turns on a plugin safe mode stopped.
    Restart(String),
    /// Asks where to save a backup, or which one to restore.
    Backup { restore: bool },
    /// Puts the song tables' columns back to what a new install shows.
    ResetColumns,
    /// Asks what Home can add: a kind, then a playlist, genre or decade.
    AddHomeSection,
    /// Takes the Home section of this kind off Home.
    HideHomeSection(HomeKind),
    CheckUpdate,
    /// The Support page.
    Support,
}

pub use nori_host::session::Chore;

/// One row of a page.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Toggle { switch: Switch, title: String, detail: String, on: bool, enabled: bool },
    /// `options` are (label, value); `shown` is the chosen label, or the raw value if none matches.
    /// `chips`: few options, all on view.
    Choice { target: Target, title: String, options: Vec<(String, String)>, shown: String, enabled: bool, chips: bool },
    /// Any of a few, all on view, those `lit` on: ← → move the cursor along them, enter switches the one
    /// it is on. `options` are (label, the value switching it stores).
    Flags { target: Target, title: String, options: Vec<(String, String)>, lit: Vec<bool> },
    /// One of the four seasons: its name, its kanji, its theme's accent in the mode the interface is in,
    /// whether it is the one worn, and whether picking it changes the setting.
    Season { value: String, name: &'static str, kanji: &'static str, accent: u32, worn: bool, picked: bool, enabled: bool },
    Note { text: String },
    /// Opens another screen, with a status at the end.
    Link { title: String, status: String, action: Act },
    /// Text with a button at the end.
    Action { title: String, detail: String, button: String, enabled: bool, action: Act },
    Info { title: String, detail: String },
    /// ← → move it by `step`.
    Slider { target: Target, label: String, value: f32, min: f32, max: f32, step: f32, centred: bool },
    /// A line of text: enter asks for a new one. A secret's is never shown.
    Text { title: String, shown: String, secret: bool, target: Target },
    /// An installed plugin: enter opens its page, ← → switch it, K J move it, d removes it.
    Plugin { id: String, title: String, detail: String, on: bool, enabled: bool },
    /// A plugin a repo offers, with where it stands: enter opens its page.
    Offer { id: String, title: String, detail: String, status: String },
    /// A line of a plugin's words, wrapped to the page. `quiet`: code, in the quiet ink.
    Prose { text: String, quiet: bool },
    /// A plugin repo; d removes one the user added.
    Repo { url: String, title: String, detail: String, removable: bool },
    /// A saved profile or a group's folder, `fold` its place in one: enter switches to it, ← → shut or open
    /// a folder; K J move it a row up or down, e renames it from `name`, i picks among its `icons` and d
    /// removes it, where it may be changed. `name`, `icons` and
    /// `scrobbling` are set when it may.
    /// `sources`: a group's items showing the member each comes from, set where it may change.
    Server { id: String, label: String, detail: String, active: bool, fold: Fold, name: Option<String>, icons: Option<Icons>, scrobbling: Option<Scrobbling>, sources: Option<bool> },
    Button { title: String, action: Act },
    /// A lyrics service in the ranked list, or a Home row shown: enter switches it (`name`), ← → move it (the
    /// setting `moves`), `key` adds or changes a service's key. `asks_key`: switching it on asks for its key.
    Ranked { name: String, moves: &'static str, id: String, title: String, detail: String, on: bool, asks_key: bool, key: KeyAction, enabled: bool },
    /// A section of Home or of the Library. Shown, ← → move it over the one `before` it or `after` it; enter
    /// opens a Home section's page and switches a Library section off. Hidden, enter or → shows it at the end.
    Placed { item: Placed, title: String, on: bool, before: Option<Placed>, after: Option<Placed>, enabled: bool },
}

/// What a [`Row::Placed`] is a place of.
#[derive(Debug, Clone, PartialEq)]
pub enum Placed {
    Home(HomeKind),
    Library(LibrarySection),
}

impl Placed {
    /// What moving this over `over` sets, when they are of one list.
    fn placed_over(&self, over: &Placed) -> Option<Cmd> {
        match (self, over) {
            (Placed::Home(kind), Placed::Home(over)) => Some(Cmd::Home(HomeEdit::Place { kind: kind.clone(), over: over.clone() })),
            (Placed::Library(section), Placed::Library(over)) => Some(Cmd::Setting("librarySectionPlace".into(), format!("{}:{}", section.name(), over.name()))),
            _ => None,
        }
    }

    /// What showing or hiding it sets.
    pub fn shown(&self, on: bool) -> Cmd {
        match self {
            Placed::Home(kind) => Cmd::Home(if on { HomeEdit::Add { kind: kind.clone() } } else { HomeEdit::Remove { kind: kind.clone() } }),
            Placed::Library(section) => Cmd::Setting(format!("librarySection:{}", section.name()), on.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub title: String,
    pub summary: String,
    pub sections: Vec<Section>,
}

/// Saved profile `id`'s icon picker: the icons it can show, then choosing a picture of its own and
/// removing the one it has.
pub fn icon_picker(id: &str, icons: &Icons) -> Overlay {
    let mut options: Vec<(String, String)> = icons.names.iter().enumerate().map(|(at, name)| (name.clone(), at.to_string())).collect();
    options.push((tr("Choose picture").into(), PICTURE_CHOOSE.into()));
    if icons.picture {
        options.push((tr("Remove picture").into(), PICTURE_REMOVE.into()));
    }
    Overlay::Picker { title: tr("Icon").into(), options, sel: Sel::on(icons.chosen.unwrap_or_default()), target: Target::ProfileIcon(id.to_string()) }
}

/// The icon picker's line choosing a picture, and the one removing it.
pub const PICTURE_CHOOSE: &str = "picture";
pub const PICTURE_REMOVE: &str = "picture-remove";

/// The icons saved profile `sv`, called `label`, can show, as its picker names them.
pub fn icons_of(sv: &SavedServer, label: &str, provider: &str) -> Icons {
    let letter = nori_core::settings::profile_letter(sv.clone(), label.to_string());
    let icons: Vec<ProfileIcon> = ProfileIcon::ALL.into_iter().chain(sv.own_picture.as_ref().map(|_| ProfileIcon::Picture)).collect();
    let names = icons.iter().map(|&icon| text::profile_icon_name(icon, provider, sv.picture.is_some(), &letter)).collect();
    Icons { names, chosen: icons.iter().position(|&i| i == sv.icon), picture: sv.own_picture.is_some() }
}

/// Saved profile `id`'s Move to group: each group it can go into, a new group with each profile it can
/// make one with (as dropping it on that profile does), then No group where it is in one; None where it
/// goes nowhere (a group).
pub fn place_menu(p: &StoredPrefs, kinds: &Kinds, id: &str) -> Option<Overlay> {
    use nori_core::providers::{profile_drop, ProfileDrop};
    let sv = p.servers.iter().find(|s| s.id == id)?;
    let places = nori_core::providers::profile_places(p.servers.clone(), id.to_string());
    let groups = places.iter().filter_map(|to| match to {
        ProfilePlace::Group { group, .. } => p.servers.iter().find(|s| &s.id == group).map(|g| (text::profile_label(g, kinds), group.clone())),
        ProfilePlace::Alone { .. } => None,
    });
    let lone = nori_core::settings::profile_group(p.servers.clone(), id.to_string()).is_none();
    let with = p.servers.iter().filter(|s| lone && profile_drop(p.servers.clone(), id.to_string(), s.id.clone()) == Some(ProfileDrop::NewGroup)).map(|s| (tr("New group with {name}").replace("{name}", &text::profile_label(s, kinds)), s.id.clone()));
    let alone = places.iter().any(|to| matches!(to, ProfilePlace::Alone { .. })).then(|| (tr("No group").to_string(), String::new()));
    let options: Vec<(String, String)> = groups.chain(with).chain(alone).collect();
    (!options.is_empty()).then(|| Overlay::Picker { title: tr("Move {name} to a group").replace("{name}", &text::profile_label(sv, kinds)), options, sel: Sel::default(), target: Target::ProfilePlace(id.to_string()) })
}

/// The profile whose rows are kept under `profile` (`server_db`), as the server list names it.
fn profile_name(p: &StoredPrefs, kinds: &Kinds, profile: &str) -> String {
    p.servers.iter().find(|sv| nori_core::settings::server_db_id(&sv.id) == profile).map_or_else(
        || tr("a removed profile").into(),
        |sv| text::profile_label(sv, kinds),
    )
}

/// Local storage use in bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Storage {
    pub stream: i64,
    pub covers: i64,
    pub lyrics: i64,
    /// Every profile's downloads: they share this computer's download folder.
    pub downloads: i64,
    pub all_download_songs: u32,
    /// Each profile with downloads (the id its rows are kept under) and what they hold.
    pub download_profiles: Vec<(String, i64)>,
    pub database: i64,
}

/// Non-setting facts shown on the page, loaded when Settings opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// Offline index counts: songs, albums, artists.
    pub indexed: (u32, u32, u32),
    pub storage: Storage,
    /// The active server's music folders.
    pub folders: Vec<MusicFolder>,
    /// Output device names.
    pub devices: Vec<String>,
    /// Changes waiting for the server, and dropped unsent.
    pub unsent: (u32, u32),
    /// What the open profile offers.
    pub rules: nori_core::browse::ProfileRules,
    /// Those the profile in use's account may act as, its own first.
    pub identities: Vec<nori_core::providers::Identity>,
    /// The groups whose folders the viewer shut on the profiles page, by id.
    pub folded: Vec<String>,
    /// What the Home sections that are a playlist are called, as this device keeps them.
    pub home_names: Vec<(HomeKind, String)>,
}

impl Facts {
    /// What Home section `kind` is called where its kind has no fixed name.
    fn home_name(&self, kind: &HomeKind) -> Option<&str> {
        self.home_names.iter().find(|(k, _)| k == kind).map(|(_, name)| name.as_str())
    }
}

/// A page line: group heading, section title or row.
pub enum Line<'a> {
    /// A group's title and what it holds.
    Group(&'a str, &'a str),
    Title(&'a str),
    Row(&'a Row),
}

#[derive(Default)]
pub struct SettingsView {
    pub row: Sel,
    /// Cached group pages; rebuilt after [`SettingsView::invalidate`].
    pages: Option<Vec<Page>>,
    pub facts: Facts,
    pub facts_asked: bool,
    /// State shown by the terminal's own rows.
    pub own: Own,
    pub alone: Alone,
}

/// Whether the page is the plugins' group on its own, opened from the first screen before any profile.
#[derive(Debug, Default, Clone, PartialEq)]
pub enum Alone {
    /// Every group, of the profile open.
    #[default]
    No,
    Plugins,
    /// From plugin `id`'s page, which a provider line offered: installed, it turns on and its form opens.
    Offer(String),
}

impl Alone {
    /// The plugin whose page the first screen opened.
    pub fn offer(&self) -> Option<&str> {
        match self {
            Alone::Offer(id) => Some(id),
            Alone::No | Alone::Plugins => None,
        }
    }
}

/// A profile's scrobbling list: its server first where it takes plays (its name, and being told them),
/// then its accounts.
#[derive(Debug, Clone, PartialEq)]
pub struct Scrobbling {
    pub itself: Option<(String, bool)>,
    pub accounts: Vec<nori_core::settings::SavedScrobbler>,
}

/// A profile row's place on the profiles page: on its own, a group's folder open or shut, or a member
/// under its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    Loose,
    Open,
    Shut,
    Member,
}

/// The icons a profile's mark can show, in the core's order then its picture where it has one, as the
/// picker names them; the one it shows (None: none of them), and whether it has a picture to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icons {
    pub names: Vec<String>,
    pub chosen: Option<usize>,
    pub picture: bool,
}

/// What the page shows beyond the settings: the terminal's own state, the kinds of profile and the
/// plugins.
#[derive(Default, Clone)]
pub struct Own {
    /// The queue session over the settings.
    pub shared: std::sync::Arc<nori_core::queue::Session>,
    pub mouse: bool,
    pub images: bool,
    /// The page is painted in the season's colors.
    pub paint: bool,
    pub protocol: String,
    pub data: String,
    /// Output device for the next start; empty for the system default.
    pub device: String,
    /// The interface is dark: the seasons show their dark colors.
    pub dark: bool,
    /// What names a plugin's kind of profile.
    pub kinds: std::sync::Arc<Kinds>,
    /// The installed plugins, as last read and as their plugins said them (`Watched::as_said`).
    pub plugins: Vec<PluginCard>,
    /// Rows that show but take no input now, by plugin and row.
    pub off: HashSet<(String, String)>,
    /// Each plugin's assets, those that have some.
    pub assets: HashMap<String, Vec<AssetLine>>,
    /// The connected devices plugins control.
    pub controlled: Vec<ControlledDevice>,
    /// The plugin repos: nori's own first.
    pub repos: Vec<Repo>,
    pub shelf: Shelf,
    /// The plugin pages open over Settings › Plugins, each with the selection to come back to.
    pub stack: Vec<(PluginPage, Sel)>,
    /// The browser's search, and the repo it is narrowed to.
    pub query: String,
    pub repo_shown: Option<String>,
    /// The category the browser shows; none for its first.
    pub category_shown: Option<Category>,
    /// What the README was last asked for ([`SettingsView::readme_wanted`]), and what came.
    pub readme_asked: Option<(String, Option<String>, Option<String>)>,
    pub readme: Vec<ReadmeBlock>,
    /// Columns a plugin's words wrap to; none before the first draw.
    pub wrap: usize,
    /// The plugin whose package is on its way for its install sheet, or whose install is: no other
    /// version is got meanwhile.
    pub getting: Option<String>,
}

impl Own {
    /// The rows of plugin `plugin` as shown: on `device`'s page, that device's.
    fn card_of(&self, plugin: &str, device: Option<&str>) -> Option<&PluginCard> {
        match device {
            Some(id) => self.controlled.iter().find(|d| d.id == id).map(|d| &d.card),
            None => self.plugins.iter().find(|c| c.id == plugin),
        }
    }

    /// What the repos offer, as last read.
    pub fn offers(&self) -> &[Offer] {
        match &self.shelf {
            Shelf::Read(o) => &o.offers,
            _ => &[],
        }
    }
}

/// A page Settings opens over its groups: one under Plugins, or Home's sections under Appearance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginPage {
    /// Which sections Home shows, in what order.
    HomeSections,
    /// One of Home's sections: its layout and size, and taking it off.
    HomeSection(HomeKind),
    /// Which sections the Library lists, in what order.
    LibrarySections,
    /// Which controls the full player has, in what order.
    PlayerControls,
    /// Which columns the song tables show, in what order.
    Columns,
    Browser,
    Repos,
    /// A plugin's page, installed or only offered, by its id.
    Plugin(String),
    /// A device a plugin controls, by its id: its controls, then its plugin's settings for it.
    Device(String),
    /// One of a plugin's own pages: the plugin, the device whose page it opened from (its rows are that
    /// device's), and the page row.
    Sub { plugin: String, device: Option<String>, page: String },
}

/// What the plugin repos offer, as far as they were asked.
#[derive(Default, Clone)]
pub enum Shelf {
    #[default]
    Unasked,
    Asking,
    Read(Offers),
}

impl SettingsView {
    pub fn invalidate(&mut self) {
        self.pages = None;
    }

    /// The facts loaded, the folders shut as they were.
    pub fn set_facts(&mut self, f: Facts) {
        self.facts = Facts { folded: std::mem::take(&mut self.facts.folded), ..f };
        self.invalidate();
    }

    /// Settings' Home sections page, as Home's Edit Home sheet shows it.
    pub fn home_sections_page(&self, prefs: &StoredPrefs) -> Page {
        let state = settings_model::state(prefs, settings_model::Output::default(), &self.own.shared.settings.model);
        Page { title: tr("Home sections").into(), summary: String::new(), sections: core_sections(SettingsPage::HomeSections, prefs, &state, &self.facts, &self.own, Day::now()) }
    }

    /// Every group's page, built if not cached.
    pub fn pages(&mut self, prefs: &StoredPrefs) -> &[Page] {
        if self.pages.is_none() {
            let state = settings_model::state(prefs, settings_model::Output::default(), &self.own.shared.settings.model);
            let today = Day::now();
            let alone = self.alone != Alone::No;
            self.pages = Some(match self.own.stack.last() {
                Some((PluginPage::HomeSections, _)) => vec![self.home_sections_page(prefs)],
                Some((PluginPage::HomeSection(kind), _)) => vec![Page { title: text::home_section(kind, self.facts.home_name(kind)), summary: String::new(), sections: home_section_page(kind, prefs) }],
                Some((PluginPage::LibrarySections, _)) => vec![Page { title: tr("Library sections").into(), summary: String::new(), sections: core_sections(SettingsPage::LibrarySections, prefs, &state, &self.facts, &self.own, today) }],
                Some((PluginPage::PlayerControls, _)) => vec![Page { title: tr("Player controls").into(), summary: String::new(), sections: core_sections(SettingsPage::PlayerControls, prefs, &state, &self.facts, &self.own, today) }],
                Some((PluginPage::Columns, _)) => vec![Page { title: tr("Columns").into(), summary: String::new(), sections: core_sections(SettingsPage::Columns, prefs, &state, &self.facts, &self.own, today) }],
                Some((PluginPage::Browser, _)) => vec![Page { title: tr("Get plugins").into(), summary: String::new(), sections: browser(&self.own) }],
                Some((PluginPage::Repos, _)) => vec![Page { title: tr("Repos").into(), summary: String::new(), sections: repos_page(&self.own) }],
                Some((PluginPage::Plugin(id), _)) => vec![plugin_page(&self.own, id)],
                Some((PluginPage::Device(id), _)) => vec![device_page(&self.own, id)],
                Some((PluginPage::Sub { plugin, device, page }, _)) => vec![sub_page(&self.own, plugin, device.as_deref(), page)],
                None => groups().filter(|g| !alone || g.id == Gid::Plugins).map(|g| page(g.id, prefs, &state, &self.facts, &self.own, today)).collect(),
            });
        }
        self.pages.as_deref().expect("made above")
    }

    /// All lines as drawn.
    pub fn lines(pages: &[Page]) -> Vec<Line<'_>> {
        let mut out = Vec::new();
        for p in pages {
            out.push(Line::Group(&p.title, &p.summary));
            for s in &p.sections {
                if !s.title.is_empty() {
                    out.push(Line::Title(&s.title));
                }
                out.extend(s.rows.iter().map(Line::Row));
            }
        }
        out
    }

    /// The selection and line count, for list navigation.
    pub fn list(&mut self) -> (&mut Sel, usize) {
        let n = self.pages.as_deref().map_or(0, |p| Self::lines(p).len());
        (&mut self.row, n)
    }

    /// Index in `groups()` of the selected line's group.
    pub fn group_at(&self) -> usize {
        let Some(pages) = self.pages.as_deref() else { return 0 };
        Self::lines(pages).iter().take(self.row.at + 1).filter(|l| matches!(l, Line::Group(..))).count().saturating_sub(1)
    }

    /// Selects a group's first row.
    pub fn jump(&mut self, group: usize) {
        let Some(pages) = self.pages.as_deref() else { return };
        let lines = Self::lines(pages);
        if let Some(at) = lines.iter().enumerate().filter(|(_, l)| matches!(l, Line::Group(..))).nth(group).map(|(i, _)| i) {
            self.row.at = at;
            self.row.top = at;
            self.skip_titles(true);
        }
    }

    /// The selected row, if a row (not a heading) is selected.
    fn selected(&self) -> Option<&Row> {
        match Self::lines(self.pages.as_deref()?).into_iter().nth(self.row.at)? {
            Line::Row(r) => Some(r),
            _ => None,
        }
    }

    /// Whether a single click activates the row rather than only selecting it.
    pub fn clicks_open(&self) -> bool {
        matches!(self.selected(), Some(Row::Toggle { .. } | Row::Button { .. } | Row::Link { .. } | Row::Action { .. } | Row::Server { .. } | Row::Ranked { .. } | Row::Placed { .. } | Row::Season { .. } | Row::Text { .. } | Row::Plugin { .. } | Row::Offer { .. }))
    }

    /// Whether a plugin page is open over the settings.
    pub fn deep(&self) -> bool {
        !self.own.stack.is_empty()
    }

    /// Opens `page` over what shows, on its first row that does something.
    pub fn enter(&mut self, page: PluginPage, prefs: &StoredPrefs) {
        self.own.stack.push((page, self.row));
        self.invalidate();
        let lines = Self::lines(self.pages(prefs));
        let first = lines.iter().position(|l| matches!(l, Line::Row(r) if open_row((*r).clone(), 0).is_some()));
        self.row = Sel::on(first.unwrap_or(0));
    }

    /// Back to what the open plugin page covers, the selection where it was; false with none open.
    pub fn leave(&mut self) -> bool {
        let Some((_, row)) = self.own.stack.pop() else { return false };
        self.row = row;
        self.invalidate();
        true
    }

    /// Closes the page of a device that went, with the pages over it; true if one was open.
    pub fn device_gone(&mut self) -> bool {
        let gone = self.own.stack.iter().position(|(p, _)| matches!(p, PluginPage::Device(id) if !self.own.controlled.iter().any(|d| d.id == *id)));
        self.close_from(gone)
    }

    /// Closes the pages of a plugin just removed.
    pub fn plugin_gone(&mut self, id: &str) {
        let first = self.own.stack.iter().position(|(p, _)| matches!(p, PluginPage::Plugin(top) | PluginPage::Sub { plugin: top, .. } if top == id));
        self.close_from(first);
    }

    /// Closes the plugin pages whose page row went, with those over them; true if one was open.
    pub fn pages_gone(&mut self) -> bool {
        let mut path = Vec::new();
        let gone = self.own.stack.iter().position(|(p, _)| match p {
            PluginPage::Sub { plugin, device, page } => {
                path.push(page.clone());
                self.own.card_of(plugin, device.as_deref()).is_none_or(|c| nori_plugins::pages_standing(&c.rows, &path) < path.len())
            }
            _ => {
                path.clear();
                false
            }
        });
        self.close_from(gone)
    }

    /// Closes the page at `at` in the stack and those over it; true if there was one.
    fn close_from(&mut self, at: Option<usize>) -> bool {
        let Some(at) = at else { return false };
        while self.own.stack.len() > at {
            self.leave();
        }
        true
    }

    /// How many pages are open over the settings.
    pub fn depth(&self) -> usize {
        self.own.stack.len()
    }

    /// Whether the browser shows.
    pub fn browsing(&self) -> bool {
        matches!(self.own.stack.last(), Some((PluginPage::Browser, _)))
    }

    /// The browser's search field, as typed so far.
    pub fn search_field(&self) -> Overlay {
        Overlay::Input { title: tr("Search plugins").into(), text: self.own.query.clone(), secret: false, target: Target::PluginSearch }
    }

    /// What the open plugin page's README has to be asked for: again when the plugin's version or the
    /// offer's address changed. None when asked already.
    pub fn readme_wanted(&mut self) -> Option<Cmd> {
        let Some((PluginPage::Plugin(id), _)) = self.own.stack.last() else { return None };
        let card = self.own.plugins.iter().find(|c| c.id == *id);
        let offer = nori_plugins::offer_of(self.own.offers(), id, card).map(|(_, o)| o.clone());
        let asked = (id.clone(), card.map(|c| c.version.clone()), offer.as_ref().and_then(|o| o.readme.clone()));
        if self.own.readme_asked.as_ref() == Some(&asked) {
            return None;
        }
        let id = id.clone();
        if self.own.readme_asked.as_ref().is_none_or(|a| a.0 != id) {
            self.own.readme.clear();
            self.invalidate();
        }
        self.own.readme_asked = Some(asked);
        Some(Cmd::Plugin(PluginCmd::Readme(id, offer.map(Box::new))))
    }

    /// The package asked for came, or was refused, or its install ended: a version may be got again.
    pub fn got(&mut self) {
        self.own.getting = None;
        self.invalidate();
    }

    /// Plugin `id`'s README came; the page may have moved on.
    pub fn readme_came(&mut self, id: &str, blocks: Vec<ReadmeBlock>) {
        if self.own.readme_asked.as_ref().is_some_and(|a| a.0 == id) {
            self.own.readme = blocks;
            self.invalidate();
        }
    }

    /// The keys the selection takes, for the foot of the screen.
    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        use crate::text::hints as h;
        match (self.own.stack.last(), self.selected()) {
            (_, Some(Row::Plugin { .. })) => h::PLUGIN_ROW,
            (_, Some(Row::Flags { .. })) => h::FLAGS_ROW,
            (_, Some(Row::Server { name: Some(_), fold: Fold::Open | Fold::Shut, .. })) => h::GROUP_ROW,
            (_, Some(Row::Server { name: Some(_), .. })) => h::PROFILE_ROW,
            (Some((PluginPage::Browser, _)), _) => h::PLUGIN_BROWSER,
            (Some((PluginPage::Plugin(_), _)), _) => h::PLUGIN_PAGE,
            (Some((PluginPage::Device(_) | PluginPage::Sub { .. }, _)), _) => h::DEVICE_PAGE,
            (Some((PluginPage::HomeSections, _)), Some(Row::Placed { on: true, .. })) => h::HOME_SECTION_ROW,
            (Some((PluginPage::HomeSections | PluginPage::LibrarySections | PluginPage::PlayerControls | PluginPage::Columns, _)), _) => h::ORDERED,
            (Some(_), _) => h::PLUGIN_REPOS,
            (None, _) => h::SETTINGS,
        }
    }

    /// Enter on the selection.
    pub fn open(&self) -> Option<Opened> {
        open_row(self.selected()?.clone(), self.row.across())
    }

    /// ← or → on the selection: previous or next option, off or on, a slider step; a folder shut or opened.
    pub fn step(&mut self, up: bool) -> Vec<Cmd> {
        if let Some(Row::Server { id, fold: Fold::Open | Fold::Shut, .. }) = self.selected() {
            let id = id.clone();
            let folded = &mut self.facts.folded;
            match (folded.iter().position(|f| *f == id), up) {
                (Some(at), true) => drop(folded.remove(at)),
                (None, false) => folded.push(id),
                _ => {}
            }
            self.invalidate();
            return Vec::new();
        }
        self.selected().cloned().map_or_else(Vec::new, |row| step_row(row, up, &mut self.row))
    }

    /// d on a Home section: takes it off Home.
    pub fn hide_here(&self) -> Option<Cmd> {
        match self.selected() {
            Some(Row::Placed { item: Placed::Home(kind), on: true, enabled: true, .. }) => Some(Cmd::Home(HomeEdit::Remove { kind: kind.clone() })),
            _ => None,
        }
    }

    /// Closes the page of a Home section that is no longer one.
    pub fn home_section_gone(&mut self, p: &StoredPrefs) {
        let Some((PluginPage::HomeSection(kind), _)) = self.own.stack.last() else { return };
        if !nori_core::settings::home_sections_in(p, &p.active_server_id).iter().any(|s| s.kind == *kind) {
            self.leave();
        }
    }

    /// The selected lyrics service's key, to add or change, or the selected profile's or repo's new name.
    pub fn key(&self) -> Option<Overlay> {
        match self.selected()? {
            Row::Server { id, name: Some(name), .. } => Some(Overlay::Input { title: tr("Rename profile").into(), text: name.clone(), secret: false, target: Target::ProfileName(id.clone()) }),
            Row::Repo { url, title, removable: true, .. } => Some(Overlay::Input { title: tr("Rename repo").into(), text: title.clone(), secret: false, target: Target::RepoName(url.clone()) }),
            Row::Ranked { id, title, enabled: true, key: KeyAction::Add | KeyAction::Change, .. } => match key_input(id, title) {
                Opened::Overlay(o) => Some(o),
                _ => None,
            },
            _ => None,
        }
    }

    /// The plugin selected in a list, or whose page shows, if installed.
    fn plugin_here(&self) -> Option<&PluginCard> {
        let id = match (self.selected(), self.own.stack.last()) {
            (Some(Row::Plugin { id, .. }), _) | (_, Some((PluginPage::Plugin(id), _))) => id,
            _ => return None,
        };
        self.own.plugins.iter().find(|c| c.id == *id)
    }

    /// K or J on a profile: where it goes a row up or down (`profile_moved_by`), in a folder or the list.
    pub fn profile_step(&self, p: &StoredPrefs, up: bool) -> Option<(String, ProfilePlace)> {
        let Some(Row::Server { id, name: Some(_), .. }) = self.selected() else { return None };
        nori_core::providers::profile_moved_by(&p.servers, &self.facts.folded, id, if up { -1 } else { 1 }).map(|to| (id.clone(), to))
    }

    /// K or J on a plugin: one place up or down, where it can go.
    pub fn move_here(&self, up: bool) -> Option<Cmd> {
        self.plugin_move(up)
    }

    /// K or J on a plugin: moves it up or down the order.
    fn plugin_move(&self, up: bool) -> Option<Cmd> {
        let c = self.plugin_here()?;
        let index = self.own.plugins.iter().position(|o| o.id == c.id)? as u32;
        let to = if up { index.checked_sub(1)? } else { Some(index + 1).filter(|to| (*to as usize) < self.own.plugins.len())? };
        Some(Cmd::Plugin(PluginCmd::Place(c.id.clone(), to)))
    }

    /// Asks before removing plugin `c`.
    fn remove_sheet(c: &PluginCard) -> Overlay {
        Overlay::Confirm { scroll: 0, link: None, title: text::remove_asked(&c.name), lines: vec![tr("Its settings go with it.").into()], yes: tr("Remove").into(), cmd: Box::new(Cmd::Plugin(PluginCmd::Uninstall(c.id.clone()))) }
    }

    /// d on a plugin, a repo the user added, or a profile or a group that may be changed: asks before
    /// removing it. A group's members stay profiles of their own.
    pub fn remove_key(&self) -> Option<Overlay> {
        let ask = |title: &str, line: String, cmd: Cmd| Overlay::Confirm { scroll: 0, link: None, title: text::remove_asked(title), lines: vec![line], yes: tr("Remove").into(), cmd: Box::new(cmd) };
        match self.selected() {
            Some(Row::Repo { url, title, removable: true, .. }) => Some(ask(title, url.clone(), Cmd::Plugin(PluginCmd::RemoveRepo(url.clone())))),
            Some(Row::Server { id, label, name: Some(_), .. }) => Some(ask(label, tr("What nori keeps for it on this computer goes with it.").into(), Cmd::RemoveProfile(id.clone()))),
            _ => self.plugin_here().map(Self::remove_sheet),
        }
    }

    /// m on a plugin: moving and removing it.
    /// i on a profile or a group that may be changed: the icons its mark can show, the one it shows picked,
    /// then choosing a picture of its own, and removing the one it has.
    pub fn icon_menu(&self) -> Option<Overlay> {
        let Some(Row::Server { id, icons: Some(icons), .. }) = self.selected() else { return None };
        Some(icon_picker(id, icons))
    }

    /// a on a profile: where it can go ([`place_menu`]).
    pub fn place_here(&self, p: &StoredPrefs) -> Option<Overlay> {
        let Some(Row::Server { id, name: Some(_), .. }) = self.selected() else { return None };
        place_menu(p, &self.own.kinds, id)
    }

    /// The selected profile's menu: its Edit form, then its scrobbling list: its server first, where it takes
    /// plays, then its accounts; picking one switches it, then each account removes one, then adding one.
    pub fn scrobbling_menu(&self) -> Option<Overlay> {
        let Some(Row::Server { id, label, scrobbling: Some(Scrobbling { itself, accounts }), .. }) = self.selected() else { return None };
        let switch = |on: bool| if on { "off" } else { "on" };
        let mut options: Vec<(String, String)> = vec![(tr("Edit").to_string(), "edit".to_string())];
        options.extend(itself.iter().map(|(name, on)| (text::scrobbler_itself_line(name, *on), format!("{}:", switch(*on)))));
        options.extend(accounts.iter().map(|a| (text::scrobbler_line(a), format!("{}:{}", switch(a.on), a.id))));
        options.extend(accounts.iter().map(|a| (tr("Remove {name}").replace("{name}", &(text::scrobbler_name(a)).to_string()), format!("remove:{}", a.id))));
        options.push((tr("Add scrobbler").to_string(), "add".to_string()));
        Some(Overlay::Picker { title: label.clone(), options, sel: Sel::default(), target: Target::Scrobbling(id.clone()) })
    }

    /// The selected group's menu: whether its items show the member each comes from, picking it switching it.
    pub fn group_menu(&self) -> Option<Overlay> {
        let Some(Row::Server { id, label, sources: Some(on), .. }) = self.selected() else { return None };
        let options = vec![(text::sources_line(*on), if *on { "off" } else { "on" }.to_string())];
        Some(Overlay::Picker { title: label.clone(), options, sel: Sel::default(), target: Target::Sources(id.clone()) })
    }

    pub fn plugin_menu(&self) -> Option<Overlay> {
        let c = self.plugin_here()?;
        let can = |up| self.plugin_move(up).is_some();
        let lines = [(can(true), tr("Move up"), "up"), (can(false), tr("Move down"), "down"), (true, tr("Remove"), "remove")];
        let options = lines.into_iter().filter(|l| l.0).map(|(_, label, value)| (label.to_string(), value.to_string())).collect();
        Some(Overlay::Picker { title: c.name.clone(), options, sel: Sel::default(), target: Target::PluginMenu })
    }

    /// A line of the plugin's menu picked.
    pub fn plugin_menu_picked(&self, value: &str) -> (Option<Overlay>, Option<Cmd>) {
        match value {
            "remove" => (self.plugin_here().map(Self::remove_sheet), None),
            _ => (None, self.plugin_move(value == "up")),
        }
    }

    /// Moves the selection off a heading onto a row, preferring direction `down`.
    pub fn skip_titles(&mut self, down: bool) {
        let Some(pages) = &self.pages else { return };
        self.row.at = past_titles(&Self::lines(pages), self.row.at, down);
    }
}

/// Line `at` of `lines`, or the next one going `down` (up) that is a row, not a heading.
pub fn past_titles(lines: &[Line], mut at: usize, down: bool) -> usize {
    let title = |i: usize| matches!(lines.get(i), Some(Line::Title(_) | Line::Group(..)));
    while title(at) && at + 1 < lines.len() && down {
        at += 1;
    }
    while title(at) && at > 0 && !down {
        at -= 1;
    }
    // Stuck on a heading at an end: go the other way.
    while title(at) && at + 1 < lines.len() {
        at += 1;
    }
    at
}

/// Slider step: 0.5 for wide (dB) ranges, else a fortieth of the range.
pub fn slider_step(min: f32, max: f32) -> f32 {
    let span = max - min;
    if span >= 8.0 {
        0.5
    } else {
        (span / 40.0).max(0.01)
    }
}

// ---- the pages ----

/// The page of Home section `kind` of the open profile: its layout and size, and taking it off.
fn home_section_page(kind: &HomeKind, p: &StoredPrefs) -> Vec<Section> {
    let Some(now) = nori_core::settings::home_sections_in(p, &p.active_server_id).into_iter().find(|s| s.kind == *kind) else { return Vec::new() };
    let layouts = nori_core::settings::home_layouts(kind.clone());
    let layout = Row::Choice {
        target: Target::HomeLayout(kind.clone()),
        title: tr("Layout").into(),
        options: layouts.iter().enumerate().map(|(i, l)| (text::home_layout(*l).to_string(), i.to_string())).collect(),
        shown: text::home_layout(now.layout).into(),
        enabled: layouts.len() > 1,
        chips: true,
    };
    let size = Row::Choice {
        target: Target::HomeSize(kind.clone()),
        title: tr("Size").into(),
        options: HomeSize::ALL.iter().enumerate().map(|(i, s)| (nori_core::settings::home_size_count(*s).to_string(), i.to_string())).collect(),
        shown: nori_core::settings::home_size_count(now.size).to_string(),
        enabled: true,
        chips: true,
    };
    vec![section("", vec![layout, size]), section("", vec![Row::Button { title: tr("Hide section").into(), action: Act::HideHomeSection(kind.clone()) }])]
}

/// The core's page facts from the terminal's.
fn page_facts(f: &Facts) -> PageFacts {
    PageFacts {
        parts: f.rules.settings.clone(),
        folders: f.folders.iter().map(|m| m.id.clone()).collect(),
        indexed_songs: f.indexed.0,
        stream_bytes: f.storage.stream,
        cover_bytes: f.storage.covers,
        lyrics_bytes: f.storage.lyrics,
        unsent_waiting: f.unsent.0,
        unsent_dropped: f.unsent.1,
        store: nori_host::store_build(),
        library_sections: f.rules.sections.clone(),
        ..PageFacts::default()
    }
}

/// One group's page, the season's rows as on `today`.
pub fn page(id: Gid, p: &StoredPrefs, s: &SettingsState, f: &Facts, own: &Own, today: Day) -> Page {
    let title = localized_groups().iter().find(|g| g.id == id).map_or("", |g| g.title).to_string();
    let sections = match id {
        Gid::Own if !f.rules.settings.contains(&SettingsPart::Look) => Vec::new(),
        Gid::Own => own_page(own, f),
        Gid::Plugins if !f.rules.settings.contains(&SettingsPart::Look) => Vec::new(),
        Gid::Plugins => plugins_page(own, p.plugins_off),
        Gid::About if !f.rules.settings.contains(&SettingsPart::About) => Vec::new(),
        Gid::About => about(own),
        Gid::Support => vec![section("", vec![Row::Link { title: tr("Support nori").into(), status: String::new(), action: Act::Support }])],
        Gid::Core(page) => core_sections(page, p, s, f, own, today),
    };
    let summary = localized_groups().iter().find(|g| g.id == id).map_or("", |g| g.summary).to_string();
    Page { title, summary, sections }
}

/// Core page `page`'s sections as the terminal draws them.
fn core_sections(page: SettingsPage, p: &StoredPrefs, s: &SettingsState, f: &Facts, own: &Own, today: Day) -> Vec<Section> {
    let facts = page_facts(f);
    let mut sections = Vec::new();
    for sec in settings_pages::page(page, SettingsClient::Terminal, p, s, &facts) {
        let mut rows = Vec::new();
        for r in sec.rows.into_iter().filter(|r| r.shown) {
            // The seasons stand above their section, under a title of their own.
            if let Some(seasons) = season_rows(&r, p, own.dark, today) {
                sections.push(section(tr("Season"), seasons));
                continue;
            }
            let identities = identity_row(&r, p, f, &own.kinds);
            rows.extend(flag_rows(&r, s).unwrap_or_else(|| row_of(r, p, s, f, &own.kinds).into_iter().collect()));
            rows.extend(identities);
        }
        sections.push(section(section_title(sec.id), rows));
    }
    sections
}

/// The first run's look: the Look page's season and theme sections, as Settings draws them for the
/// profile's `rules`; `dark`: the interface is dark.
pub fn setup_look(p: &StoredPrefs, own: &Own, dark: bool, rules: nori_core::browse::ProfileRules, today: Day) -> Vec<Section> {
    let state = settings_model::state(p, settings_model::Output::default(), &own.shared.settings.model);
    let facts = Facts { rules, ..Facts::default() };
    let theme = section_title(SectionId::Theme);
    page(Gid::Core(SettingsPage::Look), p, &state, &facts, &Own { dark, ..own.clone() }, today)
        .sections
        .into_iter()
        .filter(|s| s.title == tr("Season") || s.title == theme)
        .map(|mut s| {
            if s.title == theme {
                s.rows.retain(|r| matches!(r, Row::Choice { target: Target::Setting(name), .. } if name == "theme"));
            }
            s
        })
        .collect()
}

/// The terminal's own group.
fn own_page(o: &Own, f: &Facts) -> Vec<Section> {
    let toggle = |switch, title: &str, detail: &str, on, enabled| Row::Toggle { switch, title: title.into(), detail: detail.into(), on, enabled };
    let mut devices = vec![(tr("system default").to_string(), String::new())];
    devices.extend(f.devices.iter().map(|d| (d.clone(), d.clone())));
    if !o.device.is_empty() && !f.devices.contains(&o.device) {
        devices.push((tr("{value} (not found)").replace("{value}", &o.device.to_string()), o.device.clone()));
    }
    let shown = devices.iter().find(|d| d.1 == o.device).map_or_else(|| o.device.clone(), |d| d.0.clone());
    let rows = vec![
        toggle(Switch::Mouse, tr("Mouse"), tr("Off, the terminal selects text"), o.mouse, true),
        toggle(Switch::Images, tr("Covers"), tr("In the full player"), o.images, true),
        toggle(Switch::Transparent, tr("Transparent background"), "", !o.paint, true),
        Row::Choice { target: Target::Device, title: tr("Output device").into(), options: devices, shown, enabled: true, chips: false },
        Row::Note { text: tr("The device is opened at start; --device overrides it for one run.").into() },
    ];
    vec![section("", rows)]
}

/// Settings › Plugins: the way to the browser, updates waiting, the installed plugins (each opening its
/// page) and the switch over them all.
fn plugins_page(own: &Own, all_off: bool) -> Vec<Section> {
    let cards = &own.plugins;
    let mut sections = vec![section("", vec![Row::Link { title: tr("Get plugins").into(), status: String::new(), action: Act::Page(PluginPage::Browser) }])];
    if cards.is_empty() {
        sections.push(section("", vec![Row::Note { text: tr("No plugins installed.").into() }]));
        return sections;
    }
    sections[0].rows.push(Row::Toggle { switch: Switch::AllOff, title: tr("All plugins").into(), detail: String::new(), on: !all_off, enabled: true });
    let updates: Vec<Row> = nori_plugins::updates_waiting(own.offers(), cards)
        .into_iter()
        .filter_map(|o| Some(Row::Offer { id: o.id.clone(), title: o.name.clone(), detail: text::update_line(o.installed.as_deref()?, &o.versions.first()?.version), status: tr("Update").into() }))
        .collect();
    if !updates.is_empty() {
        sections.push(section(tr("Updates"), updates));
    }
    let installed = cards.iter().map(|c| {
        let mut detail: Vec<String> = c.about.iter().cloned().collect();
        detail.push(c.version.clone());
        // One safe mode stopped is off, saying why: turning it on restarts it.
        let detail = c.stopped.map_or_else(|| detail.join(" · "), |s| text::plugin_stopped(s).into());
        Row::Plugin { id: c.id.clone(), title: c.name.clone(), detail, on: c.enabled && c.stopped.is_none(), enabled: !all_off }
    });
    sections.push(section(tr("Installed"), installed.collect()));
    sections
}

/// Of `offers`, those of the category shown (`shown`, else the first), and the chips choosing it when
/// there are several.
fn by_category(offers: &[Offer], shown: Option<Category>) -> (Option<Row>, Vec<&Offer>) {
    let categories = nori_plugins::categories_shown(offers.iter().map(|o| o.category).collect());
    if categories.len() < 2 {
        return (None, offers.iter().collect());
    }
    let shown = shown.filter(|c| categories.contains(c)).unwrap_or(categories[0]);
    let options = categories.iter().map(|c| (text::category(*c).to_string(), c.name().to_string())).collect();
    let chips = Row::Choice { target: Target::PluginCategory, title: tr("Show").into(), chips: true, options, shown: text::category(shown).into(), enabled: true };
    (Some(chips), offers.iter().filter(|o| o.category == shown).collect())
}

/// What the repos offer: searched, narrowed to one repo when there are several, each opening its page.
fn browser(own: &Own) -> Vec<Section> {
    let mut tools = vec![Row::Text { title: tr("Search plugins").into(), shown: own.query.clone(), secret: false, target: Target::PluginSearch }];
    if own.repos.len() > 1 {
        let mut options = vec![(tr("All").to_string(), String::new())];
        options.extend(own.repos.iter().map(|r| (text::repo_name(r), r.url.clone())));
        let shown = options.iter().find(|o| own.repo_shown.as_ref().is_some_and(|u| *u == o.1)).unwrap_or(&options[0]).0.clone();
        tools.push(Row::Choice { target: Target::PluginRepo, title: tr("Repos").into(), chips: options.len() <= 4, options, shown, enabled: true });
    }
    tools.push(Row::Link { title: tr("Repos").into(), status: own.repos.len().to_string(), action: Act::Page(PluginPage::Repos) });
    tools.push(Row::Button { title: tr("Install from a file").into(), action: Act::InstallPlugin });
    let mut rows = Vec::new();
    match &own.shelf {
        Shelf::Unasked | Shelf::Asking => rows.push(Row::Note { text: tr("Looking…").into() }),
        Shelf::Read(Offers { offers, failed }) => {
            rows.extend(failed.iter().map(|f| Row::Note { text: text::repo_failed(f) }));
            let found = nori_plugins::offers_found(offers.clone(), own.query.clone(), own.repo_shown.clone());
            if found.is_empty() {
                rows.push(Row::Note { text: tr("No plugins found").into() });
            }
            let (chips, found) = by_category(&found, own.category_shown);
            rows.extend(chips);
            rows.extend(found.into_iter().filter_map(|o| {
                let mut detail: Vec<String> = o.about.iter().cloned().collect();
                detail.push(o.versions.first()?.version.clone());
                detail.push(text::repo_name(&o.repo));
                let status = match o.state {
                    OfferState::New => tr("Install"),
                    OfferState::Update => tr("Update"),
                    OfferState::Installed => tr("Installed"),
                };
                Some(Row::Offer { id: o.id.clone(), title: o.name.clone(), detail: detail.join(" · "), status: status.into() })
            }));
            rows.push(Row::Button { title: tr("Look again").into(), action: Act::LookForPlugins });
        }
    }
    vec![section("", tools), section(tr("Offered"), rows)]
}

/// The repos plugins come from and what each offers; adding one comes first, as it stands at Android's top.
fn repos_page(own: &Own) -> Vec<Section> {
    let mut rows = vec![Row::Button { title: tr("Add repo").into(), action: Act::AddRepo }];
    rows.extend(own.repos.iter().map(|r| {
        let line = match &own.shelf {
            Shelf::Read(o) => match o.failed.iter().find(|f| f.repo.url == r.url) {
                Some(f) => text::repo_problem(f.problem).into(),
                None => text::plugin_count(o.offers.iter().filter(|x| x.repo.url == r.url).count()),
            },
            _ => tr("Looking…").into(),
        };
        let detail = if r.official { line } else { format!("{} · {line}", r.url) };
        Row::Repo { url: r.url.clone(), title: text::repo_name(r), detail, removable: !r.official }
    }));
    vec![section("", rows)]
}

/// Lines of `said` wrapped to the page, as rows.
fn prose(said: &str, wrap: usize) -> Vec<Row> {
    text::wrapped(said, wrap).into_iter().map(|text| Row::Prose { text, quiet: false }).collect()
}

/// A plugin's README as sections: each heading opens one.
fn readme_sections(blocks: &[ReadmeBlock], wrap: usize) -> Vec<Section> {
    let mut sections = vec![section(tr("About"), Vec::new())];
    for b in blocks {
        let rows = &mut sections.last_mut().expect("one to begin").rows;
        match b {
            ReadmeBlock::Heading { text, .. } => sections.push(section(text, Vec::new())),
            ReadmeBlock::Text { text } => rows.extend(prose(text, wrap)),
            ReadmeBlock::Item { text } => {
                let lines = text::wrapped(text, wrap.saturating_sub(2));
                rows.extend(lines.into_iter().enumerate().map(|(i, l)| Row::Prose { text: format!("{}{l}", if i == 0 { "• " } else { "  " }), quiet: false }));
            }
            ReadmeBlock::Code { text } => rows.extend(text.lines().map(|l| Row::Prose { text: l.to_string(), quiet: true })),
        }
    }
    sections.retain(|s| !s.rows.is_empty());
    sections
}

/// A plugin's page, installed or only offered: what it is, the way to install or update it, its
/// switches and rows, its README, what it may do, its versions and source. `m` moves and removes it.
fn plugin_page(own: &Own, id: &str) -> Page {
    let card = own.plugins.iter().find(|c| c.id == id);
    let found = nori_plugins::offer_of(own.offers(), id, card);
    let offer = found.map(|(_, o)| o);
    let newest = offer.and_then(|o| o.versions.first());
    let title = card.map(|c| c.name.clone()).or_else(|| offer.map(|o| o.name.clone())).unwrap_or_else(|| id.to_string());
    let version = card.map(|c| c.version.clone()).or_else(|| newest.map(|v| v.version.clone()));
    let from = match (card, offer) {
        (Some(c), _) if c.repo.is_none() => Some(tr("From a file").to_string()),
        (_, Some(o)) => Some(text::repo_name(&o.repo)),
        _ => None,
    };
    let summary = version.into_iter().chain(from).collect::<Vec<_>>().join(" · ");

    let mut head = Vec::new();
    if let Some(about) = card.and_then(|c| c.about.as_ref()).or(offer.and_then(|o| o.about.as_ref())) {
        head.extend(prose(about, own.wrap));
    }
    if let Some(c) = card {
        let is = text::plugin_is(&c.points, !c.overrides.is_empty());
        if !is.is_empty() {
            head.extend(prose(&is, own.wrap));
        }
    }
    if let (Some((at, o)), Some(v)) = (found, newest) {
        let label = match (card, o.state) {
            (None, _) => Some(tr("Install").to_string()),
            (_, OfferState::Update) => Some(text::update_to(&v.version)),
            _ => None,
        };
        head.extend(label.map(|title| match &own.getting {
            Some(getting) if getting == id => info(tr("Installing…"), String::new()),
            Some(_) => info(&title, String::new()),
            None => Row::Button { title, action: Act::GetPlugin { offer: at as u32, version: 0 } },
        }));
    }
    let mut sections = vec![section("", head)];
    if let Some(c) = card {
        let mut rows = vec![match c.stopped {
            Some(s) => Row::Action { title: text::plugin_stopped(s).into(), detail: String::new(), button: tr("Restart").into(), enabled: true, action: Act::Restart(c.id.clone()) },
            None => Row::Toggle { switch: Switch::Turn(c.id.clone()), title: tr("On").into(), detail: String::new(), on: c.enabled, enabled: true },
        }];
        if c.repo.is_some() {
            rows.push(Row::Toggle { switch: Switch::Hold(c.id.clone()), title: tr("Keep this version").into(), detail: String::new(), on: c.held, enabled: true });
        }
        sections.push(section("", rows));
        // A device's settings are on the device's own page.
        let controls_devices = c.points.iter().any(|p| p == "device-control");
        sections.extend(card_sections(own, c, None, None, |r| !controls_devices || !nori_plugins::row_on_device_page(r.kind)));
        if let Some(assets) = own.assets.get(&c.id) {
            let mut rows: Vec<Row> = assets.iter().map(|a| info(&a.name, text::asset_state(a))).collect();
            if assets.iter().any(|a| a.state == AssetState::WaitingForWifi) {
                rows.push(Row::Button { title: tr("Download on mobile data").into(), action: Act::AllowMobileAssets(c.id.clone()) });
            }
            sections.push(section(tr("Files"), rows));
        }
    }
    sections.extend(readme_sections(&own.readme, own.wrap));
    if let Some(c) = card {
        let may = text::plugin_may(c);
        if !may.is_empty() {
            let mut rows: Vec<Row> = may.iter().flat_map(|l| prose(l, own.wrap)).collect();
            if let Some(package) = c.package_id.clone().filter(|_| !c.pipes_asked.is_empty()) {
                rows.push(Row::Button { title: tr("Allow Discord").into(), action: Act::AllowPipes { plugin: c.id.clone(), name: c.name.clone(), package, pipes: c.pipes_asked.clone() } });
            }
            sections.push(section(tr("What it may do"), rows));
        }
    }
    if let Some((at, o)) = found {
        sections.push(versions(card, at, o, own.getting.is_none()));
    }
    sections.retain(|s| !s.rows.is_empty());
    Page { title, summary, sections }
}

/// Offer `o`, at place `at` in those read: its versions to install one of (when `free`: nothing is on
/// its way), and where its code is.
fn versions(card: Option<&PluginCard>, at: usize, o: &Offer, free: bool) -> Section {
    let mut rows: Vec<Row> = o
        .versions
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let here = card.is_some_and(|c| c.version == v.version);
            Row::Action {
                title: v.version.clone(),
                detail: v.released.clone().unwrap_or_default(),
                button: (if here { tr("Installed") } else { tr("Install") }).into(),
                enabled: !here && free,
                action: Act::GetPlugin { offer: at as u32, version: i as u32 },
            }
        })
        .collect();
    rows.extend(o.source.iter().map(|url| info(tr("Source"), url.clone())));
    section(tr("Versions"), rows)
}

/// The switch over every plugin set to `off`, then the plugins told and read again.
fn all_off(off: bool) -> Vec<Cmd> {
    vec![Cmd::Setting("pluginsOff".into(), off.to_string()), Cmd::Plugin(PluginCmd::Switched)]
}

/// Enter on `row`, the cursor on its option `across`.
pub fn open_row(row: Row, across: usize) -> Option<Opened> {
    Some(match row {
        Row::Toggle { switch: Switch::Setting(name), on, enabled, .. } => {
            if !enabled {
                return None;
            }
            Opened::Cmds(vec![Cmd::Setting(name, (!on).to_string())])
        }
        Row::Toggle { switch: Switch::Stores(name, value), .. } => Opened::Cmds(vec![Cmd::Setting(name, value)]),
        Row::Toggle { switch: Switch::Plugin { plugin, row }, on, .. } => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Set(plugin, row, Value::Switch(!on)))]),
        Row::Toggle { switch: Switch::Turn(plugin), on, .. } => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Turn(plugin, !on))]),
        Row::Toggle { switch: Switch::Hold(plugin), on, .. } => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Hold(plugin, !on))]),
        Row::Toggle { switch: Switch::AllOff, on, .. } => Opened::Cmds(all_off(on)),
        Row::Toggle { switch, .. } => Opened::Own(switch),
        Row::Choice { target, title, options, shown, enabled: true, .. } => {
            let at = options.iter().position(|o| o.0 == shown).unwrap_or(0);
            Opened::Overlay(Overlay::Picker { title, options, sel: Sel::on(at), target })
        }
        Row::Flags { target, options, .. } => Opened::Cmds(options.into_iter().nth(across).and_then(|o| target.cmd(o.1)).into_iter().collect()),
        Row::Link { action, .. } | Row::Action { action, enabled: true, .. } | Row::Button { action, .. } => match action {
            Act::Equalizer => Opened::View(View::Equalizer),
            Act::Support => Opened::View(View::Support),
            Act::Downloads => Opened::View(View::Downloads),
            Act::AddServer => Opened::Login,
            Act::Chore(c) => Opened::Cmds(vec![Cmd::Action(c)]),
            Act::CheckUpdate => Opened::Cmds(vec![Cmd::CheckUpdate]),
            Act::InstallPlugin => Opened::Overlay(Overlay::Input { title: tr("A .noriplugin file or a plugin folder").into(), text: String::new(), secret: false, target: Target::Install }),
            Act::PluginAction { plugin, row } => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Act(plugin, row))]),
            Act::LookForPlugins => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Look)]),
            Act::Page(page) => Opened::Plugins(page),
            Act::GetPlugin { offer, version } => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Get(offer, version))]),
            Act::AddRepo => Opened::Overlay(Overlay::AddRepo { text: String::new(), problem: None, busy: false }),
            Act::AllowMobileAssets(id) => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::AllowMobileAssets(id))]),
            Act::AllowPipes { plugin, name, package, pipes } => Opened::Overlay(Overlay::Confirm { scroll: 0, link: None, title: text::allow_pipes(&name), lines: vec![text::pipes_reach().to_string()], yes: tr("Allow").into(), cmd: Box::new(Cmd::Plugin(PluginCmd::AllowPipes(plugin, package, pipes)))}),
            Act::Restart(id) => Opened::Cmds(vec![Cmd::Plugin(PluginCmd::Turn(id, true))]),
            Act::Backup { restore } => Opened::Overlay(backup_asked(restore)),
            Act::ResetColumns => Opened::Cmds(vec![Cmd::Setting("columnReset".into(), String::new())]),
            Act::AddHomeSection => Opened::Cmds(vec![Cmd::Load(crate::backend::Req::HomeAdditions)]),
            Act::HideHomeSection(kind) => Opened::Cmds(vec![Cmd::Home(HomeEdit::Remove { kind })]),
        },
        Row::Text { title, shown, target: Target::PluginSearch, .. } => Opened::Overlay(Overlay::Input { title, text: shown, secret: false, target: Target::PluginSearch }),
        Row::Text { title, secret, target, .. } => Opened::Overlay(Overlay::Input { title, text: String::new(), secret, target }),
        Row::Plugin { id, .. } | Row::Offer { id, .. } => Opened::Plugins(PluginPage::Plugin(id)),
        // The profile in use: its account, where its provider signs in to one.
        Row::Server { active: true, .. } => Opened::Cmds(vec![Cmd::OfferSignIn]),
        Row::Server { id, .. } => Opened::Cmds(vec![Cmd::SwitchServer(id)]),
        Row::Ranked { enabled: false, .. } => return None,
        Row::Ranked { id, title, asks_key: true, on: false, .. } => key_input(&id, &title),
        Row::Ranked { name, on, .. } => Opened::Cmds(vec![Cmd::Setting(name, (!on).to_string())]),
        Row::Placed { enabled: false, .. } => return None,
        Row::Placed { item: Placed::Home(kind), on: true, .. } => Opened::Plugins(PluginPage::HomeSection(kind)),
        Row::Placed { item, on, .. } => Opened::Cmds(vec![item.shown(!on)]),
        // Picking the season worn while following stops following it.
        Row::Season { value, picked: false, enabled: true, .. } => Opened::Cmds(vec![Cmd::Setting("season".into(), value)]),
        _ => return None,
    })
}

/// Asks for the file a backup is saved to, or restored from; its password is asked next.
pub fn backup_asked(restore: bool) -> Overlay {
    Overlay::Input { title: text::backup_path(restore).into(), text: String::new(), secret: false, target: Target::BackupFile { restore } }
}

/// ← or → on `row`, selected by `sel`: previous or next option, off or on, a slider step; on a flags
/// row the cursor's option.
pub fn step_row(row: Row, up: bool, sel: &mut Sel) -> Vec<Cmd> {
    match row {
        Row::Flags { options, .. } => {
            sel.move_across(up, options.len());
            Vec::new()
        }
        Row::Choice { target, options, shown, enabled: true, .. } => {
            let at = options.iter().position(|o| o.0 == shown);
            let to = match at {
                Some(i) if up => (i + 1).min(options.len() - 1),
                Some(i) => i.saturating_sub(1),
                None => 0,
            };
            if Some(to) == at || options.is_empty() {
                return Vec::new();
            }
            target.cmd(options[to].1.clone()).into_iter().collect()
        }
        Row::Toggle { switch, on, enabled, .. } => {
            if on == up {
                return Vec::new();
            }
            match switch {
                Switch::Setting(name) if enabled => vec![Cmd::Setting(name, up.to_string())],
                Switch::Stores(name, value) if enabled => vec![Cmd::Setting(name, value)],
                Switch::Setting(_) | Switch::Stores(..) => Vec::new(),
                Switch::Plugin { plugin, row } => vec![Cmd::Plugin(PluginCmd::Set(plugin, row, Value::Switch(up)))],
                Switch::Turn(plugin) => vec![Cmd::Plugin(PluginCmd::Turn(plugin, up))],
                Switch::Hold(plugin) => vec![Cmd::Plugin(PluginCmd::Hold(plugin, up))],
                Switch::AllOff => all_off(!up),
                Switch::Mouse => vec![Cmd::Mouse(up)],
                Switch::Images => vec![Cmd::Images(up)],
                Switch::Transparent => vec![Cmd::Paint(!up)],
            }
        }
        Row::Slider { target, value, min, max, step, .. } => {
            let v = (value + if up { step } else { -step }).clamp(min, max);
            target.cmd(v.to_string()).into_iter().collect()
        }
        Row::Plugin { id, on, .. } if on != up => vec![Cmd::Plugin(PluginCmd::Turn(id, up))],
        Row::Ranked { id, moves, enabled: true, .. } => vec![Cmd::Setting(moves.into(), format!("{id}:{}", if up { 1 } else { -1 }))],
        Row::Placed { item, on: true, before, after, enabled: true, .. } => {
            let over = if up { after } else { before };
            over.and_then(|over| item.placed_over(&over)).into_iter().collect()
        }
        Row::Placed { item, on: false, enabled: true, .. } if up => vec![item.shown(true)],
        _ => Vec::new(),
    }
}

/// One row of plugin `plugin`'s page (`device`'s, on a device's), then its hint; `off`, it shows but takes
/// no input.
pub fn plugin_rows(plugin: &str, r: &PluginRow, device: Option<&str>, off: bool) -> Vec<Row> {
    let hint = r.hint.clone().map(|text| Row::Note { text });
    let row = if off { Row::Info { title: r.label.clone(), detail: shown_value(r) } } else { plugin_row(plugin, r, device) };
    std::iter::once(row).chain(hint).collect()
}

/// What row `r` says of its value, as a line.
fn shown_value(r: &PluginRow) -> String {
    r.value.as_ref().map(|v| text::plugin_value(v, r)).unwrap_or_default()
}

/// Card `c`'s `shown` rows on `page` (none for its own; `device`'s, on a device's), each section under its
/// name; those turned off take no input.
fn card_sections(own: &Own, c: &PluginCard, page: Option<&str>, device: Option<&str>, shown: impl Fn(&PluginRow) -> bool) -> Vec<Section> {
    let mut sections = Vec::new();
    let (mut title, mut rows) = (String::new(), Vec::new());
    for r in nori_plugins::page_rows(&c.rows, page).filter(|r| shown(r)) {
        match r.kind {
            RowKind::Section => sections.push(Section { title: std::mem::replace(&mut title, r.label.clone()), rows: std::mem::take(&mut rows) }),
            _ => rows.extend(plugin_rows(&c.id, r, device, own.off.contains(&(c.id.clone(), r.id.clone())))),
        }
    }
    sections.push(Section { title, rows });
    sections
}

fn blank_page() -> Page {
    Page { title: String::new(), summary: String::new(), sections: Vec::new() }
}

/// Device `id`'s page, under its name: its batteries and noise control, then its plugin's rows for it.
fn device_page(own: &Own, id: &str) -> Page {
    let Some(d) = own.controlled.iter().find(|d| d.id == id) else { return blank_page() };
    let mut sections = vec![section("", device_controls(d))];
    sections.extend(card_sections(own, &d.card, None, Some(id), |r| nori_plugins::row_on_device_page(r.kind)));
    sections.retain(|s| !s.rows.is_empty());
    Page { title: d.name.clone(), summary: String::new(), sections }
}

/// Page `page` of plugin `plugin` (`device`'s, opened from a device's page), under its name and hint.
fn sub_page(own: &Own, plugin: &str, device: Option<&str>, page: &str) -> Page {
    let Some(c) = own.card_of(plugin, device) else { return blank_page() };
    let Some(row) = c.rows.iter().find(|r| r.id == page) else { return blank_page() };
    let mut sections = card_sections(own, c, Some(page), device, |_| true);
    sections.retain(|s| !s.rows.is_empty());
    Page { title: row.label.clone(), summary: row.hint.clone().unwrap_or_default(), sections }
}

/// A controlled device's batteries and noise control.
fn device_controls(d: &ControlledDevice) -> Vec<Row> {
    let mut rows = Vec::new();
    let battery = text::battery(&d.battery);
    if !battery.is_empty() {
        rows.push(info(tr("Battery"), battery));
    }
    if !d.noise_modes.is_empty() {
        let options: Vec<(String, String)> = d.noise_modes.iter().enumerate().map(|(i, m)| (text::noise(*m).to_string(), i.to_string())).collect();
        let shown = d.noise.map(|n| text::noise(n).to_string()).unwrap_or_default();
        let target = Target::Noise { device: d.id.clone(), modes: d.noise_modes.clone() };
        rows.push(Row::Choice { target, title: tr("Noise control").into(), chips: options.len() <= 4, options, shown, enabled: true });
    }
    rows
}

/// One row of plugin `plugin`'s page (`device`'s, on a device's), drawn as the settings' own rows are.
pub fn plugin_row(plugin: &str, r: &PluginRow, device: Option<&str>) -> Row {
    let target = Target::Plugin { plugin: plugin.into(), row: r.id.clone(), kind: r.kind };
    let title = r.label.clone();
    match r.kind {
        RowKind::Switch => Row::Toggle { switch: Switch::Plugin { plugin: plugin.into(), row: r.id.clone() }, title, detail: String::new(), on: r.value == Some(Value::Switch(true)), enabled: true },
        RowKind::Choice | RowKind::Segments => {
            let options: Vec<(String, String)> = r.options.iter().enumerate().map(|(i, o)| (o.clone(), i.to_string())).collect();
            let at = match r.value {
                Some(Value::Choice(i)) => i as usize,
                _ => 0,
            };
            let shown = options.get(at).map(|o| o.0.clone()).unwrap_or_default();
            Row::Choice { target, title, chips: options.len() <= 4, options, shown, enabled: true }
        }
        RowKind::Level => {
            let (min, max) = (r.min.unwrap_or(0.0) as f32, r.max.unwrap_or(1.0) as f32);
            let step = r.step.map_or_else(|| slider_step(min, max), |s| s as f32);
            let value = match r.value {
                Some(Value::Level(v)) => v,
                _ => min as f64,
            };
            Row::Slider { target, label: format!("{title}: {}", text::level(value, r.decimals, r.unit.as_deref())), value: value as f32, min, max, step, centred: min < 0.0 && max > 0.0 }
        }
        RowKind::Text | RowKind::Secret => {
            let typed = match &r.value {
                Some(Value::Text(t)) if !t.is_empty() => Some(t.clone()),
                _ => None,
            };
            let secret = r.kind == RowKind::Secret;
            let shown = match typed {
                Some(_) if secret => tr("Set").into(),
                Some(t) => t,
                None => tr("Not set").into(),
            };
            Row::Text { title, shown, secret, target }
        }
        RowKind::Action => Row::Button { title, action: Act::PluginAction { plugin: plugin.into(), row: r.id.clone() } },
        RowKind::Status | RowKind::Meter => Row::Info { title, detail: shown_value(r) },
        RowKind::Flags => Row::Flags { target, title, options: r.options.iter().enumerate().map(|(at, o)| (o.clone(), r.flag_switched(at).to_string())).collect(), lit: (0..r.options.len()).map(|at| r.flag_on(at)).collect() },
        RowKind::Page => Row::Link { title, status: String::new(), action: Act::Page(PluginPage::Sub { plugin: plugin.into(), device: device.map(Into::into), page: r.id.clone() }) },
        // A link shows where it goes: the terminal opens no pages.
        RowKind::Link => Row::Info { title, detail: r.url.clone().unwrap_or_default() },
        RowKind::Note | RowKind::Section => Row::Note { text: title },
    }
}

fn section(title: &str, rows: Vec<Row>) -> Section {
    Section { title: title.into(), rows }
}

fn info(title: &str, detail: String) -> Row {
    Row::Info { title: title.into(), detail }
}

fn section_title(id: SectionId) -> &'static str {
    use SectionId::*;
    match id {
        Accounts => tr("Accounts"),
        MusicFolders | ThisServer => tr("This server"),
        Between => tr("Between songs"),
        Queue => tr("Queue"),
        Equalizer => tr("Equalizer"),
        Effects => tr("Effects"),
        Volume => tr("Volume"),
        Output => tr("Output"),
        Theme => tr("Theme"),
        Home => tr("Layout"),
        // The page's title says it; ← → move a row.
        HomeSections | Columns | PlayerControls | LibrarySections => "",
        AlbumColumns => tr("Albums"),
        PlaylistColumns => tr("Playlists"),
        HomeHidden | ColumnsHidden | AlbumColumnsHidden | PlaylistColumnsHidden | PlayerControlsHidden | LibrarySectionsHidden => tr("Not shown"),
        Player => tr("Player"),
        Screen => tr("Screen"),
        Motion => tr("Motion"),
        Display => tr("Display"),
        Sources => tr("Sources"),
        AskedOrder => tr("In the order they're asked"),
        Lists => tr("Songs in lists"),
        Search => tr("Search"),
        History => tr("Listening history"),
        Online => tr("Online"),
        Devices => tr("Other devices"),
        Streaming => tr("Streaming"),
        Downloads => tr("Downloads"),
        Storage => tr("Storage"),
        Backup => tr("Backup"),
        Updates => tr("Updates"),
    }
}

/// The title over the seasons.
#[cfg(test)]
const SEASON: &str = "Season";

/// A setting's title and the line under it, which says only how things stand now.
fn setting_words(name: &str, s: &SettingsState) -> (String, String) {
    let title = match name {
        "crossfadeSec" => tr("Crossfade"),
        "autoMix" => {
            let state = match &s.beat_model {
                BeatModel::Unavailable | BeatModel::Unused => String::new(),
                BeatModel::Failed { why } => text::beat_failure(*why),
                BeatModel::Downloading => tr("Downloading the beat model (about {name} MB)…").replace("{name}", &s.beat_model_mb.to_string()),
                BeatModel::Absent | BeatModel::Ready => tr("Uses more battery while songs are measured").into(),
            };
            return ("AutoMix".into(), state);
        }
        "crossfadeKeepAlbums" => tr("Keep albums gapless"),
        "skipExplicit" => tr("Skip explicit songs"),
        "autoFill" => tr("When the queue ends"),
        "autoFillBasis" => tr("Chosen by"),
        "autoFillRemote" => tr("Include remote songs"),
        "updateCheck" => tr("Check for updates automatically"),
        "updateBeta" => tr("Beta updates"),
        "bridgeOffline" => tr("Play downloads when offline"),
        "playOnBluetooth" => tr("Play when Bluetooth connects"),
        "headphoneSound" => tr("Headphone sound"),
        "compressor" => tr("Compressor"),
        "replayGain" => tr("Volume leveling"),
        "loudnessLevel" => tr("Level"),
        "volumeBoostDb" => tr("Volume boost"),
        "hiRes" => tr("High quality output"),
        "maxRate" => tr("Highest sample rate"),
        "season" => tr("Season"),
        "theme" => tr("Appearance"),
        "language" => tr("Language"),
        "startPage" => tr("Start page"),
        "density" => tr("Density"),
        "gridSize" => tr("Grid size"),
        "formatLine" => tr("Show audio format"),
        "lyricsSweep" => tr("Fill in words as they're sung"),
        "lyricsTranslation" => tr("Show translations"),
        "lyricsOnline" => tr("Find missing lyrics online"),
        "lyricsPreferWords" => tr("Prefer word-by-word lyrics"),
        "playlistNotes" => tr("Playlist notes"),
        "tasteModel" => tr("Keep listening history"),
        "queueOffer" => tr("Continue from other devices"),
        "thirdPartyLookups" => tr("Look things up online"),
        "remoteControl" => tr("Remote control"),
        // A computer streams on one network: its quality and its songs ahead without the phone's "on Wi-Fi".
        "wifi" => tr("Streaming quality"),
        "songsAheadWifi" => tr("Prepare songs ahead"),
        "download" => tr("Quality for downloads"),
        "cacheMb" => tr("Space for streamed music"),
        other => other,
    };
    (crate::i18n_gen::tr_dyn(title).to_string(), String::new())
}

/// Asks for lyrics service `id`'s key (empty: none).
fn key_input(id: &str, title: &str) -> Opened {
    Opened::Overlay(Overlay::Input { title: tr("{title} key (empty: none)").replace("{title}", title), text: String::new(), secret: true, target: Target::Setting(format!("lyricsKey:{id}")) })
}

/// A setting value in words.
fn option_words(name: &str, v: &str) -> String {
    let off_or = |v: &str, words: &dyn Fn(&str) -> String| if v == "0" { tr("Off").to_string() } else { words(v) };
    match (name, v) {
        ("crossfadeSec", v) => off_or(v, &|v| format!("{v} s")),
        ("season", "FOLLOW") => tr("Follow the calendar").into(),
        ("season", v) => season_tiles().iter().find(|t| t.2 == v).map_or(v, |t| t.0).into(),
        ("theme", "SYSTEM") => tr("System").into(),
        ("theme", "LIGHT") => tr("Day").into(),
        ("theme", "DARK") => tr("Night").into(),
        ("theme", "MIDNIGHT") => tr("Midnight").into(),
        ("language", "SYSTEM") => tr("System").into(),
        ("language", "ENGLISH") => "English".into(),
        ("language", "SPANISH") => "Español".into(),
        ("language", "POLISH") => "Polski".into(),
        ("startPage", "HOME") => tr("Home").into(),
        ("startPage", "LIBRARY") => tr("Library").into(),
        ("startPage", "LAST_PAGE") => tr("Last page").into(),
        ("density", "COMFORTABLE") => tr("Comfortable").into(),
        ("density", "COMPACT") => tr("Compact").into(),
        ("gridSize", "SMALL") => tr("Small").into(),
        ("gridSize", "MEDIUM") => tr("Medium").into(),
        ("gridSize", "LARGE") => tr("Large").into(),
        ("autoFill", "OFF") => tr("Stop").into(),
        ("autoFill", "SONGS") => tr("Add songs").into(),
        ("autoFill", "ALBUMS") => tr("Add albums").into(),
        ("autoMix", "OFF") => tr("Off").into(),
        ("autoMix", "SMOOTH") => tr("Smooth").into(),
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
        ("maxRate", "AUTO") => tr("Each song's own").into(),
        ("maxRate", "KHZ48") => tr("48 kHz").into(),
        ("maxRate", "KHZ96") => tr("96 kHz").into(),
        ("maxRate", "KHZ192") => tr("192 kHz").into(),
        ("wifi" | "download", v) => quality(v),
        ("songsAheadWifi", "1") => tr("Next song").into(),
        ("songsAheadWifi", v) => match v.parse::<u64>() {
            Ok(n) if n.to_string() == v => tr_plural("settings_ahead_songs", n, "%d songs", "%d songs").replace("%1$d", v),
            _ => tr("{n} songs").replace("{n}", v),
        },
        ("cacheMb", v) => match v.parse::<i32>() {
            Ok(mb) if mb >= 1024 && mb % 1024 == 0 => format!("{} GB", mb / 1024),
            _ => format!("{v} MB"),
        },
        (_, v) => v.to_string(),
    }
}

/// The four seasons as their names, kanji and the setting's values.
fn season_tiles() -> [(&'static str, &'static str, &'static str, ThemeSeason); 4] {
    [
        (tr("Spring"), "春", "SPRING", ThemeSeason::Spring),
        (tr("Summer"), "夏", "SUMMER", ThemeSeason::Summer),
        (tr("Autumn"), "秋", "AUTUMN", ThemeSeason::Autumn),
        (tr("Winter"), "冬", "WINTER", ThemeSeason::Winter),
    ]
}

/// The season setting as the four seasons, the one worn marked, each with its theme's accent in the mode
/// the interface is in (`dark`), then the switch that follows the calendar, saying when the next comes in.
fn season_rows(r: &settings_pages::SettingsRow, p: &StoredPrefs, dark: bool, today: Day) -> Option<Vec<Row>> {
    let RowItem::Setting { spec, .. } = &r.item else { return None };
    if spec.name != "season" {
        return None;
    }
    let now = nori_look::theme::season_now(today.month, today.day, today.southern);
    let following = p.season == ThemeSeason::Follow;
    let worn = nori_core::settings::season_of(p.season).unwrap_or(now.season);
    let tiles = season_tiles();
    let mut rows: Vec<Row> = tiles
        .iter()
        .map(|&(name, kanji, value, season)| {
            let accent = nori_core::settings::season_palette(season, p.theme, dark, today.month, today.day, today.southern).accent;
            let is = nori_core::settings::season_of(season) == Some(worn);
            Row::Season { value: value.into(), name, kanji, accent, worn: is, picked: p.season == season, enabled: r.enabled }
        })
        .collect();
    let next = tiles[now.next as usize].0;
    let months = [tr("January"), tr("February"), tr("March"), tr("April"), tr("May"), tr("June"), tr("July"), tr("August"), tr("September"), tr("October"), tr("November"), tr("December")];
    let detail = if following {
        text::message(tr("{season} comes in on {month} {day}"), &[
            ("season", next.into()),
            ("month", months[now.next_month as usize - 1].into()),
            ("day", now.next_day.to_string()),
        ])
    } else {
        String::new()
    };
    let to = season_follow_value(!following, today.month, today.day, today.southern);
    rows.push(Row::Toggle { switch: Switch::Stores(spec.name.clone(), to.into()), title: option_words("season", "FOLLOW"), detail, on: following, enabled: r.enabled });
    Some(rows)
}

/// A set of independent flags as its title, then a switch for each; None for any other row.
fn flag_rows(r: &settings_pages::SettingsRow, s: &SettingsState) -> Option<Vec<Row>> {
    let RowItem::Setting { spec, value, .. } = &r.item else { return None };
    if spec.kind != SettingKind::Flags {
        return None;
    }
    let (title, detail) = setting_words(&spec.name, s);
    let switches = spec.options.iter().map(|flag| Row::Toggle {
        switch: Switch::Stores(spec.name.clone(), settings_model::flag_toggled(value.clone(), flag.clone())),
        title: format!("  {}", option_words(&spec.name, flag)),
        detail: String::new(),
        on: settings_model::flag_on(value.clone(), flag.clone()),
        enabled: r.enabled,
    });
    Some(std::iter::once(Row::Info { title, detail }).chain(switches).collect())
}

/// Under the profile in use, which of its account's identities it acts as, where it has several; None
/// for any other row.
fn identity_row(r: &settings_pages::SettingsRow, p: &StoredPrefs, f: &Facts, kinds: &Kinds) -> Option<Row> {
    let RowItem::Server { index } = r.item else { return None };
    let sv = p.servers.get(index as usize).filter(|sv| sv.id == p.active_server_id)?;
    let kind = kinds.providers().into_iter().find(|i| i.kind == sv.kind)?.identities?;
    if f.identities.len() < 2 {
        return None;
    }
    let options: Vec<(String, String)> = f.identities.iter().enumerate().map(|(i, id)| (text::identity_line(id), i.to_string())).collect();
    let shown = f.identities.iter().find(|i| i.chosen).map(text::identity_line).unwrap_or_default();
    Some(Row::Choice { target: Target::Identity, title: format!("  {}", text::identities_title(kind)), options, shown, enabled: true, chips: false })
}

/// "12 songs", "1 song".
fn counted(n: u32, one: &str, many: &str) -> String {
    text::count(n as u64, one, many)
}

/// The terminal's row for one of the core's, or None for one it does not draw.
fn row_of(r: settings_pages::SettingsRow, p: &StoredPrefs, s: &SettingsState, f: &Facts, kinds: &Kinds) -> Option<Row> {
    let indent = if r.depth > 0 { "  " } else { "" };
    let enabled = r.enabled;
    Some(match r.item {
        RowItem::Setting { spec, value, chips } => {
            let (title, detail) = setting_words(&spec.name, s);
            let title = format!("{indent}{title}");
            match spec.kind {
                SettingKind::Switch => Row::Toggle { switch: Switch::Setting(spec.name), title, detail, on: value == "true", enabled },
                SettingKind::Choice => {
                    let options: Vec<(String, String)> = spec.options.iter().map(|v| (option_words(&spec.name, v), v.clone())).collect();
                    let shown = options.iter().find(|o| o.1 == value).map_or_else(|| value.clone(), |o| o.0.clone());
                    Row::Choice { target: Target::Setting(spec.name), title, options, shown, enabled, chips }
                }
                SettingKind::Level => {
                    let v: f32 = value.parse().unwrap_or(spec.min);
                    let target = if spec.name == "volumeBoostDb" { Target::Level(EqLevel::VolumeBoost) } else { Target::Setting(spec.name) };
                    let label = format!("{title}: {}", if v > 0.0 { format!("{} dB", numbers::signed_db(v, POINT)) } else { tr("Off").into() });
                    Row::Slider { target, label, value: v, min: spec.min, max: spec.max, step: slider_step(spec.min, spec.max), centred: false }
                }
                // Drawn by `flag_rows`.
                SettingKind::Flags => return None,
            }
        }
        RowItem::Link { to: SettingsLink::Equalizer } => {
            let status = match s.eq_status {
                EqStatus::BitPerfect => tr("Off now"),
                EqStatus::NoProcessing => tr("No processing"),
                EqStatus::On => tr("On"),
                EqStatus::Off => tr("Off"),
            };
            Row::Link { title: tr("Equalizer and crossfeed").into(), status: status.into(), action: Act::Equalizer }
        }
        RowItem::Link { to: SettingsLink::HomeSections } => Row::Link { title: tr("Home sections").into(), status: String::new(), action: Act::Page(PluginPage::HomeSections) },
        RowItem::Link { to: SettingsLink::LibrarySections } => Row::Link { title: tr("Library sections").into(), status: String::new(), action: Act::Page(PluginPage::LibrarySections) },
        RowItem::Link { to: SettingsLink::PlayerControls } => Row::Link { title: tr("Player controls").into(), status: String::new(), action: Act::Page(PluginPage::PlayerControls) },
        RowItem::Link { to: SettingsLink::Columns } => Row::Link { title: tr("Columns").into(), status: String::new(), action: Act::Page(PluginPage::Columns) },
        RowItem::Link { to: SettingsLink::Downloads } => {
            Row::Action { title: tr("Downloads").into(), detail: tr("Remove them from the Downloads page.").into(), button: tr("Show").into(), enabled: true, action: Act::Downloads }
        }
        RowItem::Link { .. } | RowItem::CompressionMeter | RowItem::AlbumColumn { .. } | RowItem::PlaylistColumn { .. } => return None,
        RowItem::Action { action } => {
            let (indexed_songs, albums, artists) = f.indexed;
            let chore = |title: &str, detail: String, button: &str, chore| Row::Action { title: format!("{indent}{title}"), detail, button: button.into(), enabled, action: Act::Chore(chore) };
            match action {
                SettingsAction::SyncLibrary => {
                    let counts = text::message(tr("{value1} · {value2} · {value3} on this device"), &[("value1", (counted(indexed_songs, "song", "songs")).to_string()), ("value2", (counted(albums, "album", "albums")).to_string()), ("value3", (counted(artists, "artist", "artists")).to_string())]);
                    chore(tr("Offline search"), counts, tr("Update"), Chore::SyncLibrary)
                }
                SettingsAction::DownloadLibrary => chore(tr("Download the whole library"), tr("Every song, at the download quality.").into(), tr("Download"), Chore::DownloadLibrary),
                SettingsAction::ClearStream => chore(tr("Streamed music"), tr("Oldest goes first. Downloads stay.").into(), tr("Clear"), Chore::ClearStream),
                SettingsAction::ClearCovers => chore(tr("Covers"), tr("Fetched again when needed.").into(), tr("Clear"), Chore::ClearCovers),
                SettingsAction::ClearLyrics => chore(tr("Lyrics"), tr("{value} found online. Looked up again when needed.").replace("{value}", &numbers::bytes(f.storage.lyrics, POINT)), tr("Clear"), Chore::ClearLyrics),
                SettingsAction::AddServer => Row::Button { title: tr("Add server").into(), action: Act::AddServer },
                SettingsAction::MakeBackup => Row::Action { title: tr("Back up").into(), detail: tr("Settings, sound profiles and plugins, server passwords included, locked with a password.").into(), button: tr("Save").into(), enabled, action: Act::Backup { restore: false } },
                SettingsAction::RestoreBackup => Row::Action { title: tr("Restore a backup").into(), detail: tr("Its settings replace these. Your profiles stay.").into(), button: tr("Open").into(), enabled, action: Act::Backup { restore: true } },
                SettingsAction::CheckUpdate => Row::Action { title: tr("Check for updates").into(), detail: tr("Version {version}").replace("{version}", env!("CARGO_PKG_VERSION")), button: tr("Check").into(), enabled: true, action: Act::CheckUpdate },
                SettingsAction::ResetColumns => Row::Button { title: tr("Use the default columns").into(), action: Act::ResetColumns },
                SettingsAction::ResetAlbumColumns | SettingsAction::ResetPlaylistColumns => return None,
                SettingsAction::AddHomeSection => Row::Button { title: if r.enabled { tr("Add a section").into() } else { tr("Home has all the sections it holds").into() }, action: Act::AddHomeSection },
            }
        }
        RowItem::Note { note } => Row::Note {
            text: match note {
                SettingsNote::HeldByDac => tr("Off in bit-perfect mode."),
                SettingsNote::LyricsSources if p.lyrics_online => tr("Your server's lyrics always come first. Among these, the best match wins; the order breaks ties."),
                SettingsNote::LyricsSources => tr("Off while Find missing lyrics online is off."),
                SettingsNote::Dac => return None,
            }
            .into(),
        },
        RowItem::Stored => {
            let st = &f.storage;
            let total = st.stream + st.downloads + st.covers + st.lyrics + st.database;
            let parts = [
                tr("Streamed music {value}").replace("{value}", &numbers::bytes(st.stream, POINT)),
                format!("{} {}", counted(st.all_download_songs, "download", "downloads"), numbers::bytes(st.downloads, POINT)),
                tr("Covers {value}").replace("{value}", &numbers::bytes(st.covers, POINT)),
                tr("Lyrics {value}").replace("{value}", &numbers::bytes(st.lyrics, POINT)),
                tr("Library index {value}").replace("{value}", &numbers::bytes(st.database, POINT)),
            ];
            let mut detail = parts.join(" · ");
            // The downloads by profile, when more than one has any.
            if st.download_profiles.len() > 1 {
                let each: Vec<String> = st.download_profiles.iter().map(|(profile, b)| format!("{} {}", profile_name(p, kinds, profile), numbers::bytes(*b, POINT))).collect();
                detail.push_str(&tr(" (downloads: {value})").replace("{value}", &each.join(", ")));
            }
            info(&tr("Stored on this device  {value}").replace("{value}", &numbers::bytes(total, POINT)), detail)
        }
        RowItem::Unsent { waiting, dropped } => {
            let parts = [
                (waiting > 0).then(|| tr_plural("settings_unsent_waiting", waiting as u64, "%d waiting for the server", "%d waiting for the server").replace("%1$d", &waiting.to_string())),
                (dropped > 0).then(|| tr_plural("settings_unsent_dropped", dropped as u64, "%d the server would not take", "%d the server would not take").replace("%1$d", &dropped.to_string())),
            ];
            info(tr("Changes not sent"), parts.into_iter().flatten().collect::<Vec<_>>().join(" · "))
        }
        RowItem::Server { index } => {
            let sv = p.servers.get(index as usize)?;
            let active = sv.id == p.active_server_id;
            let words = text::provider_of(kinds, &sv.kind);
            // A member, under its group, is called as its group calls it; a shut folder's isn't drawn.
            let group = p.servers.iter().find(|g| r.depth > 0 && g.is_group() && g.members.contains(&sv.id));
            if group.is_some_and(|g| f.folded.contains(&g.id)) {
                return None;
            }
            let members = group.map(|g| nori_core::settings::group_members(p.servers.clone(), g.clone()));
            let fold = match (group, sv.is_group(), f.folded.contains(&sv.id)) {
                (Some(_), _, _) => Fold::Member,
                (None, true, true) => Fold::Shut,
                (None, true, false) => Fold::Open,
                (None, false, _) => Fold::Loose,
            };
            // Who signs in; a shut group's members, unless they are its name.
            let who = match (&members, fold) {
                (Some(members), _) => match nori_core::settings::member_under(members.clone(), sv.clone()) {
                    nori_core::settings::MemberUnder::Text { text } => Some(text),
                    nori_core::settings::MemberUnder::NoUser => Some(String::new()),
                    nori_core::settings::MemberUnder::Nothing => None,
                },
                (None, Fold::Open) if !sv.members.is_empty() => None,
                (None, Fold::Open | Fold::Shut) => nori_core::settings::group_line(p.servers.clone(), sv.clone()).map(|line| line.iter().map(|s| text::member_label(&line, s, kinds)).collect::<Vec<_>>().join(", ")),
                (None, _) => Some(sv.user.clone()),
            };
            let who = who.map(|w| if w.is_empty() { words.no_user.to_string() } else { w });
            let mut parts: Vec<String> = Vec::new();
            parts.extend(who.filter(|w| !w.is_empty()));
            parts.push(if active { tr("in use") } else { tr("not in use") }.to_string());
            if sv.wifi_only {
                parts.push(tr("Wi-Fi only").to_string());
            }
            if !sv.alt_url.trim().is_empty() {
                parts.push(tr("second address").to_string());
            }
            let label = match &members {
                Some(members) => text::member_label(members, sv, kinds),
                None => Some(nori_core::settings::label(&sv.name, &sv.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| words.name.clone()),
            };
            let movable = f.rules.settings.contains(&nori_core::settings_pages::SettingsPart::ServerOptions);
            // The open profile's rules as its session has them; another's as the core reads the saved profile.
            // A group keeps no scrobbling of its own: its members' plays go to theirs.
            let scrobbling = (movable && !sv.is_group()).then(|| {
                let takes = if active { f.rules.scrobbles } else { kinds.rules_of(sv.clone()).scrobbles };
                Scrobbling { itself: takes.then(|| (words.name.clone(), !sv.scrobble_off)), accounts: sv.scrobblers.clone() }
            });
            let icons = movable.then(|| icons_of(sv, &label, &words.name));
            let sources = (movable && sv.is_group()).then_some(!sv.hides_sources);
            Row::Server { id: sv.id.clone(), label, detail: parts.join(" · "), active, fold, name: movable.then(|| sv.name.clone()), icons, scrobbling, sources }
        }
        RowItem::MusicFolder { index, on, tapped } => {
            Row::Toggle { switch: Switch::Stores("musicFolders".into(), tapped), title: f.folders.get(index as usize)?.name.clone(), detail: String::new(), on, enabled }
        }
        RowItem::HomeSection { section } => {
            let shown = nori_core::settings::home_sections_in(p, &p.active_server_id);
            let at = shown.iter().position(|s| s.kind == section.kind)?;
            let kind_at = |n: Option<usize>| n.and_then(|n| shown.get(n)).map(|s| s.kind.clone());
            Row::Placed { title: text::home_section(&section.kind, f.home_name(&section.kind)), item: Placed::Home(section.kind), on: true, before: kind_at(at.checked_sub(1)).map(Placed::Home), after: kind_at(Some(at + 1)).map(Placed::Home), enabled }
        }
        RowItem::HomeHidden { kind } => Row::Placed { title: text::home_section(&kind, None), item: Placed::Home(kind), on: false, before: None, after: None, enabled },
        RowItem::LibrarySection { section, on: true } => {
            let shown = nori_core::settings::library_sections_shown(f.rules.sections.clone(), p.active_server().and_then(|s| s.library_sections.clone()));
            let at = shown.iter().position(|s| *s == section)?;
            let place = |n: Option<usize>| n.and_then(|n| shown.get(n)).copied().map(Placed::Library);
            Row::Placed { title: text::library_section(section).into(), item: Placed::Library(section), on: true, before: place(at.checked_sub(1)), after: place(Some(at + 1)), enabled }
        }
        RowItem::LibrarySection { section, on: false } => Row::Placed { title: text::library_section(section).into(), item: Placed::Library(section), on: false, before: None, after: None, enabled },
        RowItem::PlayerControl { control, on: true } => {
            let id = control.name().to_string();
            Row::Ranked { name: format!("playerControl:{id}"), moves: "playerControlMove", id, title: text::player_control(control).into(), detail: String::new(), on: true, asks_key: false, key: KeyAction::None, enabled }
        }
        RowItem::PlayerControl { control, on: false } => Row::Toggle { switch: Switch::Setting(format!("playerControl:{}", control.name())), title: text::player_control(control).into(), detail: String::new(), on: false, enabled },
        RowItem::SongColumn { column, on: true } => {
            let id = column.name().to_string();
            Row::Ranked { name: format!("column:{id}"), moves: "columnMove", id, title: text::song_column(column).into(), detail: String::new(), on: true, asks_key: false, key: KeyAction::None, enabled }
        }
        RowItem::SongColumn { column, on: false } => Row::Toggle { switch: Switch::Setting(format!("column:{}", column.name())), title: text::song_column(column).into(), detail: String::new(), on: false, enabled },
        RowItem::LyricsSource { index } => {
            let LyricsSource { id, on, key_set, key, asks_key_on_enable, .. } = s.lyrics_sources.get(index as usize)?;
            let (title, about) = service(id);
            let detail = if *key_set { tr("{about} Key set.").replace("{about}", about) } else { about.to_string() };
            Row::Ranked { name: format!("lyricsService:{id}"), moves: "lyricsMove", id: id.clone(), title: title.into(), detail, on: *on, asks_key: *asks_key_on_enable, key: *key, enabled: r.enabled }
        }
    })
}

/// A lyrics service's name and what it is good at, by its core id.
fn service(id: &str) -> (&'static str, &'static str) {
    match id {
        "BINILYRICS" => ("BiniLyrics", tr("Apple Music's lyrics, syllable by syllable, from a volunteer's copy. Unofficial.")),
        "BETTER_LYRICS" => ("BetterLyrics", tr("Apple Music's lyrics, syllable by syllable. Finds more with a key. Unofficial.")),
        "PAXSENIX" => ("PaxSenix", tr("Apple Music's lyrics, syllable by syllable, looked up another way. Unofficial.")),
        "LYRICS_PLUS" => ("LyricsPlus", tr("Apple Music's lyrics and others', syllable by syllable, from volunteers. Unofficial.")),
        "PAXSENIX_MUSIXMATCH" => (tr("PaxSenix: Musixmatch"), tr("Musixmatch's lyrics, often word by word. Needs a PaxSenix key.")),
        "UNISON" => (tr("Unison"), tr("Open, written and timed by listeners. Many songs word by word.")),
        "NETEASE" => (tr("NetEase Cloud Music"), tr("The Chinese streaming service's own lyrics, often word by word. Unofficial.")),
        "KUGOU" => ("KuGou", tr("Strong on Chinese, Japanese and Korean music, often word by word. Unofficial.")),
        "LRCLIB" => ("LRCLIB", tr("Open and run by volunteers. Timed line by line, some songs word by word.")),
        "PAXSENIX_SPOTIFY" => (tr("PaxSenix: Spotify"), tr("Spotify's lyrics, timed line by line. Needs a PaxSenix key.")),
        "YOUTUBE_MUSIC" => (tr("YouTube Music"), tr("The words YouTube Music shows for the song. Not timed. Unofficial.")),
        _ => ("?", ""),
    }
}

/// A stream quality value ("320:mp3") in words.
fn quality(v: &str) -> String {
    match v.split_once(':') {
        Some((_, "")) | None => tr("Original").into(),
        Some((rate, "mp3")) => format!("MP3 {rate}"),
        Some((rate, "opus")) => format!("Opus {rate}"),
        Some((rate, format)) => format!("{rate} {format}"),
    }
}

/// Version, license and credits.
fn about(own: &Own) -> Vec<Section> {
    let version = Section {
        title: "nori".into(),
        rows: vec![
            info(tr("Version"), env!("CARGO_PKG_VERSION").into()),
            info(tr("nori is free software"), text::licence_line().into()),
            info(tr("Terminal client"), tr("ratatui over crossterm; covers through ratatui-image").into()),
            info(tr("Pictures drawn with"), own.protocol.clone()),
            info(tr("Data kept in"), own.data.clone()),
        ],
    };
    use nori_core::credits::{client_credits, core_credits, data_credits, Credit, CreditClient::Terminal};
    let credits = |list: Vec<Credit>| list.into_iter().map(|c| info(&c.name, format!("{} · {} · {}", c.what, c.copyright, c.licence))).collect();
    let groups = [(tr("The core"), core_credits(Terminal)), (tr("The terminal client"), client_credits(Terminal)), (tr("Data"), data_credits(Terminal))];
    [version].into_iter().chain(groups.into_iter().map(|(title, list)| section(title, credits(list)))).collect()
}

/// The value shown at a row's end (toggles are drawn by the ui).
pub fn row_value(row: &Row) -> String {
    match row {
        Row::Choice { shown, .. } => format!("‹ {shown} ›"),
        Row::Link { status, .. } => format!("{status} ›"),
        Row::Action { button, .. } => format!("[ {button} ]"),
        Row::Offer { status, .. } => format!("{status} ›"),
        Row::Plugin { on, .. } => format!("{} ›", text::on_off(*on)),
        Row::Button { title, .. } => format!("[ {title} ]"),
        Row::Text { shown, .. } => format!("{shown} ›"),
        _ => String::new(),
    }
}

/// A row's title and detail.
pub fn row_words(row: &Row) -> (String, String) {
    match row {
        Row::Toggle { title, detail, .. } | Row::Ranked { title, detail, .. } | Row::Info { title, detail, .. } => (title.clone(), detail.clone()),
        Row::Placed { title, .. } => (title.clone(), String::new()),
        Row::Choice { title, .. } | Row::Flags { title, .. } | Row::Link { title, .. } | Row::Text { title, .. } => (title.clone(), String::new()),
        Row::Plugin { title, detail, .. } | Row::Repo { title, detail, .. } | Row::Offer { title, detail, .. } => (title.clone(), detail.clone()),
        Row::Prose { .. } => (String::new(), String::new()),
        Row::Note { text } => (String::new(), text.clone()),
        Row::Action { title, detail, .. } => (title.clone(), detail.clone()),
        Row::Slider { label, .. } => (label.clone(), String::new()),
        // A folder's mark before its group, its members one step in under it.
        Row::Server { label, detail, fold, .. } => {
            let mark = match fold {
                Fold::Loose => "",
                Fold::Open => "▾ ",
                Fold::Shut => "▸ ",
                Fold::Member => "    ",
            };
            (format!("{mark}{label}"), detail.clone())
        }
        Row::Season { name, kanji, .. } => (format!("{kanji}  {name}"), String::new()),
        Row::Button { .. } => (String::new(), String::new()),
    }
}

/// Whether the row is live; inactive settings are drawn dimmed.
pub fn row_enabled(row: &Row) -> bool {
    match row {
        Row::Toggle { enabled, .. } | Row::Choice { enabled, .. } | Row::Action { enabled, .. } | Row::Ranked { enabled, .. } | Row::Placed { enabled, .. } | Row::Season { enabled, .. } | Row::Plugin { enabled, .. } => *enabled,
        _ => true,
    }
}

/// A slider's position (0 to 1) and whether it is centred.
pub fn slider_share(row: &Row) -> Option<(f32, bool)> {
    match row {
        Row::Slider { value, min, max, centred, .. } => Some((((value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0), *centred)),
        _ => None,
    }
}

// ---- the equalizer ----

/// Equalizer screen controls: toolbar, bands, then the rest of the chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EqRow {
    Enabled,
    /// Graphic or parametric.
    Mode,
    /// How many graphic bands.
    Layout,
    Presets,
    AutoPreamp,
    Preamp,
    Band(usize),
    /// A graphic slider.
    Slider(usize),
    AddBand,
    Reset,
    Balance,
    Mono,
    Limiter,
    Ceiling,
}

/// A parametric band's frequency step for [ and ], on the band scale (a sixth of an octave).
const FREQ_STEP: f32 = 1.0 / 60.0;
/// A parametric band's Q step for { and }.
const Q_STEP: f32 = 1.12;
/// The band kinds there are (`EqKind`).
const KINDS: i32 = 10;

/// The controls in ← → order.
pub fn eq_rows(p: &StoredPrefs) -> Vec<EqRow> {
    let graphic = p.eq_mode == EqMode::Graphic;
    let mut rows = vec![EqRow::Enabled, EqRow::Mode];
    if graphic {
        rows.push(EqRow::Layout);
    }
    rows.extend([EqRow::Presets, EqRow::AutoPreamp]);
    if p.eq_preamp_db.is_some() {
        rows.push(EqRow::Preamp);
    }
    if !graphic {
        rows.push(EqRow::AddBand);
    }
    rows.push(EqRow::Reset);
    if graphic {
        rows.extend((0..p.eq_graphic.len()).map(EqRow::Slider));
    } else {
        rows.extend((0..p.eq_bands.len()).map(EqRow::Band));
    }
    rows.extend([EqRow::Balance, EqRow::Mono, EqRow::Limiter]);
    if p.limiter {
        rows.push(EqRow::Ceiling);
    }
    rows
}

impl EqRow {
    /// Title and value.
    pub fn words(&self, p: &StoredPrefs) -> (String, String) {
        let on = |b: bool| (if b { "on" } else { "off" }).to_string();
        match *self {
            EqRow::Enabled => (tr("Equalizer").into(), on(p.eq_enabled)),
            EqRow::Mode => (tr("Kind").into(), if p.eq_mode == EqMode::Graphic { tr("graphic") } else { tr("parametric") }.into()),
            EqRow::Layout => (tr("Bands").into(), p.eq_graphic.len().to_string()),
            EqRow::Slider(i) => {
                let label = nori_core::dsp::graphic_bands(p.eq_graphic.len() as u32).get(i).map_or(0.0, |b| b.label_hz);
                (numbers::iso_band(label, POINT), format!("{} dB", numbers::signed_db(p.eq_graphic.get(i).copied().unwrap_or(0.0), POINT)))
            }
            EqRow::Presets => (tr("Presets").into(), String::new()),
            EqRow::AutoPreamp => (tr("Auto pre-amp").into(), on(p.eq_preamp_db.is_none())),
            EqRow::Preamp => (tr("Pre-amp").into(), text::preamp(p.eq_preamp_db.unwrap_or(0.0), false)),
            EqRow::Band(i) => {
                let b = p.eq_bands.get(i).copied().unwrap_or(nori_core::settings::band_from(0, 0.0, 0.0, 1.0, 0));
                (text::band(b.freq, nori_core::settings::band_mark(b.kind as i32, b.channel as i32)), format!("{} dB", numbers::signed_db(b.gain_db, POINT)))
            }
            EqRow::AddBand => (tr("Add a band").into(), String::new()),
            EqRow::Reset => (tr("Back to flat").into(), String::new()),
            EqRow::Balance => (tr("Balance").into(), text::balance(p.balance)),
            EqRow::Mono => (tr("Mono").into(), on(p.mono)),
            EqRow::Limiter => (tr("Limiter").into(), on(p.limiter)),
            EqRow::Ceiling => (tr("Limiter ceiling").into(), text::ceiling(p.limiter_threshold_db)),
        }
    }

    /// For a band fader: its index and gain.
    pub fn band(&self, p: &StoredPrefs) -> Option<(usize, f32)> {
        match *self {
            EqRow::Slider(i) => Some((i, *p.eq_graphic.get(i)?)),
            EqRow::Band(i) => Some((i, p.eq_bands.get(i)?.gain_db)),
            _ => None,
        }
    }

    /// Whether it is in the toolbar above the bands.
    pub fn above_bands(&self) -> bool {
        matches!(self, EqRow::Enabled | EqRow::Mode | EqRow::Layout | EqRow::Presets | EqRow::AutoPreamp | EqRow::Preamp | EqRow::AddBand | EqRow::Reset)
    }

    /// Its point dragged to `pos` across the curve and `db` (rounded to 0.5 dB): a graphic band only up
    /// or down; None if unchanged.
    pub fn place(&self, p: &StoredPrefs, pos: f32, db: f32) -> Option<Cmd> {
        let r = EQ_RANGES.gain;
        let db = ((db * 2.0).round() / 2.0).clamp(r.min, r.max);
        match *self {
            EqRow::Slider(i) => (p.eq_graphic.get(i).copied()? != db).then_some(Cmd::Graphic(i as u32, db)),
            EqRow::Band(i) => {
                let b = *p.eq_bands.get(i)?;
                let gain_db = if b.kind.uses_gain() { db } else { b.gain_db };
                self.band_to(p, SoundBand { freq: nori_core::dsp::band_moved(b.freq, pos), gain_db, ..b })
            }
            _ => None,
        }
    }

    /// A parametric band's frequency a step up or down the band scale.
    pub fn shift(&self, p: &StoredPrefs, up: bool) -> Option<Cmd> {
        let b = self.parametric(p)?;
        let at = nori_core::dsp::band_position(b.freq) + if up { FREQ_STEP } else { -FREQ_STEP };
        self.band_to(p, SoundBand { freq: nori_core::dsp::band_freq_at(at), ..b })
    }

    /// A parametric band narrower (a higher Q or steeper slope) or wider.
    pub fn width(&self, p: &StoredPrefs, narrower: bool) -> Option<Cmd> {
        let b = self.parametric(p)?;
        let q = if narrower { b.q * Q_STEP } else { b.q / Q_STEP };
        self.band_to(p, SoundBand { q: ((q * 100.0).round() / 100.0).clamp(EQ_RANGES.q.min, EQ_RANGES.q.max), ..b })
    }

    /// A parametric band's next kind, or next side (both, left, right).
    pub fn cycle(&self, p: &StoredPrefs, side: bool) -> Option<Cmd> {
        let b = self.parametric(p)?;
        let (kind, channel) = if side { (b.kind as i32, (b.channel as i32 + 1) % 3) } else { ((b.kind as i32 + 1) % KINDS, b.channel as i32) };
        self.band_to(p, nori_core::settings::band_from(kind, b.freq, b.gain_db, b.q, channel))
    }

    fn parametric(&self, p: &StoredPrefs) -> Option<SoundBand> {
        match *self {
            EqRow::Band(i) => p.eq_bands.get(i).copied(),
            _ => None,
        }
    }

    /// Band `self` set to `to`; None if that is how it is.
    fn band_to(&self, p: &StoredPrefs, to: SoundBand) -> Option<Cmd> {
        let EqRow::Band(i) = *self else { return None };
        (p.eq_bands.get(i)? != &to).then_some(Cmd::Band(i as u32, to))
    }

    /// Whether a single click activates it.
    pub fn clicks(&self) -> bool {
        matches!(self, EqRow::Enabled | EqRow::Mode | EqRow::Presets | EqRow::AutoPreamp | EqRow::AddBand | EqRow::Reset | EqRow::Mono | EqRow::Limiter)
    }

    /// Chip label.
    pub fn chip(&self, p: &StoredPrefs) -> String {
        let (title, value) = self.words(p);
        match self {
            EqRow::Enabled => (if p.eq_enabled { tr("Equalizer on") } else { tr("Equalizer off") }).into(),
            EqRow::Presets => tr("Presets").into(),
            EqRow::AddBand => tr("Add a band").into(),
            EqRow::Reset => tr("Flat").into(),
            EqRow::Mode => (if p.eq_mode == EqMode::Graphic { tr("Graphic") } else { tr("Parametric") }).into(),
            EqRow::Layout => tr("{value} bands").replace("{value}", &(p.eq_graphic.len()).to_string()),
            _ => format!("{} {}", title.trim(), value),
        }
    }

    /// ↑ or ↓ on it; None when the value would not change, so a key held at a range end sends nothing.
    pub fn step(&self, p: &StoredPrefs, up: bool) -> Option<Cmd> {
        let d = if up { 0.5 } else { -0.5 };
        let r = EQ_RANGES;
        let level = |level: EqLevel, was: f32, to: f32| (to != was).then_some(Cmd::Level(level, to));
        match *self {
            EqRow::Enabled => (p.eq_enabled != up).then_some(Cmd::Setting("eq".into(), up.to_string())),
            EqRow::Mode => {
                let want = if up { EqMode::Graphic } else { EqMode::Parametric };
                (p.eq_mode != want).then(|| Cmd::Setting("eqMode".into(), if up { "GRAPHIC" } else { "PARAMETRIC" }.into()))
            }
            EqRow::Layout => {
                let at = nori_core::dsp::graphic::LAYOUTS.iter().position(|n| *n == p.eq_graphic.len()).unwrap_or(0);
                let to = if up { (at + 1).min(nori_core::dsp::graphic::LAYOUTS.len() - 1) } else { at.saturating_sub(1) };
                (to != at).then(|| Cmd::Setting("eqLayout".into(), nori_core::dsp::graphic::LAYOUTS[to].to_string()))
            }
            EqRow::Slider(i) => {
                let was = *p.eq_graphic.get(i)?;
                let to = (was + d).clamp(r.gain.min, r.gain.max);
                (to != was).then_some(Cmd::Graphic(i as u32, to))
            }
            EqRow::Mono => (p.mono != up).then_some(Cmd::Setting("mono".into(), up.to_string())),
            EqRow::Limiter => (p.limiter != up).then_some(Cmd::Setting("limiter".into(), up.to_string())),
            EqRow::AutoPreamp => (p.eq_preamp_db.is_none() != up).then_some(Cmd::Sound(SoundToolCmd::AutoPreamp(up))),
            EqRow::Preamp => {
                let was = p.eq_preamp_db.unwrap_or(0.0);
                level(EqLevel::Preamp, was, (was + d).clamp(r.preamp.min, r.preamp.max))
            }
            EqRow::Band(i) => {
                let b = *p.eq_bands.get(i)?;
                let gain_db = (b.gain_db + d).clamp(r.gain.min, r.gain.max);
                (gain_db != b.gain_db).then_some(Cmd::Band(i as u32, SoundBand { gain_db, ..b }))
            }
            EqRow::Balance => level(EqLevel::Balance, p.balance, (p.balance + d / 10.0).clamp(r.balance.min, r.balance.max)),
            EqRow::Ceiling => level(EqLevel::Limiter, p.limiter_threshold_db, (p.limiter_threshold_db + d).clamp(r.limiter.min, r.limiter.max)),
            EqRow::Presets | EqRow::AddBand | EqRow::Reset => None,
        }
    }

    /// Enter.
    pub fn open(&self, p: &StoredPrefs) -> Option<Cmd> {
        match *self {
            EqRow::Enabled => Some(Cmd::Setting("eq".into(), (!p.eq_enabled).to_string())),
            EqRow::Mode => self.step(p, p.eq_mode != EqMode::Graphic),
            EqRow::Mono => Some(Cmd::Setting("mono".into(), (!p.mono).to_string())),
            EqRow::Limiter => Some(Cmd::Setting("limiter".into(), (!p.limiter).to_string())),
            EqRow::AutoPreamp => Some(Cmd::Sound(SoundToolCmd::AutoPreamp(p.eq_preamp_db.is_some()))),
            EqRow::AddBand => Some(Cmd::Sound(SoundToolCmd::AddBand(1000.0, 0.0))),
            EqRow::Reset => Some(Cmd::Sound(SoundToolCmd::ResetBands)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Day = Day { month: 10, day: 19, southern: false };

    #[test]
    fn the_look_picks_a_season_and_follows_the_calendar_under_it() {
        let look = |season, theme| {
            let prefs = StoredPrefs { season, theme, ..StoredPrefs::default() };
            let state = settings_model::state(&prefs, settings_model::Output::default(), &nori_core::settings_store::Settings::default().model);
            page(Gid::Core(SettingsPage::Look), &prefs, &state, &Facts::default(), &Own { paint: true, dark: true, ..Own::default() }, DAY).sections
        };
        // The seasons first, under their own title, each its value, whether it is worn and picked.
        let seasons = |sections: &[Section]| -> Vec<(String, bool, bool)> {
            assert_eq!(sections[0].title, SEASON);
            sections[0].rows.iter().filter_map(|r| match r {
                Row::Season { value, worn, picked, .. } => Some((value.clone(), *worn, *picked)),
                _ => None,
            }).collect()
        };
        let follow = |sections: &[Section]| match sections[0].rows.last() {
            Some(Row::Toggle { switch: Switch::Stores(name, value), title, on, detail, .. }) if name == "season" && title == "Follow the calendar" => (value.clone(), *on, detail.clone()),
            other => panic!("{other:?}"),
        };
        let following = look(ThemeSeason::Follow, nori_core::settings::ThemeMode::Dark);
        let s = |v: &str, worn, picked| (v.to_string(), worn, picked);
        assert_eq!(seasons(&following), [s("SPRING", false, false), s("SUMMER", false, false), s("AUTUMN", true, false), s("WINTER", false, false)], "the calendar's worn, none picked");
        assert_eq!(follow(&following), ("AUTUMN".into(), true, "Winter comes in on November 7".into()), "off keeps the calendar's");
        let winter = look(ThemeSeason::Winter, nori_core::settings::ThemeMode::Dark);
        assert_eq!(seasons(&winter)[3], s("WINTER", true, true));
        let (value, on, detail) = follow(&winter);
        assert_eq!((value.as_str(), on, detail.as_str()), ("FOLLOW", false, ""));
        // Each in its theme's accent, dark as the interface is.
        let accent = |sections: &[Section]| match &sections[0].rows[1] {
            Row::Season { accent, .. } => *accent,
            other => panic!("{other:?}"),
        };
        let summer = nori_look::theme::palette(Some(nori_look::theme::Season::Summer), DAY.month, DAY.day, false, true, false);
        assert_eq!(accent(&winter), summer.accent);
        // Picking a season stops following; the one picked asks nothing.
        let mut v = SettingsView { pages: Some(vec![Page { title: String::new(), summary: String::new(), sections: winter }]), ..SettingsView::default() };
        v.row.at = 2;
        assert!(matches!(v.open(), Some(Opened::Cmds(c)) if c == [Cmd::Setting("season".into(), "SPRING".into())]));
        v.row.at = 5;
        assert!(v.open().is_none());
        // Then the appearance (its four modes on view) and language.
        let theme = &following[1];
        assert!(
            matches!(
                &theme.rows[..],
                [Row::Choice { title, options, chips: true, .. }, Row::Choice { title: lang_title, options: lang_opts, .. }]
                    if title == "Appearance"
                        && options.iter().map(|o| o.0.as_str()).collect::<Vec<_>>() == ["System", "Day", "Night", "Midnight"]
                        && lang_title == "Language"
                        && lang_opts.iter().map(|o| o.0.as_str()).collect::<Vec<_>>() == ["System", "English", "Español", "Polski"]
            ),
            "{theme:?}"
        );
    }

    /// Without a server's settings a profile shows this computer's: the profiles, sound, look and caches,
    /// but nothing of the account's or the server's.
    #[test]
    fn a_profile_without_server_settings_sees_only_this_computers() {
        let prefs = StoredPrefs { servers: vec![nori_core::settings::SavedServer { id: "a".into(), ..Default::default() }], active_server_id: "a".into(), ..StoredPrefs::default() };
        let state = settings_model::state(&prefs, settings_model::Output::default(), &nori_core::settings_store::Settings::default().model);
        let titles = |rules: nori_core::browse::ProfileRules| -> Vec<String> {
            let facts = Facts { folders: vec![MusicFolder { id: "1".into(), name: "A".into() }, MusicFolder { id: "2".into(), name: "B".into() }], rules, ..Facts::default() };
            let pages = GROUPS.iter().map(|g| page(g.id, &prefs, &state, &facts, &Own::default(), DAY));
            pages.flat_map(|p| p.sections.into_iter().flat_map(|s| std::iter::once(s.title.clone()).chain(s.rows.iter().map(|r| row_words(r).0)).collect::<Vec<_>>())).collect()
        };
        let account_rules = nori_core::browse::profile_rules();
        let account = titles(account_rules.clone());
        let own = [SettingsPart::ServerOptions, SettingsPart::Library, SettingsPart::Downloads];
        let bare = titles(nori_core::browse::ProfileRules { settings: account_rules.settings.iter().copied().filter(|p| !own.contains(p)).collect(), ..account_rules.clone() });
        for kept in ["Accounts", "Streaming quality", "Streamed music", "Appearance"] {
            assert!(account.iter().any(|t| t == kept) && bare.iter().any(|t| t == kept), "{kept}");
        }
        for gone in ["Quality for downloads", "Downloads"] {
            assert!(account.iter().any(|t| t == gone) && !bare.iter().any(|t| t == gone), "{gone}");
        }
        assert!(bare.len() < account.len());
    }

    fn every_row(prefs: &StoredPrefs) -> Vec<(&'static str, Row)> {
        let facts = Facts { folders: vec![MusicFolder { id: "1".into(), name: "A".into() }, MusicFolder { id: "2".into(), name: "B".into() }], ..Facts::default() };
        every_row_with(prefs, &facts)
    }

    #[test]
    fn storage_counts_every_profiles_downloads_and_names_each() {
        let server = |id: &str, name: &str| nori_core::settings::SavedServer { id: id.into(), name: name.into(), ..Default::default() };
        let prefs = StoredPrefs { servers: vec![server("a", "Home"), server("b", "Away")], active_server_id: "a".into(), ..StoredPrefs::default() };
        let storage = Storage {
            downloads: 3_000_000,
            all_download_songs: 5,
            download_profiles: vec![("a".into(), 2_000_000), ("b".into(), 1_000_000)],
            ..Storage::default()
        };
        let stored = |storage: Storage| {
            let facts = Facts { storage, ..Facts::default() };
            every_row_with(&prefs, &facts).into_iter().map(|(_, r)| row_words(&r)).find(|(t, _)| t.starts_with("Stored on this device")).unwrap().1
        };
        let both = stored(storage.clone());
        assert!(both.contains("5 downloads"), "{both}");
        assert!(both.contains("Home 1.9 MB") && both.contains("Away 977 KB"), "{both}");
        let one = stored(Storage { download_profiles: vec![("a".into(), 3_000_000)], ..storage });
        assert!(!one.contains("Home"), "one profile needs no split: {one}");
    }

    fn every_row_with(prefs: &StoredPrefs, facts: &Facts) -> Vec<(&'static str, Row)> {
        let state = settings_model::state(prefs, settings_model::Output::default(), &nori_core::settings_store::Settings::default().model);
        GROUPS
            .iter()
            .flat_map(|g| page(g.id, prefs, &state, facts, &Own::default(), DAY).sections.into_iter().flat_map(move |s| s.rows.into_iter().map(move |r| (g.title, r))))
            .collect()
    }

    /// Settings that open every row there is.
    fn everything_on() -> StoredPrefs {
        let server = nori_core::settings::SavedServer { id: "a".into(), url: "https://a".into(), alt_url: "https://b".into(), ..Default::default() };
        StoredPrefs {
            auto_mix: nori_core::settings::AutoMixMode::Dj,
            auto_fill: Some(nori_core::settings::AutoFillKind::Songs),
            compressor: Some(nori_core::settings::CompressorPreset::Light),
            replay_gain: nori_core::settings::GainMode::Track,
            lyrics_online: true,
            third_party_lookups: true,
            servers: vec![server],
            active_server_id: "a".into(),
            ..StoredPrefs::default()
        }
    }

    #[test]
    fn rows_and_labels() {
        let prefs = everything_on();
        let rows = every_row(&prefs);
        assert!(rows.len() > 40, "rows: {}", rows.len());
        for (group, row) in &rows {
            let mut v = SettingsView { pages: Some(vec![Page { title: group.to_string(), summary: String::new(), sections: vec![Section { title: String::new(), rows: vec![row.clone()] }] }]), ..Default::default() };
            v.row.at = 1;
            match row {
                Row::Toggle { switch: Switch::Setting(name), enabled: true, .. } => {
                    let Some(Opened::Cmds(c)) = v.open() else { panic!("{name} does not switch") };
                    assert!(matches!(&c[0], Cmd::Setting(n, _) if n == name), "{name}");
                }
                Row::Choice { target: Target::Setting(name), enabled: true, options, .. } => {
                    let Some(Opened::Overlay(Overlay::Picker { target: picked, options: shown, .. })) = v.open() else { panic!("{name} offers no choice") };
                    assert_eq!(picked, Target::Setting(name.clone()));
                    assert_eq!(shown.len(), options.len());
                    let steps = [v.step(true), v.step(false)].concat();
                    assert!(steps.iter().all(|c| matches!(c, Cmd::Setting(n, _) if n == name)), "{name}");
                    for (_, value) in options {
                        assert!(nori_core::settings::set_by_name(&prefs, name, value).is_some(), "{name} = {value}");
                    }
                }
                Row::Slider { target, label, .. } => {
                    let c = v.step(true);
                    let sent = match (&c[..], target) {
                        ([Cmd::Level(l, _)], Target::Level(to)) => l == to,
                        ([Cmd::Setting(n, _)], Target::Setting(name)) => n == name,
                        _ => false,
                    };
                    assert!(sent, "{label}");
                }
                _ => {}
            }
        }

        // Choice labels.
        let d = StoredPrefs::default();
        let rows = every_row(&d);
        let shown = |name: &str| {
            rows.iter()
                .find_map(|(_, r)| match r {
                    Row::Choice { target: Target::Setting(n), shown, .. } if n == name => Some(shown.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no {name}"))
        };
        assert_eq!(shown("replayGain"), "Auto");
        assert_eq!(shown("wifi"), "Original");
        assert_eq!(shown("crossfadeSec"), "Off");
        assert_eq!((quality("320:mp3"), quality("128:opus")), ("MP3 320".to_string(), "Opus 128".to_string()));

        // Phone only settings hidden.
        let names: Vec<String> = every_row(&everything_on())
            .into_iter()
            .filter_map(|(_, r)| match r {
                Row::Toggle { switch: Switch::Setting(name), .. } | Row::Choice { target: Target::Setting(name), .. } => Some(name),
                _ => None,
            })
            .collect();
        for phone in ["swipeLeft", "swipeRight", "tapAction", "offload", "bitPerfect", "lyricsKeepScreenOn", "motion", "soundBypass", "altMaxBitRate"] {
            assert!(!names.iter().any(|n| n == phone), "{phone} offered in a terminal");
        }
    }

    #[test]
    fn music_folders_switch_from_all() {
        let server = nori_core::settings::SavedServer { id: "a".into(), ..Default::default() };
        let prefs = StoredPrefs { servers: vec![server], active_server_id: "a".into(), ..StoredPrefs::default() };
        let state = settings_model::state(&prefs, settings_model::Output::default(), &nori_core::settings_store::Settings::default().model);
        let facts = Facts { folders: vec![MusicFolder { id: "1".into(), name: "A".into() }, MusicFolder { id: "2".into(), name: "B".into() }], ..Facts::default() };
        let page = page(Gid::Core(SettingsPage::Servers), &prefs, &state, &facts, &Own::default(), DAY);
        let folders = page.sections.iter().find(|s| s.rows.iter().any(|r| matches!(r, Row::Toggle { switch: Switch::Stores(n, _), .. } if n == "musicFolders"))).unwrap();
        let switches: Vec<_> = folders.rows.iter().map(|r| match r {
            Row::Toggle { switch: Switch::Stores(name, value), title, on, .. } => (name.as_str(), value.as_str(), title.as_str(), *on),
            other => panic!("{other:?}"),
        }).collect();
        assert_eq!(switches, [("musicFolders", "2", "A", true), ("musicFolders", "1", "B", true)]);
    }

    /// The page `to` opens from Appearance, with its lines, for the profile `prefs` and the `facts`.
    fn opened(v: &mut SettingsView, prefs: &StoredPrefs, facts: Facts, to: PluginPage) -> Vec<Row> {
        v.facts = facts;
        let pages = v.pages(prefs).to_vec();
        let link = SettingsView::lines(&pages).iter().position(|l| matches!(l, Line::Row(Row::Link { action: Act::Page(p), .. }) if *p == to)).expect("Appearance opens it");
        v.row.at = link;
        assert!(matches!(v.open(), Some(Opened::Plugins(p)) if p == to));
        v.enter(to, prefs);
        SettingsView::lines(v.pages(prefs)).into_iter().filter_map(|l| if let Line::Row(r) = l { Some(r.clone()) } else { None }).collect()
    }

    /// Selects the first row of the open page that `is`, and returns it.
    fn select(v: &mut SettingsView, prefs: &StoredPrefs, is: impl Fn(&Row) -> bool) -> Row {
        let pages = v.pages(prefs).to_vec();
        let at = SettingsView::lines(&pages).iter().position(|l| matches!(l, Line::Row(r) if is(r))).expect("the row is on the page");
        v.row.at = at;
        v.selected().cloned().unwrap()
    }

    #[test]
    fn home_sections_are_a_page_appearance_opens() {
        use nori_core::settings::{HomeKind, HomeSection};
        let server = SavedServer { id: "s".into(), home_sections: Some([HomeKind::Recent, HomeKind::Newest].map(HomeSection::new).to_vec()), ..SavedServer::default() };
        let prefs = StoredPrefs { servers: vec![server], active_server_id: "s".into(), ..StoredPrefs::default() };
        let mut v = SettingsView::default();
        let rows = opened(&mut v, &prefs, Facts::default(), PluginPage::HomeSections);
        assert_eq!(rows.iter().filter(|r| matches!(r, Row::Placed { on: true, .. })).count(), 2);
        // The second moves up over the first; nothing is below it. d hides it, enter opens its page.
        select(&mut v, &prefs, |r| matches!(r, Row::Placed { item: Placed::Home(HomeKind::Newest), .. }));
        assert_eq!(v.step(false), [Cmd::Home(HomeEdit::Place { kind: HomeKind::Newest, over: HomeKind::Recent })]);
        assert_eq!(v.step(true), [], "nothing below it");
        assert_eq!(v.hide_here(), Some(Cmd::Home(HomeEdit::Remove { kind: HomeKind::Newest })));
        assert!(matches!(v.open(), Some(Opened::Plugins(PluginPage::HomeSection(HomeKind::Newest)))));
        // A section not shown is shown by enter, and by neither d nor a move over another.
        select(&mut v, &prefs, |r| matches!(r, Row::Placed { item: Placed::Home(HomeKind::Random), on: false, .. }));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Home(HomeEdit::Add { kind: HomeKind::Random })]);
        assert_eq!(v.hide_here(), None);
        // Adding asks what Home can add.
        select(&mut v, &prefs, |r| matches!(r, Row::Button { action: Act::AddHomeSection, .. }));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Load(crate::backend::Req::HomeAdditions)]);
    }

    #[test]
    fn a_playlist_section_is_called_by_its_playlist() {
        use nori_core::settings::{HomeKind, HomeSection};
        let kind = HomeKind::Playlist { key: nori_core::ItemKey::from_text("pl-1") };
        let server = SavedServer { id: "s".into(), home_sections: Some(vec![HomeSection::new(kind.clone())]), ..SavedServer::default() };
        let prefs = StoredPrefs { servers: vec![server], active_server_id: "s".into(), ..StoredPrefs::default() };
        let mut v = SettingsView::default();
        let named = Facts { home_names: vec![(kind.clone(), "Road trip".into())], ..Facts::default() };
        let rows = opened(&mut v, &prefs, named, PluginPage::HomeSections);
        assert!(rows.iter().any(|r| matches!(r, Row::Placed { title, on: true, .. } if title == "Road trip")), "{rows:#?}");
        v.enter(PluginPage::HomeSection(kind), &prefs);
        assert_eq!(v.pages(&prefs)[0].title, "Road trip", "its page is called so too");
    }

    #[test]
    fn a_home_sections_page_sets_its_layout_and_size_and_hides_it() {
        use nori_core::settings::{HomeKind, HomeLayout, HomeSection, HomeSize};
        let server = SavedServer { id: "s".into(), home_sections: Some(vec![HomeSection::new(HomeKind::Recent), HomeSection::new(HomeKind::Genre { name: "Jazz".into() })]), ..SavedServer::default() };
        let prefs = StoredPrefs { servers: vec![server], active_server_id: "s".into(), ..StoredPrefs::default() };
        let mut v = SettingsView::default();
        v.enter(PluginPage::HomeSection(HomeKind::Recent), &prefs);
        let layout = select(&mut v, &prefs, |r| matches!(r, Row::Choice { target: Target::HomeLayout(_), .. }));
        // Each layout the kind has is one of its choices, stored by its place among them.
        let Row::Choice { options, .. } = &layout else { panic!() };
        let kinds = nori_core::settings::home_layouts(HomeKind::Recent);
        assert_eq!(options.len(), kinds.len());
        let next = kinds.iter().position(|l| *l != HomeLayout::Shelf).unwrap();
        assert_eq!(Target::HomeLayout(HomeKind::Recent).cmd(next.to_string()), Some(Cmd::Home(HomeEdit::Layout { kind: HomeKind::Recent, layout: kinds[next] })));
        assert_eq!(Target::HomeSize(HomeKind::Recent).cmd("2".into()), Some(Cmd::Home(HomeEdit::Size { kind: HomeKind::Recent, size: HomeSize::Forty })));
        select(&mut v, &prefs, |r| matches!(r, Row::Button { action: Act::HideHomeSection(_), .. }));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Home(HomeEdit::Remove { kind: HomeKind::Recent })]);
        // Once the section is gone from the profile, its page closes.
        let without = StoredPrefs { servers: vec![SavedServer { id: "s".into(), home_sections: Some(vec![HomeSection::new(HomeKind::Newest)]), ..SavedServer::default() }], active_server_id: "s".into(), ..StoredPrefs::default() };
        v.home_section_gone(&without);
        assert_eq!(v.depth(), 0);
    }

    #[test]
    fn library_sections_are_a_page_appearance_opens() {
        use nori_core::settings::LibrarySection::*;
        let server = SavedServer { id: "s".into(), library_sections: Some(vec![Songs, Albums]), ..SavedServer::default() };
        let prefs = StoredPrefs { servers: vec![server], active_server_id: "s".into(), ..StoredPrefs::default() };
        let mut facts = Facts::default();
        facts.rules.sections = vec![Albums, Artists, Songs];
        let mut v = SettingsView::default();
        let rows = opened(&mut v, &prefs, facts, PluginPage::LibrarySections);
        let shown: Vec<_> = rows.iter().filter_map(|r| match r { Row::Placed { item: Placed::Library(s), on: true, .. } => Some(*s), _ => None }).collect();
        assert_eq!(shown, [Songs, Albums], "the profile's list, in its order");
        select(&mut v, &prefs, |r| matches!(r, Row::Placed { item: Placed::Library(Albums), .. }));
        assert_eq!(v.step(false), [Cmd::Setting("librarySectionPlace".into(), "ALBUMS:SONGS".into())]);
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("librarySection:ALBUMS".into(), "false".into())], "enter switches it off");
        select(&mut v, &prefs, |r| matches!(r, Row::Placed { item: Placed::Library(Artists), on: false, .. }));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("librarySection:ARTISTS".into(), "true".into())]);
    }

    #[test]
    fn player_controls_are_a_page_appearance_opens() {
        use nori_core::settings::PlayerControl::*;
        let prefs = StoredPrefs { player_controls: vec![Queue, Favorite], ..StoredPrefs::default() };
        let mut v = SettingsView::default();
        let rows = opened(&mut v, &prefs, Facts::default(), PluginPage::PlayerControls);
        let shown: Vec<_> = rows.iter().filter_map(|r| match r { Row::Ranked { moves: "playerControlMove", id, .. } => Some(id.clone()), _ => None }).collect();
        assert_eq!(shown, ["QUEUE", "FAVORITE"]);
        select(&mut v, &prefs, |r| matches!(r, Row::Ranked { id, .. } if id == "FAVORITE"));
        assert_eq!(v.step(false), [Cmd::Setting("playerControlMove".into(), "FAVORITE:-1".into())]);
        select(&mut v, &prefs, |r| matches!(r, Row::Toggle { switch: Switch::Setting(n), on: false, .. } if n == "playerControl:LYRICS"));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("playerControl:LYRICS".into(), "true".into())]);
    }

    #[test]
    fn columns_are_a_page_appearance_opens() {
        use nori_core::settings::SongColumn;
        let prefs = StoredPrefs { song_columns: vec![SongColumn::Year, SongColumn::Title, SongColumn::Artist], ..StoredPrefs::default() };
        let mut v = SettingsView::default();
        let pages = v.pages(&prefs).to_vec();
        let lines = SettingsView::lines(&pages);
        let link = lines.iter().position(|l| matches!(l, Line::Row(Row::Link { action: Act::Page(PluginPage::Columns), .. }))).expect("Appearance opens them");
        v.row.at = link;
        assert!(matches!(v.open(), Some(Opened::Plugins(PluginPage::Columns))));
        v.enter(PluginPage::Columns, &prefs);
        let pages = v.pages(&prefs).to_vec();
        let lines = SettingsView::lines(&pages);
        let shown: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| matches!(l, Line::Row(Row::Ranked { moves: "columnMove", .. }))).map(|(i, _)| i).collect();
        assert_eq!(shown.len(), 3);
        // A shown column moves, and switches off where it stands.
        v.row.at = shown[2];
        assert_eq!(v.step(false), [Cmd::Setting("columnMove".into(), "ARTIST:-1".into())]);
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("column:ARTIST".into(), "false".into())]);
        // A column not shown comes back.
        let hidden = lines.iter().position(|l| matches!(l, Line::Row(Row::Toggle { switch: Switch::Setting(n), on: false, .. }) if n == "column:ALBUM")).expect("a column not shown");
        v.row.at = hidden;
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("column:ALBUM".into(), "true".into())]);
        // Reset asks for the defaults.
        let reset = lines.iter().position(|l| matches!(l, Line::Row(Row::Button { action: Act::ResetColumns, .. }))).expect("reset");
        v.row.at = reset;
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert_eq!(c, [Cmd::Setting("columnReset".into(), String::new())]);
    }

    #[test]
    fn lyrics_sources_move_and_switch() {
        // Two are switched off: one without a key, one whose key is optional.
        let d = StoredPrefs::default();
        let prefs = StoredPrefs { lyrics_online: true, third_party_lookups: true, lyrics_on: d.lyrics_on.iter().filter(|s| !["UNISON", "BETTER_LYRICS"].contains(&s.name())).copied().collect(), ..d };
        let mut v = SettingsView::default();
        let pages = v.pages(&prefs).to_vec();
        let lines = SettingsView::lines(&pages);
        let ranked: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| matches!(l, Line::Row(Row::Ranked { moves: "lyricsMove", .. }))).map(|(i, _)| i).collect();
        assert_eq!(ranked.len(), nori_core::lyrics_sources::LyricsService::ALL.len());
        assert!(lines.iter().all(|l| !matches!(l, Line::Row(Row::Ranked { title, .. }) if title == "?")), "every service has a name");
        let off = *ranked.iter().find(|i| matches!(lines[**i], Line::Row(Row::Ranked { on: false, asks_key: false, key: KeyAction::None, .. }))).unwrap();
        let Line::Row(Row::Ranked { id, name, .. }) = lines[off] else { unreachable!() };
        let (id, name) = (id.clone(), name.clone());
        v.row.at = off;
        assert!(matches!(&v.step(false)[..], [Cmd::Setting(n, value)] if n == "lyricsMove" && *value == format!("{id}:-1")));
        let Some(Opened::Cmds(c)) = v.open() else { panic!() };
        assert!(matches!(&c[..], [Cmd::Setting(n, value)] if *n == name && value == "true"));
        // A service that needs a key asks for it when switched on.
        let keyed = *ranked.iter().find(|i| matches!(lines[**i], Line::Row(Row::Ranked { asks_key: true, on: false, .. }))).unwrap();
        v.row.at = keyed;
        let Some(Opened::Overlay(Overlay::Input { target: Target::Setting(name), secret: true, .. })) = v.open() else { panic!("no key asked") };
        assert!(name.starts_with("lyricsKey:"), "{name}");
        // One whose key is optional switches on without a prompt; its key is added on its own key.
        let optional = *ranked.iter().find(|i| matches!(lines[**i], Line::Row(Row::Ranked { key: KeyAction::Add, on: false, .. }))).unwrap();
        v.row.at = optional;
        assert!(matches!(v.open(), Some(Opened::Cmds(c)) if matches!(&c[..], [Cmd::Setting(n, on)] if n.starts_with("lyricsService:") && on == "true")));
        assert!(matches!(v.key(), Some(Overlay::Input { target: Target::Setting(name), .. }) if name.starts_with("lyricsKey:")));
        v.row.at = off;
        assert!(v.key().is_none(), "a service without a key has none to add");
        // Third-party lookups off: the sources stay listed, grayed, and take no keys.
        let quiet = StoredPrefs { third_party_lookups: false, ..prefs };
        v.invalidate();
        let pages = v.pages(&quiet).to_vec();
        let lines = SettingsView::lines(&pages);
        assert!(lines.iter().any(|l| matches!(l, Line::Row(Row::Ranked { moves: "lyricsMove", .. }))));
        assert!(lines.iter().all(|l| !matches!(l, Line::Row(Row::Ranked { moves: "lyricsMove", enabled: true, .. }))));
        v.row.at = keyed;
        assert!(v.open().is_none() && v.step(true).is_empty(), "a grayed source does nothing");
    }

    #[test]
    fn sound_controls() {
        let p = StoredPrefs { eq_mode: EqMode::Graphic, ..StoredPrefs::default() };
        let rows = eq_rows(&p);
        assert_eq!(rows.iter().filter(|r| matches!(r, EqRow::Slider(_))).count(), 10);
        assert!(!rows.iter().any(|r| matches!(r, EqRow::Band(_) | EqRow::AddBand)), "no parametric bands on the graphic one");
        assert_eq!(EqRow::Slider(0).words(&p), ("31.5".to_string(), "+0.0 dB".to_string()));
        assert!(matches!(EqRow::Slider(3).step(&p, true), Some(Cmd::Graphic(3, v)) if v == 0.5));
        assert!(matches!(EqRow::Layout.step(&p, true), Some(Cmd::Setting(n, v)) if n == "eqLayout" && v == "15"));
        assert!(matches!(EqRow::Layout.step(&p, false), Some(Cmd::Setting(n, v)) if n == "eqLayout" && v == "5"));
        let five = StoredPrefs { eq_graphic: vec![0.0; 5], ..p.clone() };
        assert!(EqRow::Layout.step(&five, false).is_none(), "five is the fewest");
        assert_eq!(eq_rows(&five).iter().filter(|r| matches!(r, EqRow::Slider(_))).count(), 5);
        assert_eq!(EqRow::Slider(0).words(&five).0, "63");
        assert!(matches!(EqRow::Mode.open(&p), Some(Cmd::Setting(n, v)) if n == "eqMode" && v == "PARAMETRIC"));
        assert!(rows.contains(&EqRow::Layout));
        let parametric = eq_rows(&StoredPrefs { eq_mode: EqMode::Parametric, ..StoredPrefs::default() });
        assert!(parametric.contains(&EqRow::Mode) && !parametric.contains(&EqRow::Layout));

        // Parametric bands step in range.
        let prefs = StoredPrefs { eq_mode: EqMode::Parametric, eq_bands: (0..3).map(|i| SoundBand { kind: nori_core::EqKind::Peaking, freq: 100.0 * 10f32.powi(i), gain_db: 0.0, q: 1.0, channel: nori_core::settings::BandChannel::Both }).collect(), ..StoredPrefs::default() };
        let rows = eq_rows(&prefs);
        assert_eq!(rows.iter().filter(|r| matches!(r, EqRow::Band(_))).count(), prefs.eq_bands.len());
        let Some(Cmd::Band(0, b)) = EqRow::Band(0).step(&prefs, true) else { panic!() };
        assert_eq!(b.gain_db, prefs.eq_bands[0].gain_db + 0.5);
        let loud = StoredPrefs { eq_bands: prefs.eq_bands.iter().map(|b| SoundBand { gain_db: 12.0, ..*b }).collect(), ..prefs.clone() };
        assert_eq!(EqRow::Band(0).step(&loud, true), None, "held at the top of the core's range: nothing asked");
        let Some(Cmd::Band(_, b)) = EqRow::Band(0).step(&loud, false) else { panic!() };
        assert_eq!(b.gain_db, 11.5);
    }

}
