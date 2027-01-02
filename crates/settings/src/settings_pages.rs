//! What each page of a client's settings screen lists: its sections and rows, which are shown and
//! live, and how deep each sits under the one above. Every client draws these and words them; which
//! settings a client offers and when a row applies are decided here once.

use crate::settings::{GainMode, HomeRow, StoredPrefs};
use crate::settings_model::{self, SettingControl, SettingsState};

/// Which client the settings are drawn by: each offers what its platform has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsClient {
    /// Android.
    Phone,
    /// The iPhone: a phone's pages without what iOS gives no app (docs/developers/iphone.md).
    Iphone,
    Desktop,
    Terminal,
    /// A browser: the settings its session and engine apply there.
    Web,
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
    /// The account's lists, playlists, search, history and scrobbling.
    Library,
    /// Streaming quality, the songs prepared ahead and the space for streamed music.
    Streaming,
    Downloads,
    /// The caches on this device.
    Storage,
    About,
    /// Pairing and remote control, including for a library held on a paired device.
    Devices,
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
    /// Home's rows to show, hide and order (reached from Look). The phone draws its own.
    HomeRows,
    /// The first run's page of online lookups, each its own switch, all of them also on their own pages.
    SetupOnline,
    Library,
    Data,
    About,
    Devices,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 12] = {
        use SettingsPage::*;
        [Servers, Playing, Sound, Look, HomeRows, SetupOnline, Lyrics, LyricsSources, Library, Devices, Data, About]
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
    /// Collapsed on Sound until opened or reached through a search result.
    AdvancedOutput,
    Theme,
    Home,
    /// Home's rows shown, in order.
    HomeRows,
    /// Home's rows not shown.
    HomeHidden,
    /// The phone's screen; the desktop app's window.
    Screen,
    /// Burn-in protection and the dimming under it.
    ScreenProtection,
    Motion,
    Display,
    /// Lyrics found online.
    Sources,
    AskedOrder,
    /// What a tap and a swipe do to a song in a list.
    Lists,
    Playlists,
    Search,
    History,
    Online,
    Devices,
    Streaming,
    /// Songs prepared ahead and the space for streamed music.
    Buffering,
    Downloads,
    Storage,
    /// Making a backup and restoring one.
    Backup,
    Updates,
    Autoplay,
}

/// Another screen a row opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsLink {
    Equalizer,
    /// The phone's own sound effects panel.
    SystemEffects,
    HomeRows,
    LyricsSources,
    Downloads,
    /// Your devices: this device's group, pairing and the sync server.
    YourDevices,
}

/// What a row's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingsAction {
    SyncLibrary,
    DownloadFolder,
    ClearDownloads,
    ClearStream,
    ClearCovers,
    ClearLyrics,
    AddServer,
    JoinJam,
    CheckUpdate,
    /// Saves the settings, sound profiles and plugins to a file, sealed with a password (nori-backup).
    MakeBackup,
    RestoreBackup,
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
    /// A setting, changed by name.
    Setting { name: String, control: SettingControl },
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
    /// A Home row and whether Home shows it, switched by `homeRow:<row>` and moved by `homeMove`.
    HomeRow { row: HomeRow, on: bool },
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

/// Where a whole-library download gets its songs. Account songs are read only on request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LibraryDownload {
    #[default]
    Indexed,
    NeedsIndex,
    Account,
    SignIn,
    Unsupported,
}

/// What a page depends on besides the settings, from the device.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PageFacts {
    /// The parts of the settings the open profile offers.
    pub parts: Vec<SettingsPart>,
    /// Only an indexed source can update offline search on this device.
    pub indexed: bool,
    /// Saved server queues are a Subsonic feature.
    pub subsonic: bool,
    /// An external DAC is receiving unprocessed audio.
    pub dac_bit_perfect: bool,
    /// Drawn on a car's own screen.
    pub car: bool,
    /// The active server's music folders, by id.
    pub folders: Vec<String>,
    pub has_downloads: bool,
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
    /// The window's title bar may be nori's or the system's (the desktop on Windows and Linux).
    pub title_bar_choice: bool,
}

/// The pages `client` has, in the order the root lists them; those the profile opens.
pub fn pages(client: SettingsClient, parts: &[SettingsPart]) -> Vec<SettingsPage> {
    let offered = |p: SettingsPage| !matches!(p, SettingsPage::HomeRows | SettingsPage::SetupOnline) && match client {
        SettingsClient::Phone | SettingsClient::Iphone => true,
        SettingsClient::Desktop | SettingsClient::Terminal => p != SettingsPage::LyricsSources,
        SettingsClient::Web => matches!(p, SettingsPage::Playing | SettingsPage::Sound | SettingsPage::Look | SettingsPage::Lyrics | SettingsPage::Library | SettingsPage::Devices | SettingsPage::Data | SettingsPage::About),
    };
    SettingsPage::ALL.into_iter().filter(|p| !page_parts(*p).iter().all(|part| !parts.contains(part)) && offered(*p)).collect()
}

fn page_parts(page: SettingsPage) -> &'static [SettingsPart] {
    use SettingsPart::*;
    match page {
        SettingsPage::Servers => &[Profiles],
        SettingsPage::Playing | SettingsPage::SetupOnline => &[Playback],
        SettingsPage::Sound => &[Sound],
        SettingsPage::Look | SettingsPage::HomeRows => &[Look],
        SettingsPage::Lyrics | SettingsPage::LyricsSources => &[Lyrics],
        SettingsPage::Library => &[Library],
        SettingsPage::Devices => &[Devices],
        SettingsPage::Data => &[Streaming, Downloads, Storage],
        SettingsPage::About => &[About],
    }
}

/// Builds a page's rows.
struct Page<'a> {
    p: &'a StoredPrefs,
    f: &'a PageFacts,
    client: SettingsClient,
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
        row(RowItem::Setting { name: name.into(), control: settings_model::setting(name, self.p, chips) })
    }

    fn phone(&self) -> bool {
        matches!(self.client, SettingsClient::Phone | SettingsClient::Iphone)
    }

    /// Android alone: a chosen USB output mode, offload, the system's effects panel, playing as a Bluetooth
    /// device connects and a download folder of the user's choice.
    fn android(&self) -> bool {
        self.client == SettingsClient::Phone
    }

    /// Whether a Bluetooth device connecting can start playback: iOS wakes no app for one.
    fn plays_on_bluetooth(&self) -> bool {
        !self.web() && self.client != SettingsClient::Iphone
    }

    /// A browser: no files of its own (no downloads, stream cache or measuring from disk) and no
    /// outputs to tell apart.
    fn web(&self) -> bool {
        self.client == SettingsClient::Web
    }

    fn sections(&self, page: SettingsPage) -> Vec<(SectionId, Vec<SettingsRow>)> {
        match page {
            SettingsPage::Servers => self.servers(),
            SettingsPage::Playing => self.playing(),
            SettingsPage::Sound => self.sound(),
            SettingsPage::Look => self.look(),
            SettingsPage::HomeRows => self.home_rows(),
            SettingsPage::SetupOnline => self.setup_online(),
            SettingsPage::Lyrics => self.lyrics(),
            SettingsPage::LyricsSources => vec![(SectionId::AskedOrder, self.lyrics_sources())],
            SettingsPage::Library => self.library(),
            SettingsPage::Devices => self.devices(),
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
        if self.f.parts.contains(&SettingsPart::ServerOptions) {
            accounts.push(row(RowItem::Action { action: SettingsAction::AddServer }));
        }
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
        let p = self.p;
        let live = !self.f.dac_bit_perfect;
        let between = vec![
            row(RowItem::Note { note: SettingsNote::HeldByDac }).shown(!live),
            self.chips("autoMix").enabled(live),
            // AutoMix plans its own transitions, so the plain crossfade gives way to it.
            self.setting("crossfadeSec").enabled(live && !p.auto_mix.on()),
            self.setting("crossfadeKeepAlbums").enabled(live && (p.auto_mix.on() || p.crossfade_sec > 0)),
        ];
        let mut queue = vec![self.setting("skipExplicit"), self.setting("offerPreviousQueue")];
        if self.phone() && self.f.subsonic {
            queue.push(self.setting("queueOffer"));
        }
        let autoplay = vec![
            self.chips("autoFill"),
            self.setting("autoFillBasis").under().enabled(p.auto_fill.is_some()),
            self.setting("autoFillRemote").under().enabled(p.auto_fill.is_some()),
            self.setting("autoFillLive").under().enabled(p.auto_fill.is_some()),
        ];
        if !self.f.parts.contains(&SettingsPart::Library) {
            queue.push(self.setting("similarListenBrainz"));
        }
        // Preserve playback preferences on profiles without the corresponding management pages.
        if !self.web() && !self.f.parts.contains(&SettingsPart::Downloads) {
            queue.push(self.setting("bridgeOffline"));
        }
        let mut sections = vec![(SectionId::Between, between), (SectionId::Autoplay, autoplay), (SectionId::Queue, queue)];
        if self.plays_on_bluetooth() && !self.f.parts.contains(&SettingsPart::Devices) {
            sections.push((SectionId::Devices, vec![self.setting("playOnBluetooth")]));
        }
        sections
    }

    fn sound(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        let effects_available = !p.sound_bypass && !self.f.dac_bit_perfect;
        let volume = vec![
            self.chips("replayGain"),
            self.setting("loudnessLevel").under().enabled(p.replay_gain != GainMode::Off),
        ];
        let mut advanced = vec![self.setting("compressor").enabled(effects_available)];
        if self.phone() {
            advanced.push(row(RowItem::CompressionMeter).under().enabled(effects_available && p.compressor.is_some()));
        }
        advanced.push(self.setting("volumeBoostDb").enabled(effects_available));
        let mut eq = vec![row(RowItem::Link { to: SettingsLink::Equalizer })];
        if self.web() {
            return vec![(SectionId::Equalizer, eq), (SectionId::Volume, volume), (SectionId::AdvancedOutput, advanced)];
        }
        // A guest has no Library page to follow the disabled row's instructions to.
        if p.third_party_lookups || self.f.parts.contains(&SettingsPart::Library) {
            eq.push(self.setting("autoEqEnabled").enabled(p.third_party_lookups));
        }
        if self.android() {
            eq.push(row(RowItem::Link { to: SettingsLink::SystemEffects }));
        }
        advanced.extend([self.setting("hiRes"), self.setting("maxRate")]);
        if self.android() {
            advanced.extend([self.setting("bitPerfect"), row(RowItem::Note { note: SettingsNote::Dac }), self.setting("offload")]);
        }
        advanced.push(self.setting("soundBypass"));
        vec![
            (SectionId::Output, vec![self.setting("profilePerOutput")]),
            (SectionId::Equalizer, eq),
            (SectionId::Effects, vec![self.chips("headphoneSound").enabled(effects_available)]),
            (SectionId::Volume, volume),
            (SectionId::AdvancedOutput, advanced),
        ]
    }

    fn look(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let p = self.p;
        let mut theme = vec![self.chips("season")];
        if self.phone() || self.client == SettingsClient::Terminal {
            theme.push(self.chips("theme"));
        }
        theme.push(self.setting("language"));
        let home = vec![row(RowItem::Link { to: SettingsLink::HomeRows })];
        if self.client == SettingsClient::Desktop {
            let mut window = vec![self.setting("closeKeepsPlaying"), self.setting("trayIcon")];
            if self.f.title_bar_choice {
                window.insert(0, self.setting("systemTitleBar"));
            }
            return vec![(SectionId::Theme, theme), (SectionId::Home, home), (SectionId::Screen, window)];
        }
        let mut out = vec![(SectionId::Theme, theme), (SectionId::Home, home)];
        if self.phone() {
            use crate::settings::DimIdle;
            let mut screen = vec![self.setting("hideStatusBar"), self.setting("keepAwake")];
            // Only on a car's own screen, the only place it changes anything.
            if self.f.car {
                screen.push(self.chips("controlsSide"));
            }
            if self.client == SettingsClient::Iphone {
                screen.push(self.setting("liveActivity"));
            }
            let protection = vec![
                self.setting("burnInProtection"),
                self.chips("dimWhenIdle").under().enabled(p.burn_in_protection),
                self.chips("dimLevel").under().enabled(p.burn_in_protection && p.dim_when_idle != DimIdle::Never),
            ];
            out.extend([(SectionId::Screen, screen), (SectionId::ScreenProtection, protection), (SectionId::Motion, vec![self.chips("motion")])]);
        }
        out
    }

    fn lyrics(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut display = Vec::new();
        if self.phone() {
            display.push(self.setting("lyricsSize"));
        }
        display.extend([self.setting("lyricsAutoSync"), self.chips("lyricsSweep"), self.setting("lyricsTranslation")]);
        if self.phone() {
            display.push(self.setting("lyricsKeepScreenOn"));
        }
        let online = self.p.online_lyrics();
        let mut sources = vec![self.setting("lyricsOnline")];
        let section = if self.phone() {
            sources.push(row(RowItem::Link { to: SettingsLink::LyricsSources }).enabled(online));
            SectionId::Sources
        } else if self.web() {
            SectionId::Sources
        } else {
            sources.extend(self.lyrics_sources().into_iter().map(|r| r.enabled(online)));
            SectionId::AskedOrder
        };
        vec![(SectionId::Display, display), (section, sources)]
    }

    /// Home's rows shown, in their order, then those not shown.
    fn home_rows(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let rows = |shown: &[HomeRow], on| shown.iter().map(|&r| row(RowItem::HomeRow { row: r, on })).collect();
        let mut out = vec![(SectionId::HomeRows, rows(&self.p.home_rows, true))];
        let hidden = crate::settings::home_rows_hidden(self.p.home_rows.clone());
        if !hidden.is_empty() {
            out.push((SectionId::HomeHidden, rows(&hidden, false)));
        }
        out
    }

    /// Every lyrics service in the order they are asked, each switched and keyed where it stands.
    fn lyrics_sources(&self) -> Vec<SettingsRow> {
        let mut ranked: Vec<SettingsRow> = (0..crate::lyrics_sources::LyricsService::ALL.len() as u32).map(|index| row(RowItem::LyricsSource { index })).collect();
        ranked.push(row(RowItem::Note { note: SettingsNote::LyricsSources }));
        ranked
    }

    /// AutoEQ is opt-in under Sound. The master lookup switch stays on Library's page.
    fn setup_online(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        vec![(SectionId::Online, vec![self.setting("lyricsOnline"), self.setting("similarListenBrainz")])]
    }

    fn library(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut out = Vec::new();
        if self.phone() {
            out.push((SectionId::Lists, vec![self.setting("tapAction"), self.setting("swipeRight"), self.setting("swipeLeft")]));
            out.push((SectionId::Playlists, vec![self.setting("playlistNotes")]));
        }
        if self.f.indexed && !self.web() {
            out.push((SectionId::Search, vec![row(RowItem::Action { action: SettingsAction::SyncLibrary }).enabled(!self.f.syncing)]));
        }
        out.push((SectionId::History, vec![self.setting("tasteModel")]));
        out.push((SectionId::Online, vec![self.setting("thirdPartyLookups"), self.setting("similarListenBrainz"), self.setting("updateImports")]));
        out
    }

    fn devices(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let mut devices = vec![row(RowItem::Link { to: SettingsLink::YourDevices }), self.setting("remoteControl")];
        if cfg!(unix) && self.client == SettingsClient::Desktop {
            devices.push(self.setting("localApi"));
        }
        if self.client == SettingsClient::Terminal {
            devices.push(row(RowItem::Action { action: SettingsAction::JoinJam }));
        }
        let mut groups = vec![(SectionId::Devices, devices)];
        // Casting runs over the plugin host's LAN, which a browser doesn't have.
        if !self.web() {
            let mut output = vec![
                self.setting("castDevices"),
                self.setting("castOriginal").under().enabled(self.p.cast_devices),
                self.setting("castVolumeStep").under().enabled(self.p.cast_devices),
            ];
            if self.plays_on_bluetooth() {
                output.push(self.setting("playOnBluetooth"));
            }
            groups.push((SectionId::Output, output));
        }
        groups
    }

    fn data(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        let f = self.f;
        let clear = |action, bytes: i64| row(RowItem::Action { action }).enabled(!f.storage_busy && bytes > 0);
        let unsent = row(RowItem::Unsent { waiting: f.unsent_waiting, dropped: f.unsent_dropped }).shown(f.unsent_waiting > 0 || f.unsent_dropped > 0);
        if self.web() {
            // A browser keeps no songs (no downloads, no stream cache to size or fill ahead), its covers are
            // the browser's own cache, and a backup holds plugins a browser runs apart from the core.
            let storage = vec![row(RowItem::Stored), unsent, clear(SettingsAction::ClearLyrics, f.lyrics_bytes)];
            return vec![(SectionId::Streaming, vec![self.setting("wifi")]), (SectionId::Storage, storage)];
        }
        let mut streaming = vec![self.setting("wifi")];
        if self.phone() {
            streaming.push(self.setting("mobile"));
        }
        let mut buffering = vec![self.setting("songsAheadWifi")];
        if self.phone() {
            buffering.push(self.setting("songsAheadMobile").under());
        }
        buffering.push(self.setting("cacheMb"));
        let mut downloads = vec![self.setting("download"), self.setting("bridgeOffline"), row(RowItem::Action { action: SettingsAction::DownloadFolder })];
        if self.client == SettingsClient::Iphone {
            downloads.retain(|r| r.item != RowItem::Action { action: SettingsAction::DownloadFolder });
        }
        if self.client == SettingsClient::Terminal {
            downloads.push(row(RowItem::Link { to: SettingsLink::Downloads }));
        }
        // What is kept and what clears it, no settings: the cache's size is buffering's.
        let mut storage = vec![
            row(RowItem::Stored),
            unsent,
            clear(SettingsAction::ClearStream, f.stream_bytes),
            clear(SettingsAction::ClearCovers, f.cover_bytes),
            clear(SettingsAction::ClearLyrics, f.lyrics_bytes),
        ];
        if f.parts.contains(&SettingsPart::Downloads) {
            storage.push(row(RowItem::Action { action: SettingsAction::ClearDownloads }).enabled(!f.storage_busy && f.has_downloads));
        }
        let backup = vec![row(RowItem::Action { action: SettingsAction::MakeBackup }), row(RowItem::Action { action: SettingsAction::RestoreBackup })];
        vec![(SectionId::Streaming, streaming), (SectionId::Buffering, buffering), (SectionId::Downloads, downloads), (SectionId::Storage, storage), (SectionId::Backup, backup)]
    }

    /// Updates: every client a release installs, the web's always the newest and a store's its store's.
    fn about(&self) -> Vec<(SectionId, Vec<SettingsRow>)> {
        if self.web() || self.f.store {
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
        // Streaming quality and Buffering: what streaming fetches and keeps.
        (SettingsPage::Data, _) => Streaming,
        _ => page_parts(page)[0],
    }
}

/// Page `page` as `client` draws it for these settings and facts: its sections in order, the
/// ones the profile opens ([`PageFacts::parts`]). Rows a setting hides are there with `shown` off, so
/// a search finds them; rows this client or device does not have are left out.
pub fn page(page: SettingsPage, client: SettingsClient, p: &StoredPrefs, f: &PageFacts) -> Vec<SettingsSection> {
    let b = Page { p, f, client };
    b.sections(page)
        .into_iter()
        .filter(|(id, rows)| !rows.is_empty() && f.parts.contains(&section_part(page, *id)))
        .map(|(id, rows)| SettingsSection { id, rows })
        .collect()
}

/// Android asks for one page to display or all pages to search. Resolve both from the same
/// snapshot so that server and lyrics row indices still refer to the displayed records.
#[derive(Debug, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PhoneSettings {
    pub state: SettingsState,
    pub pages: std::collections::HashMap<SettingsPage, Vec<SettingsSection>>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn phone_settings(prefs: StoredPrefs, requested: Option<SettingsPage>, facts: PageFacts, usb: bool) -> PhoneSettings {
    let client = SettingsClient::Phone;
    let state = settings_model::state(&prefs, settings_model::Output { dac_bit_perfect: facts.dac_bit_perfect, usb });
    let mut shown = pages(client, &facts.parts);
    if let Some(pg) = requested {
        // First run opens its own page outside the settings navigation.
        if pg == SettingsPage::SetupOnline {
            shown.push(pg);
        }
        shown.retain(|p| *p == pg);
    }
    let pages = shown.into_iter().map(|pg| (pg, page(pg, client, &prefs, &facts))).collect();
    PhoneSettings { state, pages }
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

    const ALL_PARTS: [SettingsPart; 12] = {
        use SettingsPart::*;
        [Profiles, ServerOptions, Look, Playback, Sound, Lyrics, Library, Devices, Streaming, Downloads, Storage, About]
    };

    fn facts() -> PageFacts {
        PageFacts { parts: ALL_PARTS.to_vec(), indexed: true, subsonic: true, folders: vec!["1".into(), "2".into()], car: true, ..PageFacts::default() }
    }

    fn every_row(client: SettingsClient, p: &StoredPrefs, f: &PageFacts) -> Vec<SettingsRow> {
        pages(client, &f.parts).into_iter().flat_map(|pg| page(pg, client, p, f)).flat_map(|s| s.rows).collect()
    }

    fn names(rows: &[SettingsRow], shown_only: bool) -> Vec<String> {
        rows.iter()
            .filter(|r| r.shown || !shown_only)
            .filter_map(|r| match &r.item {
                RowItem::Setting { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn clearing_downloads_requires_a_download_and_idle_storage() {
        for (has_downloads, storage_busy, enabled) in [(true, false, true), (true, true, false), (false, false, false)] {
            let f = PageFacts { has_downloads, storage_busy, ..facts() };
            for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Desktop, SettingsClient::Terminal] {
                let rows = every_row(client, &StoredPrefs::default(), &f);
                let row = rows.iter().find(|r| r.item == RowItem::Action { action: SettingsAction::ClearDownloads }).unwrap();
                assert_eq!(row.enabled, enabled, "{client:?}");
            }
        }
    }

    #[test]
    fn device_and_download_preferences_have_one_home() {
        let p = StoredPrefs::default();
        let facts = facts();
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let on = |pg| names(&page(pg, client, &p, &facts).into_iter().flat_map(|s| s.rows).collect::<Vec<_>>(), false);
            let all = names(&every_row(client, &p, &facts), false);
            for (pg, key) in [
                (SettingsPage::Playing, "autoFill"),
                (SettingsPage::Library, "similarListenBrainz"),
                (SettingsPage::Devices, "remoteControl"),
                (SettingsPage::Devices, "castDevices"),
                (SettingsPage::Devices, "playOnBluetooth"),
                (SettingsPage::Data, "bridgeOffline"),
                (SettingsPage::Sound, "profilePerOutput"),
            ] {
                assert!(on(pg).iter().any(|name| name == key), "{client:?} {pg:?} {key}");
                assert_eq!(all.iter().filter(|name| *name == key).count(), 1);
            }
        }
    }

    #[test]
    fn every_offered_setting_is_on_a_phone_page_once() {
        let p = StoredPrefs { servers: vec![SavedServer { id: "a".into(), alt_url: "http://b".into(), ..SavedServer::default() }], active_server_id: "a".into(), ..StoredPrefs::default() };
        let on_pages = names(&every_row(SettingsClient::Phone, &p, &facts()), false);
        let mut sorted = on_pages.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), on_pages.len(), "each once");
        // The equalizer's own screen has these, the Plugins page its switch, and the desktop alone its window's; the
        // Live Activity is the iPhone's. autoEqAuto is kept only for existing automatic presets.
        let elsewhere = ["autoEqAuto", "offlineMode", "eq", "eqMode", "eqPreampDb", "limiterThresholdDb", "mono", "limiter", "eqLayout", "pluginsOff", "systemTitleBar", "closeKeepsPlaying", "trayIcon", "localApi", "liveActivity"];
        for (name, _) in settings_model::values(&p) {
            if elsewhere.contains(&name) {
                continue;
            }
            assert!(on_pages.iter().any(|n| n == name), "{name} is on no page");
        }
    }

    /// Whether `name`'s row acts for `p` on `client`'s pages.
    fn live(client: SettingsClient, p: &StoredPrefs, name: &str) -> bool {
        every_row(client, p, &facts()).iter().any(|r| r.shown && r.enabled && matches!(&r.item, RowItem::Setting { name: key, .. } if key == name))
    }

    #[test]
    fn rows_follow_the_settings() {
        let live = |p: &StoredPrefs, name: &str| live(SettingsClient::Phone, p, name);
        let d = StoredPrefs::default();
        assert!(live(&d, "crossfadeSec") && !live(&StoredPrefs { auto_mix: crate::settings::AutoMixMode::Dj, ..d.clone() }, "crossfadeSec"), "AutoMix plans its own");
        let mixing = [StoredPrefs { auto_mix: crate::settings::AutoMixMode::Dj, ..d.clone() }, StoredPrefs { crossfade_sec: 4, ..d.clone() }];
        assert!(!live(&d, "crossfadeKeepAlbums") && mixing.iter().all(|p| live(p, "crossfadeKeepAlbums")), "only while songs mix");
        assert!(!live(&StoredPrefs { auto_fill: None, ..d.clone() }, "autoFillBasis") && live(&d, "autoFillBasis"));
        assert!(live(&d, "loudnessLevel") && !live(&StoredPrefs { replay_gain: GainMode::Off, ..d.clone() }, "loudnessLevel"));
        assert!(!live(&d, "dimLevel") && live(&StoredPrefs { burn_in_protection: true, dim_when_idle: crate::settings::DimIdle::Minute, ..d.clone() }, "dimLevel"));
        assert!(live(&StoredPrefs { lyrics_online: false, lyrics_auto_sync: false, ..d.clone() }, "lyricsSweep"));
    }

    /// Page `pg`'s sections on `client`, each with its settings' names (a link or an action as `>` and its kind).
    fn layout(pg: SettingsPage, client: SettingsClient, f: &PageFacts) -> Vec<(SectionId, Vec<String>)> {
        let d = StoredPrefs::default();
        page(pg, client, &d, f)
            .into_iter()
            .map(|sec| {
                let rows = sec.rows.iter().filter_map(|r| match &r.item {
                    RowItem::Setting { name, .. } => Some(format!("{}{}", "  ".repeat(r.depth as usize), name)),
                    RowItem::Link { to } => Some(format!(">{to:?}")),
                    RowItem::Action { action } => Some(format!(">{action:?}")),
                    _ => None,
                });
                (sec.id, rows.collect())
            })
            .collect()
    }

    /// Settings stay grouped by purpose across clients.
    #[test]
    fn sections_group_rows_by_purpose() {
        use SectionId::*;
        let s = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();

        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Terminal, SettingsClient::Desktop, SettingsClient::Web] {
            let playing = layout(SettingsPage::Playing, client, &facts());
            let (_, queue) = playing.iter().find(|(id, _)| *id == Queue).unwrap();
            assert_eq!(queue[..2], ["skipExplicit", "offerPreviousQueue"], "{client:?}");
        }

        let look = layout(SettingsPage::Look, SettingsClient::Phone, &facts());
        assert_eq!(look[2..], [
            (Screen, s(&["hideStatusBar", "keepAwake", "controlsSide"])),
            (ScreenProtection, s(&["burnInProtection", "  dimWhenIdle", "  dimLevel"])),
            (Motion, s(&["motion"])),
        ]);

        for client in [SettingsClient::Phone, SettingsClient::Iphone] {
            let library = layout(SettingsPage::Library, client, &facts());
            assert_eq!(library[..2], [(Lists, s(&["tapAction", "swipeRight", "swipeLeft"])), (Playlists, s(&["playlistNotes"]))], "{client:?}");
        }

        let lyrics = layout(SettingsPage::Lyrics, SettingsClient::Phone, &facts());
        assert_eq!(lyrics[0], (Display, s(&["lyricsSize", "lyricsAutoSync", "lyricsSweep", "lyricsTranslation", "lyricsKeepScreenOn"])));

        assert_eq!(lyrics[1], (Sources, s(&["lyricsOnline", ">LyricsSources"])));
        for client in [SettingsClient::Desktop, SettingsClient::Terminal] {
            let lyrics = layout(SettingsPage::Lyrics, client, &facts());
            assert_eq!(lyrics[1..], [(AskedOrder, s(&["lyricsOnline"]))]);
        }

        let data = layout(SettingsPage::Data, SettingsClient::Phone, &facts());
        assert_eq!(data[..2], [(Streaming, s(&["wifi", "mobile"])), (Buffering, s(&["songsAheadWifi", "  songsAheadMobile", "cacheMb"]))]);
        for client in [SettingsClient::Desktop, SettingsClient::Terminal] {
            let data = layout(SettingsPage::Data, client, &facts());
            assert_eq!(data[..2], [(Streaming, s(&["wifi"])), (Buffering, s(&["songsAheadWifi", "cacheMb"]))], "{client:?}");
        }
        // Buffering is streaming's: a profile that streams nothing has neither.
        let no_streaming = PageFacts { parts: ALL_PARTS.into_iter().filter(|p| *p != SettingsPart::Streaming).collect(), ..facts() };
        let ids: Vec<_> = layout(SettingsPage::Data, SettingsClient::Phone, &no_streaming).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, [Downloads, Storage, Backup]);
    }

    #[test]
    fn sound_starts_with_the_output_and_keeps_bypassed_settings_visible() {
        use SectionId::*;
        let bypass = StoredPrefs { sound_bypass: true, ..StoredPrefs::default() };
        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let sound = layout(SettingsPage::Sound, client, &facts());
            assert_eq!(sound.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [Output, Equalizer, Effects, Volume, AdvancedOutput]);
            assert_eq!(sound[0].1, ["profilePerOutput"]);
            assert_eq!(sound[2].1, ["headphoneSound"]);
            assert_eq!(sound[3].1, ["replayGain", "  loudnessLevel"]);
            let mut advanced = vec!["compressor", "volumeBoostDb", "hiRes", "maxRate"];
            if client == SettingsClient::Phone {
                advanced.extend(["bitPerfect", "offload"]);
            }
            advanced.push("soundBypass");
            assert_eq!(sound[4].1, advanced);
            let rows = page(SettingsPage::Sound, client, &bypass, &facts());
            let disabled: Vec<_> = rows.into_iter().flat_map(|s| s.rows).filter(|r| r.shown && !r.enabled).collect();
            assert_eq!(names(&disabled, true), ["headphoneSound", "compressor", "volumeBoostDb"]);
        }
    }

    #[test]
    fn a_switch_grays_the_rows_under_it_and_moves_none() {
        let d = StoredPrefs::default();
        let switched = [
            StoredPrefs { cast_devices: !d.cast_devices, auto_mix: crate::settings::AutoMixMode::Dj, compressor: Some(crate::settings::CompressorPreset::Car), auto_fill: None, burn_in_protection: true, replay_gain: GainMode::Off, theme: crate::settings::ThemeMode::Light, lyrics_online: false, ..d.clone() },
            d.clone(),
        ];
        // Only a row's value and whether it acts may change.
        let position = |mut row: SettingsRow| {
            if let RowItem::Setting { control, .. } = &mut row.item {
                match control {
                    SettingControl::Switch { value } => *value = false,
                    SettingControl::Choice { value, .. } | SettingControl::Flags { value, .. } => value.clear(),
                    SettingControl::Level { value, .. } => *value = 0.0,
                }
            }
            (row.item, row.shown, row.depth)
        };
        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Desktop, SettingsClient::Terminal, SettingsClient::Web] {
            let [after, before] = switched.each_ref().map(|p| every_row(client, p, &facts()));
            assert_eq!(after.len(), before.len(), "{client:?}");
            assert!(after.iter().zip(&before).any(|(a, b)| !a.enabled && b.enabled), "{client:?} grays out a row");
            for (i, (a, b)) in after.into_iter().zip(before).enumerate() {
                assert_eq!(position(a), position(b), "{client:?} row {i}");
            }
        }
    }

    /// The iPhone has every row Android has but those iOS gives no app.
    #[test]
    fn an_iphone_offers_a_phones_rows_but_what_ios_withholds() {
        let (p, f) = (StoredPrefs::default(), facts());
        let phone = names(&every_row(SettingsClient::Phone, &p, &f), false);
        let iphone = names(&every_row(SettingsClient::Iphone, &p, &f), false);
        let gone: Vec<&String> = phone.iter().filter(|n| !iphone.contains(n)).collect();
        assert_eq!(gone, ["bitPerfect", "offload", "playOnBluetooth"]);
        let own: Vec<&String> = iphone.iter().filter(|n| !phone.contains(n)).collect();
        assert_eq!(own, ["liveActivity"], "iOS's own, and nothing else Android lacks");
        let has = |c, item: &RowItem| every_row(c, &p, &f).iter().any(|r| r.item == *item);
        for item in [RowItem::Link { to: SettingsLink::SystemEffects }, RowItem::Action { action: SettingsAction::DownloadFolder }, RowItem::Note { note: SettingsNote::Dac }] {
            assert!(has(SettingsClient::Phone, &item) && !has(SettingsClient::Iphone, &item), "{item:?}");
        }
    }

    #[test]
    fn each_client_offers_its_own() {
        let d = StoredPrefs::default();
        let phone = names(&every_row(SettingsClient::Phone, &d, &facts()), false);
        for client in [SettingsClient::Desktop, SettingsClient::Terminal] {
            let rows = every_row(client, &d, &facts());
            let has = names(&rows, false);
            assert!(!rows.iter().any(|r| matches!(r.item, RowItem::Setting { control: SettingControl::Flags { .. }, .. })));
            for phone_only in ["swipeLeft", "tapAction", "offload", "bitPerfect", "lyricsKeepScreenOn", "motion", "hideStatusBar", "keepAwake", "mobile", "songsAheadMobile", "altMaxBitRate"] {
                assert!(phone.iter().any(|n| n == phone_only) && !has.iter().any(|n| n == phone_only), "{phone_only} offered by {client:?}");
            }
            assert!(has.iter().any(|n| n == "playOnBluetooth"), "{client:?} plays when Bluetooth connects");
            assert!(rows.iter().any(|r| matches!(r.item, RowItem::LyricsSource { .. })), "the services are on the lyrics page");
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::LyricsSources));
        }
        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let sound = page(SettingsPage::Sound, client, &d, &facts());
            let rows: Vec<_> = sound.into_iter().flat_map(|s| s.rows).collect();
            let auto: Vec<_> = names(&rows, true).into_iter().filter(|n| n.starts_with("autoEq")).collect();
            assert_eq!(auto, ["autoEqEnabled"], "{client:?}");
            let blocked = StoredPrefs { third_party_lookups: false, ..d.clone() };
            assert!(!live(client, &blocked, "autoEqEnabled"));
            let guest = PageFacts { parts: vec![SettingsPart::Sound], ..facts() };
            assert!(!names(&every_row(client, &blocked, &guest), true).iter().any(|name| name == "autoEqEnabled"));
        }
        let terminal = names(&every_row(SettingsClient::Terminal, &d, &facts()), false);
        assert!(terminal.iter().any(|n| n == "soundBypass"));
        // The terminal paints its page in the season's colors, light, dark or black.
        assert!(["season", "theme"].iter().all(|n| terminal.iter().any(|t| t == n)));
        let desktop = names(&every_row(SettingsClient::Desktop, &d, &facts()), false);
        assert!(desktop.iter().any(|n| n == "soundBypass"));
        assert!(!desktop.iter().chain(&phone).chain(&terminal).any(|n| n == "offlineMode"));
        assert!(!d.local_api);
        assert_eq!(desktop.iter().any(|n| n == "localApi"), cfg!(unix));
        for client in [SettingsClient::Phone, SettingsClient::Terminal, SettingsClient::Web] {
            let has = names(&every_row(client, &d, &facts()), false);
            assert!(!has.iter().any(|n| n == "localApi"));
            for window in ["closeKeepsPlaying", "trayIcon"] {
                assert!(desktop.iter().any(|n| n == window) && !has.iter().any(|n| n == window), "{window} offered by {client:?}");
            }
        }
        // Not on a car's screen: no side for the controls.
        let parked = PageFacts { car: false, ..facts() };
        assert!(!names(&every_row(SettingsClient::Phone, &d, &parked), false).iter().any(|n| n == "controlsSide"));
        // A nightly build has no beta channel to choose.
        let nightly = PageFacts { nightly: true, ..facts() };
        assert!(!names(&every_row(SettingsClient::Phone, &d, &nightly), false).iter().any(|n| n == "updateBeta"));
        // Only a window whose title bar nori draws can take the system's instead.
        let titled = PageFacts { title_bar_choice: true, ..facts() };
        let title_bar = |client, f: &PageFacts| names(&every_row(client, &d, f), false).iter().any(|n| n == "systemTitleBar");
        assert!(title_bar(SettingsClient::Desktop, &titled) && !title_bar(SettingsClient::Desktop, &facts()));
        // A store's build checks for no updates of its own.
        let store = PageFacts { store: true, ..facts() };
        for client in [SettingsClient::Phone, SettingsClient::Desktop] {
            assert!(!names(&every_row(client, &d, &store), false).iter().any(|n| n == "updateCheck"));
        }
    }

    #[test]
    fn home_rows_are_a_page_look_links_to() {
        use HomeRow::{Newest, Playlists, Recent, TopSongs};
        let p = StoredPrefs { home_rows: vec![Newest, Playlists, Recent], ..StoredPrefs::default() };
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal, SettingsClient::Web] {
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::HomeRows), "{client:?}: not a category of its own");
            let look = page(SettingsPage::Look, client, &p, &facts());
            let links: Vec<_> = look.iter().flat_map(|s| &s.rows).filter_map(|r| match r.item {
                RowItem::Link { to } => Some(to),
                _ => None,
            }).collect();
            assert_eq!(links, [SettingsLink::HomeRows], "{client:?}");
            assert!(!look.iter().flat_map(|s| &s.rows).any(|r| matches!(r.item, RowItem::HomeRow { .. })), "{client:?}: none on Look itself");
        }
        let rows = page(SettingsPage::HomeRows, SettingsClient::Desktop, &p, &facts());
        let rows: Vec<_> = rows.iter().flat_map(|s| s.rows.iter()).filter_map(|r| match r.item {
            RowItem::HomeRow { row, on } => Some((row, on)),
            _ => None,
        }).collect();
        assert_eq!(rows[..4], [(Newest, true), (Playlists, true), (Recent, true), (TopSongs, false)], "shown in order, then the rest");
        assert!(rows[3..].iter().all(|(r, on)| !on && *r != Playlists));
        let all = StoredPrefs { home_rows: HomeRow::FRESH.to_vec(), ..p.clone() };
        let ids: Vec<_> = page(SettingsPage::HomeRows, SettingsClient::Web, &all, &facts()).iter().map(|s| s.id).collect();
        assert_eq!(ids, [SectionId::HomeRows], "nothing left to show");
    }

    #[test]
    fn every_client_reaches_your_devices_from_the_devices_page() {
        let d = StoredPrefs::default();
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal, SettingsClient::Web] {
            let devices = page(SettingsPage::Devices, client, &d, &facts());
            let devices = devices.iter().find(|s| s.id == SectionId::Devices).expect("Other devices");
            assert_eq!(devices.rows[0].item, RowItem::Link { to: SettingsLink::YourDevices }, "{client:?}");
        }
    }

    #[test]
    fn the_first_runs_online_page_holds_each_lookups_own_switch() {
        let d = StoredPrefs::default();
        let want = ["lyricsOnline", "similarListenBrainz"];
        assert_eq!(crate::setup::setup_asks(crate::setup::SetupStep::Online), want, "the first run's question asks every client's switches");
        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Desktop, SettingsClient::Terminal, SettingsClient::Web] {
            assert!(!pages(client, &ALL_PARTS).contains(&SettingsPage::SetupOnline), "{client:?}: not a category of its own");
            let rows: Vec<SettingsRow> = page(SettingsPage::SetupOnline, client, &d, &facts()).into_iter().flat_map(|s| s.rows).collect();
            assert_eq!(names(&rows, true), want, "{client:?}");
            let settings = names(&every_row(client, &d, &facts()), true);
            assert!(want.iter().all(|n| settings.iter().any(|s| s == n)), "{client:?}: each also on a page of Settings, to change later");
        }
        let no_lyrics = PageFacts { parts: ALL_PARTS.into_iter().filter(|p| *p != SettingsPart::Lyrics).collect(), ..facts() };
        let rows: Vec<SettingsRow> = page(SettingsPage::SetupOnline, SettingsClient::Phone, &d, &no_lyrics).into_iter().flat_map(|s| s.rows).collect();
        assert_eq!(names(&rows, true), want, "the same switches whatever the profile: the settings are the app's");
    }

    #[test]
    fn a_browser_offers_what_applies_there() {
        let d = StoredPrefs::default();
        let sound = layout(SettingsPage::Sound, SettingsClient::Web, &facts());
        assert_eq!(sound.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [SectionId::Equalizer, SectionId::Volume, SectionId::AdvancedOutput]);
        assert_eq!(sound[1].1, ["replayGain", "  loudnessLevel"]);
        assert_eq!(sound[2].1, ["compressor", "volumeBoostDb"]);
        assert_eq!(pages(SettingsClient::Web, &ALL_PARTS), [SettingsPage::Playing, SettingsPage::Sound, SettingsPage::Look, SettingsPage::Lyrics, SettingsPage::Library, SettingsPage::Devices, SettingsPage::Data, SettingsPage::About]);
        // About has no updates to check in a browser: the page draws itself.
        assert!(page(SettingsPage::About, SettingsClient::Web, &d, &facts()).is_empty());
        let rows = every_row(SettingsClient::Web, &d, &facts());
        let has = names(&rows, false);
        for kept in ["autoMix", "crossfadeSec", "replayGain", "loudnessLevel", "compressor", "lyricsAutoSync", "lyricsSweep", "remoteControl", "season", "wifi"] {
            assert!(has.iter().any(|n| n == kept), "{kept} is on the web's pages");
        }
        for left in ["theme", "offlineMode", "bridgeOffline", "playOnBluetooth", "hiRes", "maxRate", "soundBypass", "autoEqEnabled", "headphoneSound", "cacheMb", "download", "songsAheadWifi", "accent", "lyricsSize"] {
            assert!(!has.iter().any(|n| n == left), "{left} is not offered in a browser");
        }
        let links: Vec<_> = rows.iter().filter_map(|r| match r.item {
            RowItem::Link { to } => Some(to),
            _ => None,
        }).collect();
        assert_eq!(links, [SettingsLink::Equalizer, SettingsLink::HomeRows, SettingsLink::YourDevices], "the equalizer, the Home rows and Your devices are the web's pages within Settings");
        let actions: Vec<_> = rows.iter().filter_map(|r| match r.item {
            RowItem::Action { action } => Some(action),
            _ => None,
        }).collect();
        assert_eq!(actions, [SettingsAction::ClearLyrics], "a browser keeps no songs, covers or backups of its own");
        assert!(!rows.iter().any(|r| matches!(r.item, RowItem::LyricsSource { .. })), "nothing the web has no screen or work for");
        let data = page(SettingsPage::Data, SettingsClient::Web, &d, &facts());
        assert_eq!(data.iter().map(|s| s.id).collect::<Vec<_>>(), [SectionId::Streaming, SectionId::Storage]);
        assert!(!live(SettingsClient::Web, &StoredPrefs { auto_mix: crate::settings::AutoMixMode::Dj, ..d.clone() }, "crossfadeSec"), "AutoMix plans its own");
    }

    #[test]
    fn library_preferences_do_not_require_an_index_or_saved_server_queues() {
        let d = StoredPrefs::default();
        for client in [SettingsClient::Phone, SettingsClient::Iphone, SettingsClient::Terminal, SettingsClient::Desktop, SettingsClient::Web] {
            for indexed in [false, true] {
                let profile = PageFacts { indexed, subsonic: false, ..facts() };
                let rows = every_row(client, &d, &profile);
                let scan = rows.iter().any(|r| r.item == RowItem::Action { action: SettingsAction::SyncLibrary });
                assert_eq!(scan, indexed && client != SettingsClient::Web, "{client:?}");
                let settings = names(&rows, true);
                assert!(!settings.iter().any(|k| k == "queueOffer"));
                for key in ["tasteModel", "thirdPartyLookups", "similarListenBrainz", "wifi"] {
                    assert_eq!(settings.iter().filter(|k| *k == key).count(), 1, "{client:?}: {key}");
                }
            }
        }
    }

    #[test]
    fn devices_are_reachable_even_without_library_settings() {
        let local = PageFacts { parts: vec![SettingsPart::Profiles, SettingsPart::ServerOptions, SettingsPart::Devices], ..Default::default() };
        let d = StoredPrefs::default();
        for client in [SettingsClient::Phone, SettingsClient::Terminal, SettingsClient::Desktop, SettingsClient::Web] {
            let pages = pages(client, &local.parts);
            assert!(pages.contains(&SettingsPage::Devices) && !pages.contains(&SettingsPage::Library));
            let sections = page(SettingsPage::Devices, client, &d, &local);
            let rows = &sections[0].rows;
            assert_eq!(rows[0].item, RowItem::Link { to: SettingsLink::YourDevices });
            assert!(rows.iter().any(|r| matches!(&r.item, RowItem::Setting { name, .. } if name == "remoteControl")));
        }
    }

    #[test]
    fn a_guest_sees_only_this_devices_settings() {
        let guest = PageFacts { indexed: false, subsonic: false, parts: ALL_PARTS.into_iter().filter(|p| !matches!(p, SettingsPart::ServerOptions | SettingsPart::Library | SettingsPart::Devices | SettingsPart::Downloads)).collect(), ..facts() };
        let d = StoredPrefs { servers: vec![SavedServer { id: "a".into(), ..SavedServer::default() }], active_server_id: "a".into(), ..StoredPrefs::default() };
        assert!(!pages(SettingsClient::Phone, &guest.parts).contains(&SettingsPage::Library));
        let servers = page(SettingsPage::Servers, SettingsClient::Phone, &d, &guest);
        assert_eq!(servers.iter().map(|s| s.id).collect::<Vec<_>>(), [SectionId::Accounts]);
        assert!(!servers[0].rows.iter().any(|r| matches!(r.item, RowItem::Action { action: SettingsAction::AddServer })));
        let data = page(SettingsPage::Data, SettingsClient::Phone, &d, &guest);
        assert_eq!(data.iter().map(|s| s.id).collect::<Vec<_>>(), [SectionId::Streaming, SectionId::Buffering, SectionId::Storage, SectionId::Backup]);
    }

    /// The profiles page lists the groups and the profiles in no group, a group's members under it, one step in.
    #[test]
    fn a_member_is_listed_under_its_group() {
        let group = SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, members: vec!["b".into()], ..SavedServer::default() };
        let d = StoredPrefs { servers: vec![SavedServer { id: "b".into(), ..SavedServer::default() }, SavedServer { id: "a".into(), ..SavedServer::default() }, group], active_server_id: "a".into(), ..StoredPrefs::default() };
        let servers = page(SettingsPage::Servers, SettingsClient::Phone, &d, &facts());
        let listed: Vec<(u32, u8)> = servers[0].rows.iter().filter_map(|r| if let RowItem::Server { index } = r.item { Some((index, r.depth)) } else { None }).collect();
        assert_eq!(listed, [(1, 0), (2, 0), (0, 1)]);
    }

    #[test]
    fn storage_holds_no_settings() {
        let d = StoredPrefs::default();
        for client in [SettingsClient::Phone, SettingsClient::Desktop, SettingsClient::Terminal] {
            let data = page(SettingsPage::Data, client, &d, &facts());
            let storage = data.iter().find(|s| s.id == SectionId::Storage).unwrap();
            assert!(!storage.rows.iter().any(|r| matches!(r.item, RowItem::Setting { .. })), "{client:?}");
            let buffering = data.iter().find(|s| s.id == SectionId::Buffering).unwrap();
            assert!(buffering.rows.iter().any(|r| matches!(&r.item, RowItem::Setting { name, .. } if name == "cacheMb")), "{client:?}");
        }
    }

    #[test]
    fn unsent_changes_show_when_there_are_some() {
        let d = StoredPrefs::default();
        let unsent = |f: PageFacts| {
            let data = page(SettingsPage::Data, SettingsClient::Phone, &d, &f);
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
            RowItem::Setting { name, control } if name == "volumeBoostDb" => Some(control),
            _ => None,
        });
        assert_eq!(boost, Some(&SettingControl::Level { min: 0.0, max: 12.0, value: 3.0 }), "the slider's range is the setting's");
        let folders: Vec<(bool, String)> = rows.iter().filter_map(|r| match &r.item {
            RowItem::MusicFolder { on, tapped, .. } => Some((*on, tapped.clone())),
            _ => None,
        }).collect();
        assert_eq!(folders, [(true, "2".to_string()), (true, "1".to_string())]);
    }

    #[test]
    fn phone_search_and_navigation_use_the_same_visible_pages() {
        let p = StoredPrefs { lyrics_online: true, third_party_lookups: false, ..Default::default() };
        let f = PageFacts { parts: vec![SettingsPart::Playback], dac_bit_perfect: true, ..Default::default() };
        let search = phone_settings(p.clone(), None, f.clone(), true);
        assert!(!search.state.lyrics_online);
        assert_eq!(search.state.eq_status, settings_model::EqStatus::BitPerfect);
        assert_eq!(search.pages.len(), 1);
        assert_eq!(search, phone_settings(p.clone(), Some(SettingsPage::Playing), f.clone(), true));
        assert!(phone_settings(p.clone(), Some(SettingsPage::Look), f.clone(), true).pages.is_empty());
        assert!(phone_settings(p, Some(SettingsPage::SetupOnline), f, true).pages.contains_key(&SettingsPage::SetupOnline));
    }
}
