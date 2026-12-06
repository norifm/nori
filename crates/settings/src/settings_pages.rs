//! What each page of a client's settings screen lists: its sections and rows, which are shown and
//! live, and how deep each sits under the one above. Every client draws these and words them; which
//! settings a client offers and when a row applies are decided here once.

use crate::settings::{AlbumColumn, GainMode, HomeKind, HomeSection, LibrarySection, PlayerControl, PlaylistColumn, SongColumn, StoredPrefs};
use crate::settings_model::{value_of, SettingSpec, SettingsState};

/// Which client the settings are drawn by: each offers what its platform has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsClient {
    Phone,
    Desktop,
    Terminal,
}

/// The parts of the settings a profile opens (`nori_library::browse::ProfileRules::settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum SettingsPart {
    /// The saved profiles, to switch between.
    Profiles,
    /// Adding, editing and removing profiles, and the open server's own options (music folder, second
    /// address's bitrate, syncing its library).
    ServerOptions,
    /// Theme, motion and the screen.
    Look,
    /// Transitions, controls, the queue.
    Playback,
    Sound,
    Lyrics,
    /// The account's lists, playlists, search, history, scrobbling and remote control.
    Library,
    /// Streaming quality.
    Streaming,
    Downloads,
    /// The caches on this device.
    Storage,
    About,
}

/// A page of the settings, in the order the root lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsPage {
    Servers,
    Playing,
    Sound,
    Look,
    Lyrics,
    /// Every lyrics service in rank order, and their keys (reached from Lyrics on a phone).
    LyricsSources,
    /// Home's sections to show, hide and order, and to add (reached from Look). The phone draws its own.
    HomeSections,
    /// The song tables' columns to show, hide and order (reached from Look).
    Columns,
    /// The full player's controls to show, hide and order (reached from Look).
    PlayerControls,
    /// The open profile's Library sections to show, hide and order (reached from Look).
    LibrarySections,
    Library,
    Data,
    About,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 13] = {
        use SettingsPage::*;
        [Servers, Playing, Sound, Look, HomeSections, LibrarySections, Columns, PlayerControls, Lyrics, LyricsSources, Library, Data, About]
    };
}

/// A section of a page; the client words its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SectionId {
    Accounts,
    MusicFolders,
    ThisServer,
    Between,
    Queue,
    Equalizer,
    Effects,
    Volume,
    Output,
    Theme,
    Home,
    /// Home's sections shown, in order.
    HomeSections,
    /// Home's sections not shown.
    HomeHidden,
    /// The Library's sections shown, in order.
    LibrarySections,
    /// The Library's sections not shown.
    LibrarySectionsHidden,
    /// The song tables' columns shown, in order.
    Columns,
    /// The song tables' columns not shown.
    ColumnsHidden,
    /// The album tables' columns shown, in order (the desktop's).
    AlbumColumns,
    /// The album tables' columns not shown.
    AlbumColumnsHidden,
    /// The playlist tables' columns shown, in order (the desktop's).
    PlaylistColumns,
    /// The playlist tables' columns not shown.
    PlaylistColumnsHidden,
    /// The full player.
    Player,
    /// The full player's controls shown, in order.
    PlayerControls,
    /// The full player's controls not shown.
    PlayerControlsHidden,
    Screen,
    Motion,
    Display,
    Sources,
    AskedOrder,
    Lists,
    Search,
    History,
    Online,
    Devices,
    Streaming,
    Downloads,
    Storage,
    /// Making a backup and restoring one.
    Backup,
    Updates,
}

/// Another screen a row opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsLink {
    Equalizer,
    /// The phone's own sound effects panel.
    SystemEffects,
    HomeSections,
    LibrarySections,
    Columns,
    PlayerControls,
    LyricsSources,
    Downloads,
}

/// What a row's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsAction {
    SyncLibrary,
    DownloadLibrary,
    ClearStream,
    ClearCovers,
    ClearLyrics,
    AddServer,
    CheckUpdate,
    /// Saves the settings, sound profiles and plugins to a file, sealed with a password (nori-backup).
    MakeBackup,
    RestoreBackup,
    /// Puts the song tables' columns back to what a new install shows.
    ResetColumns,
    /// The same for the album tables' columns (the desktop's), `albumColumnReset`.
    ResetAlbumColumns,
    /// The same for the playlist tables' columns (the desktop's), `playlistColumnReset`.
    ResetPlaylistColumns,
    /// Asks which section to add to Home (`HomeEdit::Add`).
    AddHomeSection,
}

/// A line of explanation among the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsNote {
    /// Bit-perfect output takes transitions and effects out of the path.
    HeldByDac,
    /// What the USB DAC offers and plays (the phone's words).
    Dac,
    /// How the lyrics services are asked.
    LyricsSources,
}

/// What a row is.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RowItem {
    /// A setting, changed by its spec's name; `chips`: few values, all on view.
    Setting { spec: SettingSpec, value: String, chips: bool },
    Link { to: SettingsLink },
    Action { action: SettingsAction },
    Note { note: SettingsNote },
    /// What is stored on this device, by kind.
    Stored,
    /// `StoredPrefs::servers[index]`.
    Server { index: u32 },
    /// One of the active server's music folders (`PageFacts::folders[index]`): whether the library shows
    /// it, and the `musicFolders` value a tap sets.
    MusicFolder { index: u32, on: bool, tapped: String },
    /// `SettingsState::lyrics_sources[index]`, switched by `lyricsService:<id>` and moved by `lyricsMove`.
    LyricsSource { index: u32 },
    /// A section Home shows, edited by `Settings::home_edit`.
    HomeSection { section: HomeSection },
    /// A section Home doesn't show, shown by `HomeEdit::Add`.
    HomeHidden { kind: HomeKind },
    /// A section of the open profile's Library and whether the page shows it, switched by
    /// `librarySection:<name>` and moved by `librarySectionPlace`.
    LibrarySection { section: LibrarySection, on: bool },
    /// A song table column and whether the tables show it, switched by `column:<name>` and moved by
    /// `columnMove`.
    SongColumn { column: SongColumn, on: bool },
    /// An album table column and whether the tables show it, switched by `albumColumn:<name>` and moved
    /// by `albumColumnMove`.
    AlbumColumn { column: AlbumColumn, on: bool },
    /// A playlist table column and whether the tables show it, switched by `playlistColumn:<name>` and
    /// moved by `playlistColumnMove`.
    PlaylistColumn { column: PlaylistColumn, on: bool },
    /// A full player control and whether the player shows it, switched by `playerControl:<name>` and moved
    /// by `playerControlMove`.
    PlayerControl { control: PlayerControl, on: bool },
    /// The compressor's gain reduction, read from the player while the page is on screen.
    CompressionMeter,
    /// Changes made here the server has not taken: queued, and dropped since the profile opened.
    Unsent { waiting: u32, dropped: u32 },
}

/// One row: what it is, whether it is on the page now, whether it acts now, and its depth under the
/// row above (0: a row of its own).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SettingsRow {
    pub item: RowItem,
    pub shown: bool,
    pub enabled: bool,
    pub depth: u8,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SettingsSection {
    pub id: SectionId,
    pub rows: Vec<SettingsRow>,
}

/// What a page depends on besides the settings, from the device.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PageFacts {
    /// The parts of the settings the open profile offers.
    pub parts: Vec<SettingsPart>,
    /// Drawn on a car's own screen.
    pub car: bool,
    /// The active server's music folders, by id.
    pub folders: Vec<String>,
    /// The Library sections the open profile offers (`ProfileRules::sections`).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub library_sections: Vec<LibrarySection>,
    /// Songs in the offline index.
    pub indexed_songs: u32,
    pub syncing: bool,
    pub stream_bytes: i64,
    pub cover_bytes: i64,
    pub lyrics_bytes: i64,
    /// A cache is being cleared.
    pub storage_busy: bool,
    /// Changes waiting for the server, and dropped unsent since the profile opened.
    pub unsent_waiting: u32,
    pub unsent_dropped: u32,
    /// A nightly build: it follows the nightlies whatever the beta switch says.
    pub nightly: bool,
    /// A store installed it (F-Droid, Flathub, Nix): its updates come from there, and nori checks for none.
    pub store: bool,
}

/// The pages `client` has, in the order the root lists them; those the profile opens.
pub fn pages(client: SettingsClient, parts: &[SettingsPart]) -> Vec<SettingsPage> {
    let offered = |p: SettingsPage| !matches!(p, SettingsPage::HomeSections | SettingsPage::LibrarySections | SettingsPage::Columns | SettingsPage::PlayerControls) && match client {
        SettingsClient::Phone => true,
        SettingsClient::Desktop | SettingsClient::Terminal => p != SettingsPage::LyricsSources,
    };
    SettingsPage::ALL.into_iter().filter(|p| !page_parts(*p).iter().all(|part| !parts.contains(part)) && offered(*p)).collect()
}

fn page_parts(page: SettingsPage) -> &'static [SettingsPart] {
    use SettingsPart::*;
    match page {
        SettingsPage::Servers => &[Profiles],
        SettingsPage::Playing => &[Playback],
        SettingsPage::Sound => &[Sound],
        SettingsPage::Look | SettingsPage::HomeSections | SettingsPage::LibrarySections | SettingsPage::Columns | SettingsPage::PlayerControls => &[Look],
        SettingsPage::Lyrics | SettingsPage::LyricsSources => &[Lyrics],
        SettingsPage::Library => &[Library],
        SettingsPage::Data => &[Streaming, Downloads, Storage],
        SettingsPage::About => &[About],
    }
}

/// Builds a page's rows.
struct Page<'a> {
    p: &'a StoredPrefs,
    s: &'a SettingsState,
    f: &'a PageFacts,
    client: SettingsClient,
    specs: Vec<SettingSpec>,
}

fn row(item: RowItem) -> SettingsRow {
    SettingsRow { item, shown: true, enabled: true, depth: 0 }
}

impl SettingsRow {
    fn shown(self, shown: bool) -> Self {
        SettingsRow { shown, ..self }
    }
    fn enabled(self, enabled: bool) -> Self {
        SettingsRow { enabled, ..self }
    }
    fn under(self) -> Self {
        SettingsRow { depth: 1, ..self }
    }
}

impl Page<'_> {
    fn setting(&self, name: &str) -> SettingsRow {
        self.setting_as(name, false)
    }

    fn chips(&self, name: &str) -> SettingsRow {
        self.setting_as(name, true)
    }

    fn setting_as(&self, name: &str, chips: bool) -> SettingsRow {
        let spec = self.specs.iter().find(|s| s.name == name).cloned().unwrap_or_else(|| panic!("{name} is a setting"));
        let value = value_of(self.p, name).unwrap_or_default();
        row(RowItem::Setting { spec, value, chips })
    }

    fn on(&self, name: &str) -> bool {
        value_of(self.p, name).as_deref() == Some("true")
    }

    fn phone(&self) -> bool {
        self.client == SettingsClient::Phone
    }

    /// Phone and desktop: the clients with a window of their own.
    fn windowed(&self) -> bool {
        matches!(self.client, SettingsClient::Phone | SettingsClient::Desktop)
    }

    fn sections(&self, page: SettingsPage) -> Vec<(SectionId, Vec<SettingsRow>)> {
        match page {
            SettingsPage::Servers => self.servers(),
            SettingsPage::Playing => self.playing(),
            SettingsPage::Sound => self.sound(),
            SettingsPage::Look => self.look(),
            SettingsPage::HomeSections => self.home_sections(),
            SettingsPage::LibrarySections => self.library_sections(),
            SettingsPage::Columns => self.columns_page(),
            SettingsPage::PlayerControls => self.player_controls(),
            SettingsPage::Lyrics => self.lyrics(),
            SettingsPage::LyricsSources => self.lyrics_sources(),
            SettingsPage::Library => self.library(),
            SettingsPage::Data => self.data(),
            SettingsPage::About => self.about(),
        }
    }

    fn servers(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        // The groups beside the profiles in no group, in the order they are kept; each group a folder, its
        // members under it. A client hides those of a folder its viewer shut.
        let index = |id: &str| p.servers.iter().position(|s| s.id == id).map(|i| i as u32);
        let mut accounts: Vec<SettingsRow> = crate::settings::profile_rows(&p.servers, &[])
            .iter()
            .filter_map(|r| Some(SettingsRow { depth: r.group.is_some() as u8, ..row(RowItem::Server { index: index(&r.id)? }) }))
            .collect();
        accounts.push(row(RowItem::Action { action: SettingsAction::AddServer }));
        let shown = p.active_server().map(|s| s.music_folder_ids.clone()).unwrap_or_default();
        let folders = crate::settings::folder_switches(shown, self.f.folders.clone())
            .into_iter()
            .enumerate()
            .map(|(i, s)| row(RowItem::MusicFolder { index: i as u32, on: s.on, tapped: s.tapped }).shown(self.f.folders.len() > 1))
            .collect();
        let alt = p.servers.iter().any(|s| s.id == p.active_server_id && !s.alt_url.trim().is_empty());
        let mut out = vec![(SectionId::Accounts, accounts), (SectionId::MusicFolders, folders)];
        if self.phone() {
            out.push((SectionId::ThisServer, vec![self.setting("altMaxBitRate").shown(alt)]));
        }
        out
    }

    fn playing(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let (p, s) = (self.p, self.s);
        let live = !s.untouched;
        let mut between = vec![
            row(RowItem::Note { note: SettingsNote::HeldByDac }).shown(s.untouched),
            self.chips("autoMix").enabled(live),
        ];
        // AutoMix plans its own transitions, so the plain crossfade gives way to it.
        between.push(self.setting("crossfadeSec").enabled(live && !p.auto_mix.on()));
        between.push(self.setting("crossfadeKeepAlbums").enabled(live && (p.auto_mix.on() || p.crossfade_sec > 0)));
        let queue = vec![
            self.setting("skipExplicit"),
            self.chips("autoFill"),
            self.setting("autoFillBasis").under().enabled(p.auto_fill.is_some()),
            self.setting("autoFillRemote").under().enabled(p.auto_fill.is_some()),
            self.setting("bridgeOffline"),
            self.setting("playOnBluetooth"),
        ];
        vec![(SectionId::Between, between), (SectionId::Queue, queue)]
    }

    fn sound(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        let volume = vec![
            self.chips("replayGain"),
            self.chips("loudnessLevel").under().enabled(p.replay_gain != GainMode::Off),
            self.setting("volumeBoostDb"),
        ];
        let mut eq = vec![row(RowItem::Link { to: SettingsLink::Equalizer })];
        if self.windowed() {
            eq.extend([self.setting("autoEqAuto"), self.setting("autoEqDownload"), self.setting("profilePerOutput")]);
        }
        if self.phone() {
            eq.push(row(RowItem::Link { to: SettingsLink::SystemEffects }));
        }
        let mut effects = vec![self.chips("headphoneSound"), self.chips("compressor")];
        if self.phone() {
            effects.push(row(RowItem::CompressionMeter).under().enabled(p.compressor.is_some()));
        }
        let mut output = vec![self.setting("hiRes"), self.setting("maxRate")];
        if self.phone() {
            output.extend([self.setting("bitPerfect"), row(RowItem::Note { note: SettingsNote::Dac }), self.setting("offload")]);
        }
        if self.windowed() {
            output.push(self.setting("soundBypass"));
        }
        vec![(SectionId::Equalizer, eq), (SectionId::Effects, effects), (SectionId::Volume, volume), (SectionId::Output, output)]
    }

    fn look(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        let mut theme = vec![self.chips("season")];
        if self.phone() || self.client == SettingsClient::Terminal {
            theme.push(self.chips("theme"));
        }
        theme.push(self.setting("language"));
        let mut home = vec![
            self.chips("startPage"),
            self.chips("density"),
            self.chips("gridSize"),
            row(RowItem::Link { to: SettingsLink::HomeSections }),
            row(RowItem::Link { to: SettingsLink::LibrarySections }),
            row(RowItem::Link { to: SettingsLink::Columns }),
        ];
        // Only the desktop draws albums and playlists as lists and tables.
        if self.client == SettingsClient::Desktop {
            home.insert(3, self.chips("albumView"));
            home.insert(4, self.chips("playlistView"));
        }
        let player = vec![self.setting("formatLine"), row(RowItem::Link { to: SettingsLink::PlayerControls })];
        let mut out = vec![(SectionId::Theme, theme), (SectionId::Home, home), (SectionId::Player, player)];
        if self.phone() {
            use crate::settings::DimIdle;
            let mut screen = vec![
                self.setting("hideStatusBar"),
                self.setting("keepAwake"),
                self.setting("burnInProtection"),
                self.chips("dimWhenIdle").under().enabled(p.burn_in_protection),
                self.chips("dimLevel").under().enabled(p.burn_in_protection && p.dim_when_idle != DimIdle::Never),
            ];
            // Only on a car's own screen, the only place it changes anything.
            if self.f.car {
                screen.push(self.chips("controlsSide"));
            }
            out.extend([(SectionId::Screen, screen), (SectionId::Motion, vec![self.chips("motion")])]);
        }
        out
    }

    fn lyrics(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut display = vec![self.setting("lyricsSweep")];
        if self.phone() {
            display.push(self.setting("lyricsSize"));
        }
        display.push(self.setting("lyricsTranslation"));
        if self.phone() {
            display.push(self.setting("lyricsKeepScreenOn"));
        }
        let online = self.on("lyricsOnline");
        let mut sources = vec![self.setting("lyricsOnline"), self.setting("lyricsPreferWords").under().enabled(online)];
        let mut out = vec![(SectionId::Display, display)];
        if self.phone() {
            sources.push(row(RowItem::Link { to: SettingsLink::LyricsSources }).enabled(online));
        }
        out.push((SectionId::Sources, sources));
        if !self.phone() {
            out.extend(self.lyrics_sources().into_iter().map(|(id, rows)| (id, rows.into_iter().map(|r| SettingsRow { enabled: r.enabled && online, ..r }).collect())));
        }
        out
    }

    /// The open profile's Home sections shown, in their order, with adding one, then those not shown.
    fn home_sections(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let sections = self.p.active_server().map(crate::settings::home_sections_of).unwrap_or_else(crate::settings::home_sections_fresh);
        let mut shown: Vec<SettingsRow> = sections.iter().map(|section| row(RowItem::HomeSection { section: section.clone() })).collect();
        shown.push(row(RowItem::Action { action: SettingsAction::AddHomeSection }).enabled(crate::settings::home_has_room(sections.clone())));
        let hidden: Vec<SettingsRow> = crate::settings::home_sections_hidden(sections).into_iter().map(|kind| row(RowItem::HomeHidden { kind })).collect();
        let mut out = vec![(SectionId::HomeSections, shown)];
        if !hidden.is_empty() {
            out.push((SectionId::HomeHidden, hidden));
        }
        out
    }

    /// The open profile's Library sections shown, in its order, then those not shown.
    fn library_sections(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let offered = &self.f.library_sections;
        let chosen = self.p.active_server().and_then(|s| s.library_sections.as_deref());
        let rows = |list: Vec<LibrarySection>, on| list.into_iter().map(|s| row(RowItem::LibrarySection { section: s, on })).collect();
        let shown = crate::settings::library_sections_shown(offered.clone(), chosen.map(<[_]>::to_vec));
        vec![(SectionId::LibrarySections, rows(shown, true)), (SectionId::LibrarySectionsHidden, rows(crate::settings::library_sections_hidden(offered.clone(), chosen.map(<[_]>::to_vec)), false))]
    }

    /// The song tables' columns shown, in their order, then those not shown, and going back to the
    /// defaults; on the desktop the same for the album and the playlist tables.
    fn columns_page(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        let songs = |shown: Vec<SongColumn>, on| shown.into_iter().map(|c| row(RowItem::SongColumn { column: c, on })).collect::<Vec<_>>();
        let mut shown = songs(p.song_columns.clone(), true);
        shown.push(row(RowItem::Action { action: SettingsAction::ResetColumns }));
        let mut out = vec![(SectionId::Columns, shown)];
        let hidden = crate::settings::song_columns_hidden(p.song_columns.clone());
        if !hidden.is_empty() {
            out.push((SectionId::ColumnsHidden, songs(hidden, false)));
        }
        if self.client == SettingsClient::Desktop {
            let albums = |shown: Vec<AlbumColumn>, on| shown.into_iter().map(|column| row(RowItem::AlbumColumn { column, on })).collect::<Vec<_>>();
            let mut shown = albums(p.album_columns.clone(), true);
            shown.push(row(RowItem::Action { action: SettingsAction::ResetAlbumColumns }));
            out.push((SectionId::AlbumColumns, shown));
            let hidden = crate::settings::album_columns_hidden(p.album_columns.clone());
            if !hidden.is_empty() {
                out.push((SectionId::AlbumColumnsHidden, albums(hidden, false)));
            }
            let playlists = |shown: Vec<PlaylistColumn>, on| shown.into_iter().map(|column| row(RowItem::PlaylistColumn { column, on })).collect::<Vec<_>>();
            let mut shown = playlists(p.playlist_columns.clone(), true);
            shown.push(row(RowItem::Action { action: SettingsAction::ResetPlaylistColumns }));
            out.push((SectionId::PlaylistColumns, shown));
            let hidden = crate::settings::playlist_columns_hidden(p.playlist_columns.clone());
            if !hidden.is_empty() {
                out.push((SectionId::PlaylistColumnsHidden, playlists(hidden, false)));
            }
        }
        out
    }

    /// The full player's controls shown, in their order, then those not shown.
    fn player_controls(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let rows = |shown: Vec<PlayerControl>, on| shown.into_iter().map(|c| row(RowItem::PlayerControl { control: c, on })).collect();
        let mut out = vec![(SectionId::PlayerControls, rows(self.p.player_controls.clone(), true))];
        let hidden = crate::settings::player_controls_hidden(self.p.player_controls.clone());
        if !hidden.is_empty() {
            out.push((SectionId::PlayerControlsHidden, rows(hidden, false)));
        }
        out
    }

    /// Every lyrics service in the order they are asked, each switched and keyed where it stands.
    fn lyrics_sources(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut ranked: Vec<SettingsRow> = (0..self.s.lyrics_sources.len() as u32).map(|index| row(RowItem::LyricsSource { index })).collect();
        ranked.push(row(RowItem::Note { note: SettingsNote::LyricsSources }));
        vec![(SectionId::AskedOrder, ranked)]
    }

    fn library(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut out = Vec::new();
        if self.phone() {
            out.push((SectionId::Lists, vec![self.setting("tapAction"), self.setting("swipeRight"), self.setting("swipeLeft"), self.setting("playlistNotes")]));
        }
        out.push((SectionId::Search, vec![row(RowItem::Action { action: SettingsAction::SyncLibrary }).enabled(!self.f.syncing)]));
        out.push((SectionId::History, vec![self.setting("tasteModel")]));
        out.push((SectionId::Online, vec![self.setting("thirdPartyLookups")]));
        let mut devices = vec![self.setting("remoteControl")];
        match self.client {
            SettingsClient::Phone => devices.push(self.setting("queueOffer")),
            SettingsClient::Terminal | SettingsClient::Desktop => {}
        }
        out.push((SectionId::Devices, devices));
        out
    }

    fn data(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let f = self.f;
        let clear = |action, bytes: i64| row(RowItem::Action { action }).enabled(!f.storage_busy && bytes > 0);
        let unsent = row(RowItem::Unsent { waiting: f.unsent_waiting, dropped: f.unsent_dropped }).shown(f.unsent_waiting > 0 || f.unsent_dropped > 0);
        let mut streaming = vec![self.setting("wifi")];
        if self.phone() {
            streaming.push(self.setting("mobile"));
        }
        streaming.push(self.setting("songsAheadWifi"));
        if self.phone() {
            streaming.push(self.setting("songsAheadMobile").under());
        }
        streaming.push(self.setting("cacheMb"));
        let mut downloads = vec![self.setting("download"), row(RowItem::Action { action: SettingsAction::DownloadLibrary }).enabled(f.indexed_songs > 0)];
        if self.client == SettingsClient::Terminal {
            downloads.push(row(RowItem::Link { to: SettingsLink::Downloads }));
        }
        // What is kept and what clears it, no settings: the cache's size is streaming's.
        let mut storage = vec![
            row(RowItem::Stored),
            unsent,
            clear(SettingsAction::ClearStream, f.stream_bytes),
            clear(SettingsAction::ClearCovers, f.cover_bytes),
            clear(SettingsAction::ClearLyrics, f.lyrics_bytes),
        ];
        if self.phone() {
            storage.push(row(RowItem::Link { to: SettingsLink::Downloads }));
        }
        let backup = vec![row(RowItem::Action { action: SettingsAction::MakeBackup }), row(RowItem::Action { action: SettingsAction::RestoreBackup })];
        vec![(SectionId::Streaming, streaming), (SectionId::Downloads, downloads), (SectionId::Storage, storage), (SectionId::Backup, backup)]
    }

    /// Updates: for a client a release installs; a store's install updates through its store.
    fn about(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        if self.f.store {
            return Vec::new();
        }
        let mut updates = vec![row(RowItem::Action { action: SettingsAction::CheckUpdate }), self.setting("updateCheck")];
        if !self.f.nightly {
            updates.push(self.setting("updateBeta"));
        }
        vec![(SectionId::Updates, updates)]
    }
}

/// The part of the settings a section belongs to.
fn section_part(page: SettingsPage, id: SectionId) -> SettingsPart {
    use SettingsPart::*;
    match (page, id) {
        (SettingsPage::Servers, SectionId::Accounts) => Profiles,
        (SettingsPage::Servers, _) => ServerOptions,
        (SettingsPage::Data, SectionId::Downloads) => Downloads,
        (SettingsPage::Data, SectionId::Storage | SectionId::Backup) => Storage,
        (SettingsPage::Data, _) => Streaming,
        _ => page_parts(page)[0],
    }
}

/// Page `page` as `client` draws it for these settings, state and facts: its sections in order, the
/// ones the profile opens ([`PageFacts::parts`]). Rows a setting hides are there with `shown` off, so
/// a search finds them; rows this client or device does not have are left out.
pub fn page(page: SettingsPage, client: SettingsClient, p: &StoredPrefs, s: &SettingsState, f: &PageFacts) -> Vec<SettingsSection> {
    let b = Page { p, s, f, client, specs: crate::settings_model::specs() };
    let server_options = f.parts.contains(&SettingsPart::ServerOptions);
    b.sections(page)
        .into_iter()
        .filter(|(id, _)| f.parts.contains(&section_part(page, *id)))
        .map(|(id, rows)| {
            let rows = rows.into_iter().filter(|r| server_options || !matches!(r.item, RowItem::Action { action: SettingsAction::AddServer })).collect();
            SettingsSection { id, rows }
        })
        .filter(|s| !s.rows.is_empty())
        .collect()
}

/// [`page`] for the platform.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn settings_page(page: SettingsPage, client: SettingsClient, prefs: StoredPrefs, state: SettingsState, facts: PageFacts) -> Vec<SettingsSection> {
    self::page(page, client, &prefs, &state, &facts)
}

/// [`pages`] for the platform.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn settings_pages(client: SettingsClient, parts: Vec<SettingsPart>) -> Vec<SettingsPage> {
    pages(client, &parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SavedServer;
    use crate::settings_model::{state, Output, SettingKind};

    const ALL_PARTS: [SettingsPart; 11] = {
        use SettingsPart::*;
        [Profiles, ServerOptions, Look, Playback, Sound, Lyrics, Library, Streaming, Downloads, Storage, About]
    };

    fn facts() -> PageFacts {
        PageFacts { parts: ALL_PARTS.to_vec(), folders: vec!["1".into(), "2".into()], car: true, ..PageFacts::default() }
    }

    fn model() -> nori_automix::beat_model::ModelFile {
        nori_automix::beat_model::ModelFile::default()
    }

    fn every_row(client: SettingsClient, p: &StoredPrefs, f: &PageFacts) -> Vec<SettingsRow> {
        let s = state(p, Output::default(), &model());
        pages(client, &f.parts).into_iter().flat_map(|pg| page(pg, client, p, &s, f)).flat_map(|s| s.rows).collect()
    }

    fn names(rows: &[SettingsRow], shown_only: bool) -> Vec<String> {
        rows.iter()
            .filter(|r| r.shown || !shown_only)
            .filter_map(|r| match &r.item {
                RowItem::Setting { spec, .. } => Some(spec.name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_offered_setting_is_on_a_phone_page_once() {
        let p = StoredPrefs { servers: vec![SavedServer { id: "a".into(), alt_url: "http://b".into(), ..SavedServer::default() }], active_server_id: "a".into(), ..StoredPrefs::default() };
        let on_pages = names(&every_row(SettingsClient::Phone, &p, &facts()), false);
        let mut sorted = on_pages.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), on_pages.len(), "each once");
        // The equalizer's own screen has these, the Plugins page its switch and the desktop's Look the views.
        let elsewhere = ["eq", "eqMode", "eqPreampDb", "limiterThresholdDb", "mono", "limiter", "eqLayout", "pluginsOff", "albumView", "playlistView"];
        for s in crate::settings_model::specs() {
            if elsewhere.contains(&s.name.as_str()) {
                continue;
            }
            assert!(on_pages.contains(&s.name), "{} is on no page", s.name);
        }
    }

    /// Whether `name`'s row acts for `p` on `client`'s pages.
    fn live(client: SettingsClient, p: &StoredPrefs, name: &str) -> bool {
        every_row(client, p, &facts()).iter().any(|r| r.shown && r.enabled && matches!(&r.item, RowItem::Setting { spec, .. } if spec.name == name))
    }

    #[test]
    fn rows_follow_the_settings() {
        let live = |p: &StoredPrefs, name: &str| live(SettingsClient::Phone, p, name);
        let d = StoredPrefs::default();
        assert!(live(&d, "crossfadeSec") && !live(&StoredPrefs { auto_mix: crate::settings::AutoMixMode::Smooth, ..d.clone() }, "crossfadeSec"), "AutoMix plans its own");
        let mixing = [StoredPrefs { auto_mix: crate::settings::AutoMixMode::Smooth, ..d.clone() }, StoredPrefs { crossfade_sec: 4, ..d.clone() }];
        assert!(!live(&d, "crossfadeKeepAlbums") && mixing.iter().all(|p| live(p, "crossfadeKeepAlbums")), "only while songs mix");
        assert!(!live(&StoredPrefs { auto_fill: None, ..d.clone() }, "autoFillBasis") && live(&d, "autoFillBasis"));
        assert!(live(&d, "loudnessLevel") && !live(&StoredPrefs { replay_gain: GainMode::Off, ..d.clone() }, "loudnessLevel"));
        assert!(!live(&d, "dimLevel") && live(&StoredPrefs { burn_in_protection: true, dim_when_idle: crate::settings::DimIdle::Minute, ..d.clone() }, "dimLevel"));
        assert!(!live(&StoredPrefs { lyrics_online: false, ..d.clone() }, "lyricsPreferWords"));
    }

    #[test]
    fn a_switch_grays_the_rows_under_it_and_moves_none() {
        let d = StoredPrefs::default();
        let switched = [
            StoredPrefs { auto_mix: crate::settings::AutoMixMode::Smooth, compressor: Some(crate::settings::CompressorPreset::Car), auto_fill: None, burn_in_protection: true, replay_gain: GainMode::Off, theme: crate::settings::ThemeMode::Light, lyrics_online: false, ..d.clone() },
            d.clone(),
        ];
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let [a, b] = switched.each_ref().map(|p| every_row(client, p, &facts()).into_iter().map(|r| (std::mem::discriminant(&r.item), r.shown, r.depth)).collect::<Vec<_>>());
            assert_eq!(a, b, "{client:?}: the same rows in the same places");
        }
    }

    #[test]
    fn each_client_offers_its_own() {
        let d = StoredPrefs::default();
        let phone = names(&every_row(SettingsClient::Phone, &d, &facts()), false);
        for client in [SettingsClient::Desktop, SettingsClient::Terminal] {
            let rows = every_row(client, &d, &facts());
            let has = names(&rows, false);
            for phone_only in ["swipeLeft", "tapAction", "offload", "bitPerfect", "lyricsKeepScreenOn", "motion", "hideStatusBar", "mobile", "songsAheadMobile", "altMaxBitRate"] {
                assert!(phone.iter().any(|n| n == phone_only) && !has.iter().any(|n| n == phone_only), "{phone_only} offered by {client:?}");
            }
            assert!(has.iter().any(|n| n == "playOnBluetooth"), "{client:?} plays when Bluetooth connects");
            assert!(rows.iter().any(|r| matches!(r.item, RowItem::LyricsSource { .. })), "the services are on the lyrics page");
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::LyricsSources));
        }
        let terminal = names(&every_row(SettingsClient::Terminal, &d, &facts()), false);
        assert!(!terminal.iter().any(|n| n == "soundBypass" || n == "autoEqAuto"));
        // The terminal paints its page in the season's colors, light, dark or black.
        assert!(["season", "theme"].iter().all(|n| terminal.iter().any(|t| t == n)));
        assert!(names(&every_row(SettingsClient::Desktop, &d, &facts()), false).iter().any(|n| n == "soundBypass"));
        // Not on a car's screen: no side for the controls.
        let parked = PageFacts { car: false, ..facts() };
        assert!(!names(&every_row(SettingsClient::Phone, &d, &parked), false).iter().any(|n| n == "controlsSide"));
        // A nightly build has no beta channel to choose.
        let nightly = PageFacts { nightly: true, ..facts() };
        assert!(!names(&every_row(SettingsClient::Phone, &d, &nightly), false).iter().any(|n| n == "updateBeta"));
        // A store's build checks for no updates of its own.
        let store = PageFacts { store: true, ..facts() };
        for client in [SettingsClient::Phone, SettingsClient::Desktop] {
            assert!(!names(&every_row(client, &d, &store), false).iter().any(|n| n == "updateCheck"));
        }
    }

    #[test]
    fn home_sections_are_a_page_look_links_to() {
        use crate::settings::{HomeKind::{Newest, Random, Recent}, HOME_SECTIONS_MAX};
        let section = |kind| HomeSection::new(kind);
        let server = SavedServer { id: "a".into(), home_sections: Some(vec![section(Newest), section(Recent)]), ..SavedServer::default() };
        let p = StoredPrefs { servers: vec![server], active_server_id: "a".into(), ..StoredPrefs::default() };
        let s = state(&p, Output::default(), &model());
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::HomeSections), "{client:?}: not a category of its own");
            let look = page(SettingsPage::Look, client, &p, &s, &facts());
            let links: Vec<_> = look.iter().flat_map(|s| &s.rows).filter_map(|r| match r.item {
                RowItem::Link { to } => Some(to),
                _ => None,
            }).collect();
            assert_eq!(links, [SettingsLink::HomeSections, SettingsLink::LibrarySections, SettingsLink::Columns, SettingsLink::PlayerControls], "{client:?}");
            assert!(!look.iter().flat_map(|s| &s.rows).any(|r| matches!(r.item, RowItem::HomeSection { .. })), "{client:?}: none on Look itself");
        }
        let sections = page(SettingsPage::HomeSections, SettingsClient::Desktop, &p, &s, &facts());
        let ids: Vec<_> = sections.iter().map(|s| s.id).collect();
        assert_eq!(ids, [SectionId::HomeSections, SectionId::HomeHidden]);
        let shown: Vec<_> = sections[0].rows.iter().map(|r| match &r.item {
            RowItem::HomeSection { section } => section.kind.clone(),
            RowItem::Action { action: SettingsAction::AddHomeSection } => HomeKind::ForYou,
            other => panic!("{other:?}"),
        }).collect();
        assert_eq!(shown, [Newest, Recent, HomeKind::ForYou], "shown in order, then adding one");
        let hidden: Vec<_> = sections[1].rows.iter().map(|r| match &r.item { RowItem::HomeHidden { kind } => kind.clone(), other => panic!("{other:?}") }).collect();
        assert_eq!(hidden[..2], [HomeKind::ForYou, Random], "the rest, in the order a new Home shows them");
        assert!(sections[0].rows.last().is_some_and(|r| r.enabled), "room to add one");

        let full = SavedServer { id: "a".into(), home_sections: Some((0..HOME_SECTIONS_MAX as u32).map(|start| section(HomeKind::Decade { start })).collect()), ..SavedServer::default() };
        let all = StoredPrefs { servers: vec![full], active_server_id: "a".into(), ..StoredPrefs::default() };
        let page = page(SettingsPage::HomeSections, SettingsClient::Desktop, &all, &s, &facts());
        assert!(page[0].rows.last().is_some_and(|r| !r.enabled), "no room to add one");
    }

    #[test]
    fn columns_are_a_page_look_links_to() {
        use SongColumn::{Genre, Title, Year};
        let p = StoredPrefs { song_columns: vec![Year, Title, Genre], ..StoredPrefs::default() };
        let s = state(&p, Output::default(), &model());
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::Columns), "{client:?}: not a category of its own");
            let look = page(SettingsPage::Look, client, &p, &s, &facts());
            let links: Vec<_> = look.iter().flat_map(|s| &s.rows).filter_map(|r| match r.item {
                RowItem::Link { to } => Some(to),
                _ => None,
            }).collect();
            assert_eq!(links, [SettingsLink::HomeSections, SettingsLink::LibrarySections, SettingsLink::Columns, SettingsLink::PlayerControls], "{client:?}");
            assert!(!look.iter().flat_map(|s| &s.rows).any(|r| matches!(r.item, RowItem::SongColumn { .. })), "{client:?}: none on Look itself");
        }
        let rows = page(SettingsPage::Columns, SettingsClient::Desktop, &p, &s, &facts());
        let items: Vec<_> = rows.iter().flat_map(|s| s.rows.iter()).filter_map(|r| match r.item {
            RowItem::SongColumn { column, on } => Some((column, on)),
            _ => None,
        }).collect();
        assert_eq!(items[..3], [(Year, true), (Title, true), (Genre, true)], "shown in order, then the rest");
        assert!(items[3..].iter().all(|(c, on)| !on && *c != Title));
        assert!(rows.iter().flat_map(|s| &s.rows).any(|r| matches!(r.item, RowItem::Action { action: SettingsAction::ResetColumns })));
        let all = StoredPrefs { song_columns: SongColumn::every().to_vec(), ..p.clone() };
        let hidden: Vec<_> = page(SettingsPage::Columns, SettingsClient::Desktop, &all, &s, &facts()).iter().map(|s| s.id).filter(|id| matches!(id, SectionId::Columns | SectionId::ColumnsHidden)).collect();
        assert_eq!(hidden, [SectionId::Columns], "nothing left to show");
    }

    #[test]
    fn album_and_playlist_columns_and_views_are_the_desktops() {
        use crate::settings::{AlbumColumn::{Genre as AlbumGenre, Year as AlbumYear}, PlaylistColumn::{Comment, Owner}};
        let p = StoredPrefs { album_columns: vec![AlbumYear, AlbumColumn::Title, AlbumGenre], playlist_columns: vec![Owner, PlaylistColumn::Title], ..StoredPrefs::default() };
        let s = state(&p, Output::default(), &model());
        let of = |client, id| names(&page(SettingsPage::Look, client, &p, &s, &facts()).iter().filter(|s| s.id == id).flat_map(|s| s.rows.clone()).collect::<Vec<_>>(), true);
        for client in [SettingsClient::Phone, SettingsClient::Terminal] {
            assert!(!of(client, SectionId::Home).iter().any(|n| n.ends_with("View")), "{client:?}: no views");
            let ids: Vec<_> = page(SettingsPage::Columns, client, &p, &s, &facts()).iter().map(|s| s.id).collect();
            assert!(!ids.iter().any(|id| matches!(id, SectionId::AlbumColumns | SectionId::AlbumColumnsHidden | SectionId::PlaylistColumns | SectionId::PlaylistColumnsHidden)), "{client:?}: no album or playlist columns");
        }
        assert_eq!(of(SettingsClient::Desktop, SectionId::Home)[3..], ["albumView", "playlistView"]);
        let sections = page(SettingsPage::Columns, SettingsClient::Desktop, &p, &s, &facts());
        let ids: Vec<_> = sections.iter().map(|s| s.id).collect();
        assert_eq!(ids, [SectionId::Columns, SectionId::ColumnsHidden, SectionId::AlbumColumns, SectionId::AlbumColumnsHidden, SectionId::PlaylistColumns, SectionId::PlaylistColumnsHidden]);
        let albums: Vec<_> = sections.iter().flat_map(|s| &s.rows).filter_map(|r| match r.item {
            RowItem::AlbumColumn { column, on } => Some((column, on)),
            _ => None,
        }).collect();
        assert_eq!(albums[..3], [(AlbumYear, true), (AlbumColumn::Title, true), (AlbumGenre, true)], "shown in order, then the rest");
        assert!(albums[3..].iter().all(|(c, on)| !on && *c != AlbumColumn::Title) && albums.len() == AlbumColumn::every().len());
        let playlists: Vec<_> = sections.iter().flat_map(|s| &s.rows).filter_map(|r| match r.item {
            RowItem::PlaylistColumn { column, on } => Some((column, on)),
            _ => None,
        }).collect();
        let resets: Vec<_> = sections.iter().flat_map(|s| s.rows.iter().map(move |r| (s.id, r.item.clone()))).filter_map(|(id, item)| match item {
            RowItem::Action { action } => Some((id, action)),
            _ => None,
        }).collect();
        assert_eq!(resets, [(SectionId::Columns, SettingsAction::ResetColumns), (SectionId::AlbumColumns, SettingsAction::ResetAlbumColumns), (SectionId::PlaylistColumns, SettingsAction::ResetPlaylistColumns)], "one way back to the defaults per group");
        assert_eq!(playlists[..2], [(Owner, true), (PlaylistColumn::Title, true)]);
        assert!(playlists[2..].iter().all(|(c, on)| !on && *c != PlaylistColumn::Title) && playlists.contains(&(Comment, false)) && playlists.len() == PlaylistColumn::every().len());
    }

    #[test]
    fn every_client_looks_pages_and_player() {
        let p = StoredPrefs::default();
        let s = state(&p, Output::default(), &model());
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let look = page(SettingsPage::Look, client, &p, &s, &facts());
            let of = |id| names(&look.iter().filter(|s| s.id == id).flat_map(|s| s.rows.clone()).collect::<Vec<_>>(), true);
            let views: &[&str] = if client == SettingsClient::Desktop { &["albumView", "playlistView"] } else { &[] };
            assert_eq!(of(SectionId::Home), ["startPage", "density", "gridSize"].iter().chain(views).copied().collect::<Vec<_>>(), "{client:?}");
            assert_eq!(of(SectionId::Player), ["formatLine"], "{client:?}");
        }
    }

    #[test]
    fn player_controls_are_a_page_look_links_to() {
        use PlayerControl::{Favorite, Lyrics, Queue};
        let p = StoredPrefs { player_controls: vec![Queue, Favorite], ..StoredPrefs::default() };
        let s = state(&p, Output::default(), &model());
        assert!(!pages(SettingsClient::Phone, &ALL_PARTS).contains(&SettingsPage::PlayerControls), "not a category of its own");
        let rows = page(SettingsPage::PlayerControls, SettingsClient::Terminal, &p, &s, &facts());
        let items: Vec<_> = rows.iter().flat_map(|s| s.rows.iter()).filter_map(|r| match r.item {
            RowItem::PlayerControl { control, on } => Some((control, on)),
            _ => None,
        }).collect();
        assert_eq!(items[..3], [(Queue, true), (Favorite, true), (PlayerControl::Noise, false)], "shown in order, then the rest");
        assert!(items[2..].iter().all(|(c, on)| !on && ![Queue, Favorite].contains(c)) && items.contains(&(Lyrics, false)));
        let all = StoredPrefs { player_controls: PlayerControl::every().to_vec(), ..p.clone() };
        let ids: Vec<_> = page(SettingsPage::PlayerControls, SettingsClient::Phone, &all, &s, &facts()).iter().map(|s| s.id).collect();
        assert_eq!(ids, [SectionId::PlayerControls], "nothing left to show");
    }

    #[test]
    fn library_sections_are_a_page_look_links_to() {
        use LibrarySection::{Albums, Artists, Genres, History, Radio, Songs};
        let server = SavedServer { id: "a".into(), library_sections: Some(vec![Radio, Genres, Albums]), ..SavedServer::default() };
        let p = StoredPrefs { servers: vec![server], active_server_id: "a".into(), ..StoredPrefs::default() };
        let s = state(&p, Output::default(), &model());
        let f = PageFacts { library_sections: vec![Albums, Artists, Songs, Radio, History], ..facts() };
        assert!(!pages(SettingsClient::Phone, &ALL_PARTS).contains(&SettingsPage::LibrarySections), "not a category of its own");
        let rows: Vec<_> = page(SettingsPage::LibrarySections, SettingsClient::Desktop, &p, &s, &f)
            .iter()
            .map(|s| (s.id, s.rows.iter().filter_map(|r| match r.item { RowItem::LibrarySection { section, on } => Some((section, on)), _ => None }).collect::<Vec<_>>()))
            .collect();
        assert_eq!(rows, [(SectionId::LibrarySections, vec![(Radio, true), (Albums, true)]), (SectionId::LibrarySectionsHidden, vec![(Artists, false), (Songs, false)])]);
    }

    #[test]
    fn a_guest_sees_only_this_devices_settings() {
        let guest = PageFacts { parts: ALL_PARTS.into_iter().filter(|p| !matches!(p, SettingsPart::ServerOptions | SettingsPart::Library | SettingsPart::Downloads)).collect(), ..facts() };
        let d = StoredPrefs { servers: vec![SavedServer { id: "a".into(), ..SavedServer::default() }], active_server_id: "a".into(), ..StoredPrefs::default() };
        let s = state(&d, Output::default(), &model());
        assert!(!pages(SettingsClient::Phone, &guest.parts).contains(&SettingsPage::Library));
        let servers = page(SettingsPage::Servers, SettingsClient::Phone, &d, &s, &guest);
        assert_eq!(servers.iter().map(|s| s.id).collect::<Vec<_>>(), [SectionId::Accounts]);
        assert!(!servers[0].rows.iter().any(|r| matches!(r.item, RowItem::Action { action: SettingsAction::AddServer })));
        let data = page(SettingsPage::Data, SettingsClient::Phone, &d, &s, &guest);
        assert_eq!(data.iter().map(|s| s.id).collect::<Vec<_>>(), [SectionId::Streaming, SectionId::Storage, SectionId::Backup]);
    }

    /// The profiles page lists the groups and the profiles in no group, a group's members under it, one step in.
    #[test]
    fn a_member_is_listed_under_its_group() {
        let group = SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, members: vec!["b".into()], ..SavedServer::default() };
        let d = StoredPrefs { servers: vec![SavedServer { id: "b".into(), ..SavedServer::default() }, SavedServer { id: "a".into(), ..SavedServer::default() }, group], active_server_id: "a".into(), ..StoredPrefs::default() };
        let servers = page(SettingsPage::Servers, SettingsClient::Phone, &d, &state(&d, Output::default(), &model()), &facts());
        let listed: Vec<(u32, u8)> = servers[0].rows.iter().filter_map(|r| if let RowItem::Server { index } = r.item { Some((index, r.depth)) } else { None }).collect();
        assert_eq!(listed, [(1, 0), (2, 0), (0, 1)]);
    }

    #[test]
    fn storage_holds_no_settings() {
        let d = StoredPrefs::default();
        let s = state(&d, Output::default(), &model());
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let data = page(SettingsPage::Data, client, &d, &s, &facts());
            let storage = data.iter().find(|s| s.id == SectionId::Storage).unwrap();
            assert!(!storage.rows.iter().any(|r| matches!(r.item, RowItem::Setting { .. })), "{client:?}");
            let streaming = data.iter().find(|s| s.id == SectionId::Streaming).unwrap();
            assert!(streaming.rows.iter().any(|r| matches!(&r.item, RowItem::Setting { spec, .. } if spec.name == "cacheMb")), "{client:?}");
        }
    }

    #[test]
    fn unsent_changes_show_when_there_are_some() {
        let d = StoredPrefs::default();
        let s = state(&d, Output::default(), &model());
        let unsent = |f: PageFacts| {
            let data = page(SettingsPage::Data, SettingsClient::Phone, &d, &s, &f);
            data.into_iter().flat_map(|s| s.rows).find(|r| matches!(r.item, RowItem::Unsent { .. })).map(|r| (r.shown, r.item))
        };
        assert_eq!(unsent(facts()).map(|r| r.0), Some(false));
        assert_eq!(unsent(PageFacts { unsent_waiting: 3, ..facts() }), Some((true, RowItem::Unsent { waiting: 3, dropped: 0 })));
        assert_eq!(unsent(PageFacts { unsent_dropped: 1, ..facts() }), Some((true, RowItem::Unsent { waiting: 0, dropped: 1 })));
    }

    #[test]
    fn rows_carry_their_spec_and_value() {
        let p = StoredPrefs { volume_boost_db: 3.0, ..StoredPrefs::default() };
        let rows = every_row(SettingsClient::Phone, &p, &facts());
        let boost = rows.iter().find_map(|r| match &r.item {
            RowItem::Setting { spec, value, .. } if spec.name == "volumeBoostDb" => Some((spec.clone(), value.clone())),
            _ => None,
        });
        let (spec, value) = boost.unwrap();
        assert_eq!((spec.kind, spec.min, spec.max, value.as_str()), (SettingKind::Level, 0.0, 12.0, "3"), "the slider's range is the setting's");
        let folders: Vec<(bool, String)> = rows.iter().filter_map(|r| match &r.item {
            RowItem::MusicFolder { on, tapped, .. } => Some((*on, tapped.clone())),
            _ => None,
        }).collect();
        assert_eq!(folders, [(true, "2".to_string()), (true, "1".to_string())]);
    }
}
