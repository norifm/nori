//! A plugin's manifest, as the SDK's `plugin!` keeps it in the wasm's `nori:plugin` custom section:
//! what it is, extends, may reach, overrides and shows. Read before any of the plugin runs.

use std::collections::BTreeMap;

use nori_plugin_index::section::{custom_section, Section};
use serde::{Deserialize, Serialize};
pub use nori_plugin_index::section::{API, POINTS};

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Reverse DNS ("fm.nori.orbit").
    pub id: String,
    pub version: String,
    /// The `nori:plugin` major version it was built for.
    pub api: u32,
    pub category: Category,
    /// Its extension points: only these of its exports are called.
    pub points: Vec<&'static str>,
    pub stage: Option<Slot>,
    /// Hosts it may send HTTP to; a leading `*.` takes in their subdomains. `lan`, `server` and `*`
    /// name no host ([`Manifest::lan`], [`Manifest::server`], [`Manifest::any_host`]).
    pub net: Vec<String>,
    /// Hosts whose cookies the sign-in page hands back.
    pub signin: Vec<String>,
    /// nori's values it overrides, by key ("playback.speed").
    pub overrides: Vec<String>,
    pub rows: Vec<RowSpec>,
    pub menu: Vec<MenuSpec>,
    /// The places in nori's screens it fills.
    pub places: Vec<Place>,
    /// Its shelves on Home, in order: each an id, its title's key in the plugin's strings.
    pub shelves: Vec<String>,
    /// The Bluetooth devices it reaches and is offered to control.
    pub devices: Vec<DeviceFilter>,
    pub permissions: Vec<Permission>,
    /// The events its `hooks` export hears.
    pub hooks: Vec<Hook>,
    /// What may start nori while it is closed, for it.
    pub wake: Vec<WakeEvent>,
    /// Commands other apps may run, each its `lifecycle.action` id.
    pub commands: Vec<String>,
    /// Its cache's quota, bytes.
    pub cache_bytes: u64,
    pub assets: Vec<AssetSpec>,
    /// The sizes, px square, at which its cover addresses' image server keeps pictures ready; empty: any.
    pub cover_sizes: Vec<u32>,
    /// The pipes of other programs it may open.
    pub pipes: Vec<PipeGrant>,
    /// A provider's songs' public addresses.
    pub song_link: Option<SongLink>,
    /// A provider's sign-in on the person's other devices.
    pub sign_in_copy: SignInCopy,
    /// How a jam's guest gets a provider's songs.
    pub guest_streams: GuestStreams,
    /// The USB devices it speaks HID to.
    pub usb: Vec<UsbFilter>,
    /// The devices whose own equalizer it speaks for.
    pub equalizers: Vec<Equalizer>,
}

/// A provider's songs' public address: one whose id starts with `ids` is `url` with the rest of its id
/// for `{id}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongLink {
    pub ids: String,
    pub url: String,
}

impl SongLink {
    /// Song `id`'s address; none for an id it doesn't take.
    pub fn of(&self, id: &str) -> Option<String> {
        let rest = id.strip_prefix(self.ids.as_str()).filter(|r| !r.is_empty())?;
        Some(self.url.replace("{id}", rest))
    }
}

/// A USB device's HID interface a plugin speaks to, and how each report it may send there starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbFilter {
    pub model: crate::UsbModel,
    /// Reports that only ask.
    pub reads: Vec<ReportStart>,
    /// Those that change what the device plays, and those that have it store that: sent only within a save
    /// the user confirmed.
    pub writes: Vec<ReportStart>,
    pub stores: Vec<ReportStart>,
    pub controls: Vec<ReportStart>,
    pub sequence: bool,
}

/// A device whose own equalizer a plugin speaks for, known by its output's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Equalizer {
    pub id: String,
    pub name: String,
    pub port: nori_player::outputs::OutputPort,
    /// `*` for any run of characters, ignoring case.
    pub outputs: Vec<String>,
}

impl Equalizer {
    /// Whether it is what plays on `output` (its key).
    fn plays_on(&self, output: &str) -> bool {
        let (port, name) = nori_player::outputs::parts(output);
        port == self.port && name.is_some_and(|n| self.outputs.iter().any(|o| glob(&o.to_lowercase(), &n.trim().to_lowercase())))
    }
}

/// How a report starts, from its report ID on: `07 bb ?? 15`, where `??` is any byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportStart(Vec<Option<u8>>);

impl ReportStart {
    /// None unless it names the report ID and another byte: a start of one byte would let nearly any report
    /// through.
    fn read(text: &str) -> Option<ReportStart> {
        let byte = |b: &str| match b {
            "??" => Some(None),
            b if b.len() == 2 && b.bytes().all(|c| c.is_ascii_hexdigit()) => u8::from_str_radix(b, 16).ok().map(Some),
            _ => None,
        };
        let bytes = text.split(' ').map(byte).collect::<Option<Vec<_>>>()?;
        (bytes[0].is_some() && bytes.iter().flatten().count() >= 2).then_some(ReportStart(bytes))
    }

    /// Whether some report starts as both say.
    fn overlaps(&self, other: &ReportStart) -> bool {
        self.0.iter().zip(&other.0).all(|(a, b)| a.is_none() || b.is_none() || a == b)
    }

    /// Whether `report` starts so.
    pub(crate) fn starts(&self, report: &[u8]) -> bool {
        report.len() >= self.0.len() && self.0.iter().zip(report).all(|(p, b)| p.is_none_or(|p| p == *b))
    }
}

/// A pipe a plugin may open: one name, or every name that starts with it (a manifest's `discord-ipc-*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PipeGrant {
    pub name: String,
    pub prefix: bool,
}

/// Discord's pipes, `discord-ipc-<n>`: its desktop app takes the first free one.
const DISCORD: &str = "discord-ipc-";

impl PipeGrant {
    /// As a manifest writes it: a prefix with a trailing `*`.
    fn read(entry: &str) -> PipeGrant {
        match entry.strip_suffix('*') {
            Some(start) => PipeGrant { name: start.to_string(), prefix: true },
            None => PipeGrant { name: entry.to_string(), prefix: false },
        }
    }

    /// Whether a plugin may be granted it: one of Discord's pipes ([`app_pipe`]), or every one of them.
    fn admitted(&self) -> bool {
        match self.prefix {
            true => self.name == DISCORD,
            false => app_pipe(&self.name),
        }
    }

    /// Whether it takes in the pipe named `name`.
    fn covers(&self, name: &str) -> bool {
        match self.prefix {
            true => name.starts_with(&self.name),
            false => name == self.name,
        }
    }
}

/// Whether `name` is the pipe of an app plugins may talk to: Discord's (`discord-ipc-<n>`), whose RPC
/// tells who the user is there and sets their activity, and asks the user itself for more. Never one whose program runs what it is told (mpv's IPC), nor the
/// system's own services (the D-Bus session bus, Docker, the compositor, PipeWire).
fn app_pipe(name: &str) -> bool {
    name.strip_prefix(DISCORD).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `pipes` let a plugin open the pipe named `name`: an app's pipe one of them takes in.
pub(crate) fn opens(pipes: &[PipeGrant], name: &str) -> bool {
    app_pipe(name) && pipes.iter().any(|p| p.covers(name))
}

/// Whether a provider's sign-in may go to the person's other devices, as its manifest says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInCopy {
    /// Each device signs in itself: what a plugin that says nothing gets.
    EachDevice,
    Copied,
}

/// How a jam's guest gets a provider's songs, as its manifest says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStreams {
    /// Only through the host on its network: what a plugin that says nothing gets.
    SameNetwork,
    /// The address the host resolved, which works on any device for hours.
    HostAddress,
    /// The guest's own lookup by the song's id, signed out.
    GuestLookup,
}

/// The page of Get plugins a plugin is listed on, as its manifest says and its repo's index repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Category {
    /// A music service to play from.
    Service,
    /// Headphones, speakers and other devices.
    Device,
    /// How music plays and sounds.
    Playback,
    Other,
}

impl Category {
    /// In [`nori_plugin_index::section::CATEGORIES`]' order.
    const ALL: [Category; 4] = [Category::Service, Category::Device, Category::Playback, Category::Other];

    /// Its name in an index.
    pub fn name(self) -> &'static str {
        nori_plugin_index::section::CATEGORIES[self as usize]
    }

    /// The category an index names, as [`nori_plugin_index::section::category_named`] reads it.
    pub fn named(name: Option<&str>) -> Category {
        Category::ALL[nori_plugin_index::section::category_named(name) as usize]
    }
}

/// What a plugin may do beyond its own data and rows; the install sheet lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Permission {
    PlaybackRead,
    PlaybackControl,
    LibraryRead,
    LibraryWrite,
    Subsonic,
    Schedule,
}

/// An event of nori's a plugin hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Hook {
    PlaybackStarted,
    PlaybackPaused,
    SongChanged,
    QueueChanged,
    FavoriteChanged,
    ProfileOpened,
    RouteChanged,
    DeviceConnected,
    SettingChanged,
    MediaButton,
    LyricLine,
    OutputPicker,
}

impl Hook {
    pub(crate) const ALL: [Hook; 12] = [Hook::PlaybackStarted, Hook::PlaybackPaused, Hook::SongChanged, Hook::QueueChanged, Hook::FavoriteChanged, Hook::ProfileOpened, Hook::RouteChanged, Hook::DeviceConnected, Hook::SettingChanged, Hook::MediaButton, Hook::LyricLine, Hook::OutputPicker];
}

/// What starts nori while it is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum WakeEvent {
    BluetoothConnected,
    Boot,
}

impl WakeEvent {
    pub(crate) const ALL: [WakeEvent; 2] = [WakeEvent::BluetoothConnected, WakeEvent::Boot];

    /// As `wake.want` and the `woke` hook name it.
    pub fn name(self) -> &'static str {
        match self {
            WakeEvent::BluetoothConnected => "bluetooth-connected",
            WakeEvent::Boot => "boot",
        }
    }
}

/// A large file its manifest names.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetSpec {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// Bluetooth devices a plugin reaches: one matches when all that is given matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFilter {
    /// `*` for any run of characters, ignoring case.
    pub name: Option<String>,
    pub service: Option<String>,
    pub vendor: Option<u16>,
}

impl DeviceFilter {
    pub fn matches(&self, d: &crate::BtDevice) -> bool {
        self.name.as_deref().is_none_or(|p| glob(&p.to_lowercase(), &d.name.to_lowercase()))
            && self.service.as_deref().is_none_or(|u| d.services.iter().any(|s| s.eq_ignore_ascii_case(u)))
            && self.vendor.is_none_or(|v| d.vendor == Some(v))
    }
}

/// Whether `text` is `pattern`, where `*` stands for any run of characters.
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for p in middle {
        match rest.find(p) {
            Some(at) => rest = &rest[at + p.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// An action it adds to nori's menus of `kinds`; `id` is its label's key in its strings.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuSpec {
    pub id: String,
    pub glyph: Glyph,
    pub kinds: Vec<ItemKind>,
    /// 0 for a plain action button, or 1..=5 for an inline scale on the row.
    pub scale: u8,
}

/// A glyph of nori's own set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Glyph {
    Sparkle,
    Info,
    Share,
    Link,
    Search,
    Heart,
    Download,
    Add,
    Play,
    Tune,
    Headphones,
    Speaker,
    Battery,
    Touch,
    Timer,
    Gauge,
    Wave,
    Bluetooth,
    Gear,
    Globe,
    Key,
    Person,
}

/// The glyphs in the order of the SDK's (the WIT's `glyph`), as the manifest numbers them.
pub(crate) const GLYPHS: [Glyph; 22] = [
    Glyph::Sparkle, Glyph::Info, Glyph::Share, Glyph::Link, Glyph::Search, Glyph::Heart, Glyph::Download, Glyph::Add, Glyph::Play, Glyph::Tune, Glyph::Headphones, Glyph::Speaker,
    Glyph::Battery, Glyph::Touch, Glyph::Timer, Glyph::Gauge, Glyph::Wave, Glyph::Bluetooth, Glyph::Gear, Glyph::Globe, Glyph::Key, Glyph::Person,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ItemKind {
    Song,
    Album,
    Artist,
    Playlist,
}

/// A place in nori's screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Place {
    Artwork,
    SongInfo,
    PlayerStatus,
    /// Its rows, on the devices sheet ("Playing on") too.
    Devices,
    /// A group of results in Search.
    Search,
}

pub use nori_player::stage::Slot;

/// One row of its page, drawn by each client with its own components.
#[derive(Debug, Clone, PartialEq)]
pub struct RowSpec {
    /// Its key in the plugin's strings, and its value's in its store.
    pub id: String,
    pub kind: RowKind,
    /// A choice's options: keys in its strings.
    pub options: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// A switch's 0 or 1, a choice's index, a level's value.
    pub default: Option<f64>,
    /// A key in its strings: a quiet line under the label.
    pub hint: Option<String>,
    /// A key in its strings: a level's unit.
    pub unit: Option<String>,
    /// Digits a level's value is shown with.
    pub decimals: u8,
    /// A link row's address.
    pub url: Option<String>,
    /// The id of the page row it sits on; none for the plugin's own page.
    pub page: Option<String>,
    /// A glyph before its label.
    pub glyph: Option<Glyph>,
}

impl RowSpec {
    /// Its default as a value of its kind.
    pub(crate) fn initial(&self) -> Option<crate::Value> {
        let d = self.default?;
        Some(match self.kind {
            RowKind::Switch => crate::Value::Switch(d != 0.0),
            RowKind::Choice | RowKind::Segments => crate::Value::Choice(d as u32),
            RowKind::Flags => crate::Value::Flags(d as u64),
            _ => crate::Value::Level(d),
        })
    }
}

/// A level's or meter's ends as written, 0 and 1 where left out, in order: the clients' sliders hold a
/// value between them.
fn range(min: Option<f64>, max: Option<f64>) -> (Option<f64>, Option<f64>) {
    let (min, max) = (min.filter(|v| v.is_finite()), max.filter(|v| v.is_finite()));
    if min.unwrap_or(0.0) <= max.unwrap_or(1.0) { (min, max) } else { (Some(max.unwrap_or(1.0)), Some(min.unwrap_or(0.0))) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RowKind {
    Switch,
    Choice,
    Level,
    /// One line; masked and kept out of logs.
    Secret,
    Text,
    Action,
    Status,
    Section,
    Note,
    /// Opens its `url`.
    Link,
    /// Any number of its options on, as pills; its value's bits are their places.
    Flags,
    /// Opens a page of its own: the rows whose `page` is its id.
    Page,
    /// A choice of a few options drawn side by side.
    Segments,
    /// A bar between `min` and `max` for a value the plugin shows, with its unit.
    Meter,
}

impl RowKind {
    const ALL: [RowKind; 14] = [
        RowKind::Switch, RowKind::Choice, RowKind::Level, RowKind::Secret, RowKind::Text, RowKind::Action, RowKind::Status, RowKind::Section, RowKind::Note, RowKind::Link, RowKind::Flags, RowKind::Page,
        RowKind::Segments, RowKind::Meter,
    ];

    /// Whether its value is a number a sound stage reads.
    pub fn numeric(self) -> bool {
        matches!(self, RowKind::Switch | RowKind::Choice | RowKind::Level | RowKind::Segments)
    }
}

/// Why a plugin can't be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum Refusal {
    /// Its package, wasm or manifest can't be read.
    Unreadable(String),
    /// Built for another plugin API.
    Api(u32),
    /// It needs host interfaces this nori lacks (their WIT names).
    Needs(Vec<String>),
    /// Its id isn't lowercase reverse DNS.
    Id,
    /// It would override a value nori doesn't have.
    UnknownKey(String),
    /// Its repo lists a signature that isn't its author's key's over this package.
    Signature,
    /// It isn't signed by the key the installed plugin was first installed with: it installs only
    /// once the plugin is removed.
    OtherKey,
}

/// For logs (uniffi gives no message).
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(reason) => f.write_str(reason),
            Self::Api(version) => write!(f, "The plugin requires API version {version}"),
            Self::Needs(interfaces) => write!(f, "The plugin requires unavailable host interfaces ({})", interfaces.join(", ")),
            Self::Id => f.write_str("The plugin ID must be a lowercase reverse DNS name"),
            Self::UnknownKey(key) => write!(f, "The plugin overrides an unknown setting ({key})"),
            Self::Signature => f.write_str("The plugin package signature could not be verified"),
            Self::OtherKey => f.write_str("The plugin package does not match the installed plugin's signing key"),
        }
    }
}

impl std::error::Error for Refusal {}

impl Manifest {
    /// The manifest in `wasm`'s `nori:plugin` section.
    pub fn of_wasm(wasm: &[u8]) -> Result<Manifest, Refusal> {
        Manifest::of_section(&Manifest::section(wasm)?)
    }

    /// `wasm`'s `nori:plugin` section, as installing keeps it beside the plugin (`manifest.bin`).
    pub(crate) fn section(wasm: &[u8]) -> Result<Vec<u8>, Refusal> {
        custom_section(wasm, "nori:plugin").ok_or_else(|| Refusal::Unreadable("The WebAssembly component is missing the nori:plugin manifest section".into()))
    }

    /// The manifest kept beside an installed plugin, whatever API it was built for: one left behind by a
    /// new nori stays listed, with its store, until its update replaces it.
    pub(crate) fn of_installed(section: &[u8]) -> Option<Manifest> {
        Manifest::decode(section)
    }

    /// The manifest in a `nori:plugin` section's bytes.
    pub(crate) fn of_section(section: &[u8]) -> Result<Manifest, Refusal> {
        let m = Manifest::decode(section).ok_or_else(|| Refusal::Unreadable("The plugin manifest section is malformed".into()))?;
        if !nori_plugin_index::section::runs(m.api) {
            return Err(Refusal::Api(m.api));
        }
        if m.id == crate::RETIRED_DAC {
            return Err(Refusal::Needs(vec![crate::RETIRED_DAC.into()]));
        }
        // Lowercase: its folder's name, which a volume that ignores case would share with another id's.
        let parts: Vec<&str> = m.id.split('.').collect();
        let plain = |p: &&str| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if parts.len() < 2 || !parts.iter().all(plain) || !crate::package::portable(&m.id) {
            return Err(Refusal::Id);
        }
        if let Some(k) = m.overrides.iter().find(|k| !nori_settings::overrides::overridable(k)) {
            return Err(Refusal::UnknownKey(k.clone()));
        }
        if m.extends("receiver") && !m.receives() {
            return Err(Refusal::Unreadable("A receiver needs a provider, server access, PlaybackRead and PlaybackControl".into()));
        }
        let hex = |s: &str| s.len() == 64 && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
        if let Some(a) = m.assets.iter().find(|a| !hex(&a.sha256) || a.name.is_empty() || !a.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) || a.name.starts_with('.')) {
            return Err(Refusal::Unreadable(format!("asset {:?} needs a plain name and a sha256", a.name)));
        }
        if let Some(p) = m.pipes.iter().find(|p| !p.admitted()) {
            return Err(Refusal::Unreadable(format!("pipe {:?} is no app's that plugins may open", p.name)));
        }
        if let Some((_, s)) = m.shelves.iter().enumerate().find(|(k, s)| s.is_empty() || m.shelves[..*k].contains(s)) {
            return Err(Refusal::Unreadable(format!("shelf {s:?} needs an ID of its own")));
        }
        for (k, u) in m.usb.iter().enumerate() {
            if u.reads.is_empty() || m.usb[..k].iter().any(|o| (o.model.vendor, o.model.product) == (u.model.vendor, u.model.product)) {
                return Err(Refusal::Unreadable(format!("USB device {:04x}:{:04x} needs one filter, saying how its reports start", u.model.vendor, u.model.product)));
            }
            // A report is of one kind: one that stores could pass for a read otherwise, or go before the check.
            let apart = |a: &[ReportStart], b: &[ReportStart]| !a.iter().any(|a| b.iter().any(|b| a.overlaps(b)));
            if u.sequence && (!(2..=4).contains(&u.stores.len()) || u.stores.iter().enumerate().any(|(i, s)| u.stores[..i].iter().any(|p| p.overlaps(s)))) {
                return Err(Refusal::Unreadable("a USB store sequence needs two to four distinct commands".into()));
            }
            if (u.writes.is_empty() && !u.stores.is_empty()) || !apart(&u.reads, &u.controls) || !(apart(&u.reads, &u.writes) && apart(&u.reads, &u.stores) && apart(&u.writes, &u.stores)) {
                return Err(Refusal::Unreadable(format!("USB device {:04x}:{:04x} needs reads, writes and stores that no report starts as two of", u.model.vendor, u.model.product)));
            }
        }
        Ok(m)
    }

    fn decode(bytes: &[u8]) -> Option<Manifest> {
        let w = Section::read(bytes)?;
        let stage = match w.stage {
            1 => Some(Slot::Song),
            2 => Some(Slot::Master),
            _ => None,
        };
        let rows = w
            .rows
            .iter()
            .map(|r| {
                let kind = *RowKind::ALL.get(r.kind as usize)?;
                let (min, max) = if matches!(kind, RowKind::Level | RowKind::Meter) { range(r.min, r.max) } else { (r.min, r.max) };
                Some(RowSpec {
                    id: r.id.clone(),
                    kind,
                    options: r.options.clone(),
                    min,
                    max,
                    step: r.step.filter(|s| s.is_finite()),
                    default: r.default,
                    hint: r.hint.clone(),
                    unit: r.unit.clone(),
                    decimals: r.decimals,
                    url: r.url.clone(),
                    page: r.page.clone(),
                    // A glyph a newer SDK adds is left out.
                    glyph: r.glyph.and_then(|g| GLYPHS.get(g as usize).copied()),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        const KINDS: [ItemKind; 4] = [ItemKind::Song, ItemKind::Album, ItemKind::Artist, ItemKind::Playlist];
        // Search comes apart from them (`Section::search`).
        const PLACES: [Place; 4] = [Place::Artwork, Place::SongInfo, Place::PlayerStatus, Place::Devices];
        let menu = w
            .menu
            .iter()
            .map(|a| Some(MenuSpec { id: a.id.clone(), glyph: *GLYPHS.get(a.glyph as usize)?, kinds: a.kinds.iter().map(|k| KINDS.get(*k as usize).copied()).collect::<Option<_>>()?, scale: a.scale.min(5) }))
            .collect::<Option<Vec<_>>>()?;
        let mut places = w.places.iter().map(|p| PLACES.get(*p as usize).copied()).collect::<Option<Vec<_>>>()?;
        places.extend(w.search.then_some(Place::Search));
        let devices = w.devices.iter().map(|d| DeviceFilter { name: d.name.clone(), service: d.service.clone(), vendor: u16::try_from(d.vendor).ok() }).collect();
        let points = w.points();
        let starts = |all: &[String]| all.iter().map(|s| ReportStart::read(s)).collect::<Option<Vec<_>>>();
        // A kind a newer SDK adds reads as the default, as does a plugin built before them.
        const SIGN_IN_COPY: [SignInCopy; 2] = [SignInCopy::EachDevice, SignInCopy::Copied];
        const GUEST_STREAMS: [GuestStreams; 3] = [GuestStreams::SameNetwork, GuestStreams::HostAddress, GuestStreams::GuestLookup];
        let sign_in_copy = w.travel.and_then(|t| SIGN_IN_COPY.get(t.sign_in_copy as usize).copied()).unwrap_or(SignInCopy::EachDevice);
        let guest_streams = w.travel.and_then(|t| GUEST_STREAMS.get(t.guest_streams as usize).copied()).unwrap_or(GuestStreams::SameNetwork);
        let usb = w
            .usb
            .iter()
            .map(|u| {
                let mut reads = starts(&u.reads)?;
                reads.extend(starts(&u.queries)?);
                let model = crate::UsbModel { vendor: u.vendor, product: u.product, interface: u.interface };
                Some(UsbFilter { model, reads, writes: starts(&u.writes)?, stores: starts(&u.stores)?, controls: starts(&u.controls)?, sequence: u.sequence })
            })
            .collect::<Option<Vec<_>>>()?;
        const PORTS: [nori_player::outputs::OutputPort; 2] = [nori_player::outputs::OutputPort::Usb, nori_player::outputs::OutputPort::Bluetooth];
        let equalizers = w.equalizers.into_iter().map(|e| Some(Equalizer { id: e.id, name: e.name, port: *PORTS.get(e.port as usize)?, outputs: e.outputs })).collect::<Option<Vec<_>>>()?;
        let category = w.category.and_then(|c| Category::ALL.get(c as usize).copied()).unwrap_or(Category::Other);
        let mut m = Manifest { category, points, stage, rows, menu, places, shelves: w.shelves, devices, id: w.id, version: w.version, api: w.api, net: w.net, signin: w.signin, overrides: w.overrides, permissions: Vec::new(), hooks: Vec::new(), wake: Vec::new(), commands: Vec::new(), cache_bytes: 0, assets: Vec::new(), cover_sizes: w.cover_sizes, pipes: w.pipes.iter().map(|p| PipeGrant::read(p)).collect(), song_link: w.song_link.map(|(ids, url)| SongLink { ids, url }), sign_in_copy, guest_streams, usb, equalizers };
        let Some(later) = w.later else { return Some(m) };
        const PERMISSIONS: [Permission; 6] = [Permission::PlaybackRead, Permission::PlaybackControl, Permission::LibraryRead, Permission::LibraryWrite, Permission::Subsonic, Permission::Schedule];
        // Kinds a newer SDK adds are skipped.
        m.permissions = later.permissions.iter().filter_map(|b| PERMISSIONS.get(*b as usize).copied()).collect();
        m.hooks = later.hooks.iter().filter_map(|b| Hook::ALL.get(*b as usize).copied()).collect();
        m.wake = later.wake.iter().filter_map(|b| WakeEvent::ALL.get(*b as usize).copied()).collect();
        m.commands = later.commands;
        m.cache_bytes = later.cache_mb as u64 * 1024 * 1024;
        m.assets = later.assets.into_iter().map(|a| AssetSpec { name: a.name, url: a.url, size: a.size, sha256: a.sha256 }).collect();
        Some(m)
    }

    pub fn may(&self, p: Permission) -> bool {
        self.permissions.contains(&p)
    }

    /// Only a provider allowed to read and control playback may own its profile's queue.
    pub(crate) fn receives(&self) -> bool {
        self.extends("receiver") && self.extends("provider") && self.server() && self.may(Permission::PlaybackRead) && self.may(Permission::PlaybackControl)
    }

    /// Whether it puts shelves on Home.
    pub(crate) fn puts_shelves(&self) -> bool {
        self.extends("slots") && !self.shelves.is_empty()
    }

    pub fn hears(&self, h: Hook) -> bool {
        self.extends("hooks") && self.hooks.contains(&h)
    }

    /// Whether it reaches Bluetooth devices.
    pub fn reaches_devices(&self) -> bool {
        !self.devices.is_empty()
    }

    /// Whether Bluetooth device `d` is among those it reaches.
    pub fn reaches_device(&self, d: &crate::BtDevice) -> bool {
        self.devices.iter().any(|f| f.matches(d))
    }

    /// Its filter for USB devices of `model`, if it reaches them.
    pub(crate) fn usb_filter(&self, model: crate::UsbModel) -> Option<&UsbFilter> {
        self.usb.iter().find(|f| f.model == model)
    }

    /// The equalizer it speaks for on `output` (its key).
    pub(crate) fn equalizer(&self, output: &str) -> Option<&Equalizer> {
        self.equalizers.iter().filter(|_| self.extends("onboard-eq")).find(|e| e.plays_on(output))
    }

    /// Whether nori may save to one of its USB devices.
    pub(crate) fn saves_usb(&self) -> bool {
        self.usb.iter().any(|u| !u.writes.is_empty())
    }

    pub fn extends(&self, point: &str) -> bool {
        self.points.contains(&point)
    }

    /// Its numeric rows' values, in order, from what is stored (or their defaults).
    pub fn row_numbers(&self, stored: &BTreeMap<String, f64>) -> Vec<f64> {
        self.rows.iter().filter(|r| r.kind.numeric()).map(|r| stored.get(&r.id).copied().or(r.default).unwrap_or(0.0)).collect()
    }

    /// Whether it may reach private addresses: `lan` among its hosts.
    pub fn lan(&self) -> bool {
        self.net.iter().any(|d| d == crate::lan::LAN)
    }

    /// Whether it may reach the open profile's servers: `server` among its hosts.
    pub fn server(&self) -> bool {
        self.net.iter().any(|d| d == SERVER)
    }

    /// Whether it asks to reach any public host: `*` among its hosts. It may once the user allows it.
    pub fn any_host(&self) -> bool {
        self.net.iter().any(|d| d == ANY_HOST)
    }

    /// The hosts it names by name: neither `lan`, `server` nor `*`.
    pub fn named_hosts(&self) -> impl Iterator<Item = &String> {
        self.net.iter().filter(|d| ![crate::lan::LAN, SERVER, ANY_HOST].contains(&d.as_str()))
    }

    /// Whether HTTP to `host` is allowed by name.
    pub fn reaches(&self, host: &str) -> bool {
        among(self.named_hosts(), host)
    }

    /// Whether a sign-in page may start at `host`.
    pub fn signs_in(&self, host: &str) -> bool {
        among(&self.signin, host)
    }
}

/// What a manifest names among its hosts to reach the open profile's servers.
const SERVER: &str = "server";

/// What a manifest names among its hosts to reach any public host.
const ANY_HOST: &str = "*";

/// Whether `host` is one of `hosts`, where a leading `*.` takes in subdomains.
fn among<'a>(hosts: impl IntoIterator<Item = &'a String>, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    !host.is_empty()
        && hosts.into_iter().any(|d| match d.strip_prefix("*.") {
            Some(base) => host == base || host.ends_with(&format!(".{base}")),
            None => host == *d,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_plugin_sdk::manifest as sdk;

    /// A manifest as the SDK writes it, without a wasm around it.
    fn written(m: &sdk::Manifest, points: u32) -> Manifest {
        let bytes: [u8; 1024] = sdk::encode::<1024>(m, "1.2.3", points);
        Manifest::decode(&bytes[..sdk::encoded_len(m, "1.2.3")]).unwrap()
    }

    /// A slider whose ends are turned around, or whose one end passes the other's default, has them in
    /// order: Android and the terminal hold a value between them, and stop on ends that cross.
    #[test]
    fn a_levels_ends_are_in_order() {
        const ROWS: [sdk::Row; 2] = [sdk::Row::level("turned", 5.0, 1.0, 0.5, 2.0), sdk::Row::level("same", 0.0, 1.0, 0.1, 0.5)];
        let read = written(&sdk::Manifest { rows: &ROWS, ..sdk::Manifest::new("fm.nori.level") }, 1);
        assert_eq!(read.rows.iter().map(|r| (r.min, r.max)).collect::<Vec<_>>(), [(Some(1.0), Some(5.0)), (Some(0.0), Some(1.0))]);
        assert_eq!((range(Some(2.0), None), range(None, Some(-1.0))), ((Some(1.0), Some(2.0)), (Some(-1.0), Some(0.0))), "against the end left out");
        assert_eq!(range(Some(f64::NAN), Some(3.0)), (None, Some(3.0)));
    }

    #[test]
    fn what_the_sdk_writes_reads_back() {
        const ROWS: [sdk::Row; 6] = [
            sdk::Row::level("speed", 0.02, 1.0, 0.01, 0.12).hint("speed_hint").unit("turns"),
            sdk::Row::choice("mode", &["a", "b"], 1),
            sdk::Row::link("site", "https://nori.fm"),
            sdk::Row::page("touch").glyph(sdk::Glyph::Touch),
            sdk::Row::segments("hold", &["off", "on"], 1).on("touch"),
            sdk::Row::meter("charge", 0.0, 100.0).on("touch").unit("%"),
        ];
        const MENU: [sdk::MenuAction; 2] = [
            sdk::MenuAction::new("look_up", sdk::Glyph::Search, &[sdk::ItemKind::Song, sdk::ItemKind::Album]),
            sdk::MenuAction::scale("rate", sdk::Glyph::Sparkle, &[sdk::ItemKind::Song], 5),
        ];
        let m = sdk::Manifest { stage: Some(sdk::Slot::Master), net: &["music.youtube.com"], overrides: &["playback.speed"], rows: &ROWS, menu: &MENU, places: &[sdk::Place::Artwork, sdk::Place::Devices], ..sdk::Manifest::new("fm.nori.orbit") };
        let read = written(&m, 1 << 3);
        assert_eq!((read.id.as_str(), read.version.as_str(), read.api, read.stage), ("fm.nori.orbit", "1.2.3", nori_plugin_index::section::API, Some(Slot::Master)));
        assert_eq!(read.points, vec!["sound-stage"]);
        assert_eq!((&read.net, &read.overrides), (&vec!["music.youtube.com".to_string()], &vec!["playback.speed".to_string()]));
        assert_eq!(read.rows[0], RowSpec { id: "speed".into(), kind: RowKind::Level, options: Vec::new(), min: Some(0.02), max: Some(1.0), step: Some(0.01), default: Some(0.12), hint: Some("speed_hint".into()), unit: Some("turns".into()), decimals: 2, url: None, page: None, glyph: None });
        assert_eq!((read.rows[3].kind, read.rows[3].glyph, read.rows[3].page.as_deref()), (RowKind::Page, Some(Glyph::Touch), None));
        assert_eq!((read.rows[4].kind, read.rows[4].page.as_deref(), read.rows[4].glyph), (RowKind::Segments, Some("touch"), None));
        assert_eq!((read.rows[5].kind, read.rows[5].max, read.rows[5].unit.as_deref()), (RowKind::Meter, Some(100.0), Some("%")));
        assert_eq!((read.rows[1].kind, read.rows[1].options.len(), read.rows[1].default, read.rows[1].min), (RowKind::Choice, 2, Some(1.0), None));
        assert_eq!(read.row_numbers(&BTreeMap::from([("speed".to_string(), 0.5)])), vec![0.5, 1.0, 1.0]);
        assert_eq!((read.rows[2].kind, read.rows[2].url.as_deref()), (RowKind::Link, Some("https://nori.fm")));
        assert_eq!(read.menu, vec![
            MenuSpec { id: "look_up".into(), glyph: Glyph::Search, kinds: vec![ItemKind::Song, ItemKind::Album], scale: 0 },
            MenuSpec { id: "rate".into(), glyph: Glyph::Sparkle, kinds: vec![ItemKind::Song], scale: 5 },
        ]);
        assert_eq!(read.places, vec![Place::Artwork, Place::Devices]);
    }

    #[test]
    fn an_id_is_lowercase_reverse_dns_every_system_names_a_folder_by() {
        for (id, ok) in [("fm.nori.orbit", true), ("fm.nori.a_b-2", true), ("Fm.Nori.Orbit", false), ("fm.nori.Orbit", false), ("con.example", false), ("nul.x", false), ("lpt1.x", false), ("fm", false), ("fm..x", false)] {
            let m = sdk::Manifest::new(id);
            let bytes: [u8; 256] = sdk::encode::<256>(&m, "1.0.0", 0);
            let read = Manifest::of_section(&bytes[..sdk::encoded_len(&m, "1.0.0")]).map(|_| ());
            assert_eq!(read, if ok { Ok(()) } else { Err(Refusal::Id) }, "{id}");
        }
    }

    /// The SDK writes the category after the rows' pages, as its byte in `CATEGORIES`' order: what a repo's
    /// `pack.py` reads into its index. Only the cover sizes, the pipes, the song link, menu scales and the
    /// travel, USB filters, equalizers and shelves follow it.
    #[test]
    fn the_category_is_a_byte_in_the_indexs_order() {
        for (said, read) in [(sdk::Category::Service, Category::Service), (sdk::Category::Device, Category::Device), (sdk::Category::Playback, Category::Playback), (sdk::Category::Other, Category::Other)] {
            let m = sdk::Manifest { category: said, cover_sizes: &[226, 544], ..sdk::Manifest::new("fm.nori.c") };
            let bytes: [u8; 256] = sdk::encode::<256>(&m, "1.2.3", 0);
            let at = bytes[sdk::encoded_len(&m, "1.2.3") - 3 - 4 - 2 - 2 - 2 - (2 + 2) - 2 - 2 - 2 * 4 - 1] as usize;
            assert_eq!(Manifest::decode(&bytes[..sdk::encoded_len(&m, "1.2.3")]).unwrap().category, read);
            assert_eq!(Category::named(nori_plugin_index::section::CATEGORIES.get(at).copied()), read);
        }
        assert_eq!((Category::named(Some("lyrics")), Category::named(None)), (Category::Other, Category::Other), "one this nori doesn't know, or none");
    }

    #[test]
    fn session_hooks_wakes_and_storage_read_back() {
        const ASSETS: [sdk::Asset; 1] = [sdk::Asset { name: "model.bin", url: "https://x.example/m", size: 5 << 30, sha256: "ab" }];
        let m = sdk::Manifest {
            permissions: &[sdk::Permission::PlaybackControl, sdk::Permission::Schedule],
            hooks: &[sdk::Hook::SongChanged, sdk::Hook::LyricLine],
            wake: &[sdk::Wake::Boot],
            commands: &["toggle"],
            cache_mb: 3,
            assets: &ASSETS,
            ..sdk::Manifest::new("fm.nori.hooked")
        };
        let read = written(&m, 1 << 1);
        assert_eq!((read.permissions.clone(), read.hooks.clone(), read.wake.clone(), read.commands.clone(), read.cache_bytes), (vec![Permission::PlaybackControl, Permission::Schedule], vec![Hook::SongChanged, Hook::LyricLine], vec![WakeEvent::Boot], vec!["toggle".to_string()], 3 << 20));
        assert_eq!(read.assets.clone(), vec![AssetSpec { name: "model.bin".into(), url: "https://x.example/m".into(), size: 5 << 30, sha256: "ab".into() }]);
        assert!(read.hears(Hook::LyricLine) && !read.hears(Hook::QueueChanged));
    }

    #[test]
    fn a_receiver_needs_a_provider_with_specific_server_and_playback_grants() {
        let provider = nori_plugin_sdk::__point_bit!(provider);
        let receiver = nori_plugin_sdk::__point_bit!(receiver);
        let mut m = sdk::Manifest {
            permissions: &[sdk::Permission::PlaybackRead, sdk::Permission::PlaybackControl],
            net: &["server"],
            ..sdk::Manifest::new("fm.nori.receiver")
        };
        let accepts = |m: &sdk::Manifest, points| {
            let bytes = sdk::encode::<256>(m, "1", points);
            Manifest::of_section(&bytes[..sdk::encoded_len(m, "1")]).is_ok()
        };
        assert!(accepts(&m, provider | receiver));
        assert!(!accepts(&m, receiver));
        m.net = &["lan", "*"];
        assert!(!accepts(&m, provider | receiver));
        m.net = &["server"];
        m.permissions = &[sdk::Permission::PlaybackRead];
        assert!(!accepts(&m, provider | receiver));
        m.permissions = &[sdk::Permission::PlaybackControl];
        assert!(!accepts(&m, provider | receiver));
        assert!(accepts(&m, provider));
    }

    /// The bits follow the `current` world's exports, whose first are the `plugin` world's, which every
    /// plugin has; it imports what `plugin` does.
    #[test]
    fn the_points_are_wits_in_its_order() {
        let mut resolve = wit_parser::Resolve::default();
        let (pkg, _) = resolve.push_dir(std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../wit")).unwrap();
        let names = |world: &str, exported: bool| -> Vec<String> {
            let world = &resolve.worlds[resolve.select_world(&[pkg], Some(world)).unwrap()];
            let items = if exported { &world.exports } else { &world.imports };
            items
                .values()
                .filter_map(|i| match i {
                    wit_parser::WorldItem::Interface { id, .. } => resolve.interfaces[*id].name.clone(),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(POINTS[13], "onboard-eq");
        assert_eq!(nori_plugin_sdk::__point_bit!(listening), 1 << 14);
        assert_eq!(nori_plugin_sdk::__point_bit!(library_index), 1 << 15);
        assert_eq!(nori_plugin_sdk::__point_bit!(playlist_rows), 1 << 16);
        assert_eq!(nori_plugin_sdk::__point_bit!(receiver), 1 << 17);
        assert_eq!(names("current", true), POINTS.to_vec());
        assert!(POINTS.starts_with(&names("plugin", true).iter().map(String::as_str).collect::<Vec<_>>()));
        assert_eq!(names("current", false), names("plugin", false));
    }

    #[test]
    fn the_glyphs_are_wits_in_its_order() {
        let mut resolve = wit_parser::Resolve::default();
        let (pkg, _) = resolve.push_dir(std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../wit")).unwrap();
        let glyph = resolve.types.iter().find(|(_, t)| t.name.as_deref() == Some("glyph") && t.owner == wit_parser::TypeOwner::Interface(resolve.packages[pkg].interfaces["types"])).unwrap().1;
        let wit_parser::TypeDefKind::Enum(e) = &glyph.kind else { panic!("an enum") };
        let names: Vec<String> = e.cases.iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, GLYPHS.map(|g| format!("{g:?}").to_lowercase()));
    }

    #[test]
    fn devices_match_by_name_service_and_vendor() {
        const FILTERS: [sdk::DeviceFilter; 2] = [sdk::DeviceFilter::ANY.name("WH-1000XM*"), sdk::DeviceFilter::ANY.service("0000fe2c-0000-1000-8000-00805f9b34fb").vendor(0x054c)];
        let m = written(&sdk::Manifest { devices: &FILTERS, ..sdk::Manifest::new("fm.nori.sony") }, 0);
        assert_eq!(m.devices[1].vendor, Some(0x054c));
        let device = |name: &str, services: &[&str], vendor| crate::BtDevice { id: "a".into(), name: name.into(), services: services.iter().map(|s| s.to_string()).collect(), vendor, product: None };
        for (d, reached) in [
            (device("WH-1000XM5", &[], None), true),
            (device("wh-1000xm4 (living room)", &[], None), true),
            (device("WF-1000XM5", &[], None), false),
            (device("Headset", &["0000FE2C-0000-1000-8000-00805F9B34FB"], Some(0x054c)), true),
            (device("Headset", &["0000fe2c-0000-1000-8000-00805f9b34fb"], Some(0x004c)), false),
        ] {
            assert_eq!(m.reaches_device(&d), reached, "{}", d.name);
        }
        let none = written(&sdk::Manifest::new("fm.nori.none"), 0);
        assert!(!none.reaches_devices() && !none.reaches_device(&device("WH-1000XM5", &[], None)));
    }

    #[test]
    fn manifests_of_each_older_sdk_read_with_none_of_what_came_after() {
        const FILTERS: [sdk::DeviceFilter; 1] = [sdk::DeviceFilter::ANY.name("WH-*")];
        // The bytes an empty group takes: the devices' count, then the permissions', hooks' and wakes'
        // counts, the commands' count, the cache quota and the assets' count; the rows' pages' count; the
        // category; the cover sizes' count; the pipes' count; the song link's two empty strings; the menu scales count, travel and USB count;
        // the shelves' count and Search.
        let (devices, session, pages, category, covers, pipes, link, scales, travel, usb, shelves) = (2, 2 * 3 + 2 + 4 + 2, 2, 1, 2, 2, 2 + 2, 2, 2, 2 + 2 + 2, 2 + 1);
        let full = sdk::Manifest { places: &[sdk::Place::Devices], devices: &FILTERS, hooks: &[sdk::Hook::SongChanged], sign_in_copy: sdk::SignInCopy::Copied, guest_streams: sdk::GuestStreams::HostAddress, ..sdk::Manifest::new("fm.nori.new") };
        let said = (SignInCopy::Copied, GuestStreams::HostAddress);
        let unsaid = (SignInCopy::EachDevice, GuestStreams::SameNetwork);
        for (m, cut, has_devices, has_hooks, travels) in [
            // Released plugins: nothing after the places.
            (sdk::Manifest { places: &[sdk::Place::Devices], ..sdk::Manifest::new("fm.nori.old") }, devices + session + pages + category + covers + pipes + link + scales + travel + usb + shelves, false, false, unsaid),
            // Built with devices, before the session's fields.
            (sdk::Manifest { places: &[sdk::Place::Devices], devices: &FILTERS, ..sdk::Manifest::new("fm.nori.devices") }, session + pages + category + covers + pipes + link + scales + travel + usb + shelves, true, false, unsaid),
            // Built before the rows' pages.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, pages + category + covers + pipes + link + scales + travel + usb + shelves, true, true, unsaid),
            // Built before categories.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, category + covers + pipes + link + scales + travel + usb + shelves, true, true, unsaid),
            // Built before cover sizes.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, covers + pipes + link + scales + travel + usb + shelves, true, true, unsaid),
            // Built before pipes.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, pipes + link + scales + travel + usb + shelves, true, true, unsaid),
            // Built before song links.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, link + scales + travel + usb + shelves, true, true, unsaid),
            // Built before menu scales.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, scales + travel + usb + shelves, true, true, unsaid),
            // Built before the travel.
            (sdk::Manifest { hooks: &[sdk::Hook::SongChanged], ..full }, travel + usb + shelves, true, true, unsaid),
            (sdk::Manifest { ..full }, 0, true, true, said),
            // Built before USB filters, then before shelves.
            (sdk::Manifest { ..full }, usb + shelves, true, true, said),
            (full, shelves, true, true, said),
        ] {
            let bytes: [u8; 1024] = sdk::encode::<1024>(&m, "1.0.0", 1 << 1);
            let read = Manifest::decode(&bytes[..sdk::encoded_len(&m, "1.0.0") - cut]).unwrap();
            assert_eq!(read.places, vec![Place::Devices], "{}", m.id);
            assert_eq!(read.reaches_devices(), has_devices, "{}", m.id);
            assert_eq!(read.hears(Hook::SongChanged), has_hooks, "{}", m.id);
            assert!(read.usb.is_empty() && read.equalizers.is_empty() && read.permissions.is_empty() && read.assets.is_empty() && read.cache_bytes == 0 && read.cover_sizes.is_empty() && read.pipes.is_empty() && read.song_link.is_none(), "{}", m.id);
            assert_eq!((read.sign_in_copy, read.guest_streams), travels, "{} cut by {cut}", m.id);
        }
    }

    /// The cover sizes come after the category, and the pipes after them: a host that reads only up to the
    /// category (every nori before them, and a repo's `pack.py`) reads the rest of the manifest as before.
    #[test]
    fn cover_sizes_and_pipes_follow_the_category() {
        let m = sdk::Manifest { cover_sizes: &[226, 544, 1200], pipes: &["discord-ipc-*"], ..sdk::Manifest::new("fm.nori.covers") };
        let bytes: [u8; 1024] = sdk::encode::<1024>(&m, "1.0.0", 0);
        let len = sdk::encoded_len(&m, "1.0.0");
        let read = Manifest::decode(&bytes[..len]).unwrap();
        assert_eq!((read.cover_sizes, read.pipes), (vec![226, 544, 1200], vec![PipeGrant { name: "discord-ipc-".into(), prefix: true }]));
        // The empty song link, menu scales, travel, USB lists and shelves after the pipes.
        let (travel, scales, link, pipes) = (2, 2, 2 + 2, 2 + 2 + "discord-ipc-*".len());
        assert_eq!(nori_plugin_index::section::Section::read(&bytes[..len - 3 - 6 - travel - scales - link - pipes - 2 - 3 * 4]).map(|s| s.cover_sizes), Some(Vec::new()), "written before them: none");
    }

    /// A provider's song is shared at its link with the rest of its id; an id the link doesn't take has none.
    #[test]
    fn song_links_follow_the_pipes() {
        const LINK: sdk::SongLink = sdk::SongLink { ids: "yt-", url: "https://music.youtube.com/watch?v={id}" };
        let m = sdk::Manifest { pipes: &["discord-ipc-*"], song_link: Some(LINK), ..sdk::Manifest::new("fm.nori.links") };
        let bytes: [u8; 1024] = sdk::encode::<1024>(&m, "1.0.0", 0);
        let read = Manifest::decode(&bytes[..sdk::encoded_len(&m, "1.0.0")]).unwrap();
        assert_eq!(read.pipes.len(), 1);
        let link = read.song_link.unwrap();
        assert_eq!(link.of("yt-dQw4w9WgXcQ").as_deref(), Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert_eq!((link.of("sc-t1"), link.of("yt-")), (None, None));
    }

    #[test]
    fn usb_filters_follow_travel_and_say_how_reports_start() {
        const KEY: sdk::UsbFilter = sdk::UsbFilter::new(0x1209, 1, 3, &["07 bb 0b", "02 ?? 15"]);
        let read = |usb: &'static [sdk::UsbFilter]| {
            let m = sdk::Manifest { usb, ..sdk::Manifest::new("fm.nori.usb") };
            let bytes: [u8; 1024] = sdk::encode::<1024>(&m, "1.0.0", 0);
            Manifest::of_section(&bytes[..sdk::encoded_len(&m, "1.0.0")])
        };
        let m = read(&[KEY]).unwrap();
        let model = crate::UsbModel { vendor: 0x1209, product: 1, interface: 3 };
        let f = m.usb_filter(model).unwrap();
        assert_eq!(m.usb_filter(crate::UsbModel { product: 2, ..model }), None);
        for (report, starts) in [(&[7, 0xbb, 0x0b, 1][..], true), (&[7, 0xbb, 0x0b], true), (&[7, 0xbb], false), (&[7, 0xaa, 0x0b], false), (&[2, 0x99, 0x15], true), (&[2, 0x99, 0x16], false), (&[], false)] {
            assert_eq!(f.reads.iter().any(|p| p.starts(report)), starts, "{report:02x?}");
        }
        // One byte, or none named, lets nearly any report through; a device has one filter.
        for reads in [&[][..], &["07"], &["07 ??"], &["?? 07 01"], &["7 01"], &["07  01"], &["07 0g"], &[""]] {
            assert!(matches!(read(Box::leak(Box::new([sdk::UsbFilter { reads, ..KEY }]))), Err(Refusal::Unreadable(_))), "{reads:?}");
        }
        assert!(matches!(read(&[KEY, sdk::UsbFilter { interface: 0, ..KEY }]), Err(Refusal::Unreadable(_))));
        const SAVED: sdk::UsbFilter = KEY.saved(&["07 aa 0a 00 ?? 15"], &["07 aa 0a 00 ?? 19"]);
        assert!(read(&[SAVED]).unwrap().saves_usb() && !m.saves_usb());
        const MULTI: sdk::UsbFilter = sdk::UsbFilter { sequence: true, controls: &["07 08"], ..KEY.saved(&["07 01"], &["07 02", "07 03"]) };
        assert!(read(&[MULTI]).unwrap().usb[0].sequence);
        assert!(read(&[sdk::UsbFilter { controls: &["07 bb"], ..MULTI }]).is_err());
        assert!(read(&[sdk::UsbFilter { stores: &["07 02", "07 02 01"], ..MULTI }]).is_err());
        // Some devices persist writes immediately. A separate store still requires writes.
        const AUTO: sdk::UsbFilter = KEY.saved(&["07 aa"], &[]);
        assert!(read(&[AUTO]).unwrap().saves_usb());
        for (writes, stores) in [(&["07 aa"][..], &["07 aa 0a"][..]), (&["07 bb"], &["07 aa"]), (&["07 aa"], &["07 bb 0b 01"]), (&["07 ?? ?? 01"], &["07 aa"]), (&[], &["07 aa"])] {
            assert!(matches!(read(Box::leak(Box::new([KEY.saved(writes, stores)]))), Err(Refusal::Unreadable(_))), "{writes:?} {stores:?}");
        }
    }

    /// Hosts released on API 10 refuse a place they don't know, and read nothing past what they do know: a
    /// plugin that fills Search is written so they still run it.
    #[test]
    fn shelves_and_search_come_last_and_an_older_host_sees_only_its_places() {
        let m = sdk::Manifest { places: &[sdk::Place::Artwork, sdk::Place::Search, sdk::Place::Devices], shelves: &["fresh", "again"], ..sdk::Manifest::new("fm.nori.shelves") };
        let bytes: [u8; 1024] = sdk::encode::<1024>(&m, "1.0.0", 1 << 7);
        let bytes = &bytes[..sdk::encoded_len(&m, "1.0.0")];
        let read = Manifest::of_section(bytes).unwrap();
        assert_eq!((read.places, read.shelves), (vec![Place::Artwork, Place::Devices, Place::Search], vec!["fresh".to_string(), "again".into()]));
        let as_written = Section::read(bytes).unwrap();
        assert_eq!(as_written.places, [0, 3], "what an older host reads of the places");

        // As written before shelves.
        let group = 2 + (2 + "fresh".len()) + (2 + "again".len()) + 1;
        let older = Manifest::of_section(&bytes[..bytes.len() - group]).unwrap();
        assert_eq!((older.places, older.shelves), (vec![Place::Artwork, Place::Devices], Vec::new()));
        // The group cut within is no manifest.
        assert!((1..group).all(|cut| Manifest::of_section(&bytes[..bytes.len() - cut]).is_err()));
        // One alone comes without the other.
        let (search, shelves) = (written(&sdk::Manifest { places: &[sdk::Place::Search], ..sdk::Manifest::new("fm.nori.s") }, 0), written(&sdk::Manifest { shelves: &["a"], ..sdk::Manifest::new("fm.nori.h") }, 0));
        assert_eq!((search.places, search.shelves.len(), shelves.places.len(), shelves.shelves.len()), (vec![Place::Search], 0, 0, 1));
    }

    #[test]
    fn a_shelf_without_an_id_of_its_own_keeps_the_plugin_from_installing() {
        for (shelves, ok) in [(&["a", "b"][..], true), (&[], true), (&[""], false), (&["a", ""], false), (&["a", "b", "a"], false)] {
            let m = sdk::Manifest { shelves, ..sdk::Manifest::new("fm.nori.shelves") };
            let bytes: [u8; 256] = sdk::encode::<256>(&m, "1.0.0", 0);
            let read = Manifest::of_section(&bytes[..sdk::encoded_len(&m, "1.0.0")]);
            assert_eq!(read.is_ok(), ok, "{shelves:?}");
            assert!(ok || matches!(read, Err(Refusal::Unreadable(_))), "{shelves:?}");
        }
    }

    #[test]
    fn an_equalizer_is_known_by_its_outputs_port_and_name() {
        const EQ: sdk::Equalizer = sdk::Equalizer { id: "a", name: "Test DAC", port: sdk::EqualizerPort::Usb, outputs: &["Test DAC", "TEST-*"] };
        let m = |points| written(&sdk::Manifest { equalizers: &[EQ], ..sdk::Manifest::new("fm.nori.eq") }, points);
        let m1 = m(1 << 13);
        for (output, known) in [("USB: test dac", true), ("USB: Test-2 Audio", true), ("USB: Test DAC 2", false), ("Bluetooth: Test DAC", false), ("Test DAC", false), ("USB: DAC", false), ("Phone speaker", false)] {
            assert_eq!(m1.equalizer(output).map(|e| e.id.as_str()), known.then_some("a"), "{output}");
        }
        assert_eq!(m(0).equalizer("USB: Test DAC"), None, "not without the extension point");
    }

    #[test]
    fn globs_take_any_run_for_a_star() {
        for (p, t, ok) in [("a*c", "abbc", true), ("a*c", "ab", false), ("*", "", true), ("ab", "abc", false), ("*b*", "abc", true), ("a*a", "a", false)] {
            assert_eq!(glob(p, t), ok, "{p} {t}");
        }
    }

    #[test]
    fn pipes_open_only_the_apps_names_they_list() {
        let m = written(&sdk::Manifest { pipes: &["discord-ipc-*"], ..sdk::Manifest::new("fm.nori.rpc") }, 0);
        for (name, ok) in [
            ("discord-ipc-0", true),
            ("discord-ipc-12", true),
            ("discord-ipc-", false),
            ("discord-ipc-0x", false),
            ("mpvsocket", false),
            ("other-ipc-0", false),
            ("discord-ipc-0/../../bus", false),
            ("discord-ipc-0\\x", false),
            ("discord-ipc-*", false),
            ("", false),
        ] {
            assert_eq!(opens(&m.pipes, name), ok, "{name}");
        }
        let one = written(&sdk::Manifest { pipes: &["discord-ipc-1"], ..sdk::Manifest::new("fm.nori.one") }, 0);
        assert_eq!((opens(&one.pipes, "discord-ipc-1"), opens(&one.pipes, "discord-ipc-10")), (true, false), "a name without a * is that name alone");
        assert!(!opens(&written(&sdk::Manifest::new("fm.nori.none"), 0).pipes, "discord-ipc-0"), "none listed");
    }

    /// A pipe of the system's (the session bus, Docker's daemon), one of a program that runs what it is
    /// told (mpv's), or no name at all keeps a plugin from installing.
    #[test]
    fn a_pipe_no_app_of_nori_s_list_keeps_the_plugin_from_installing() {
        let install = |pipes: &'static [&'static str]| {
            let m = sdk::Manifest { pipes, ..sdk::Manifest::new("fm.nori.rpc") };
            let bytes: [u8; 256] = sdk::encode::<256>(&m, "1.0.0", 0);
            Manifest::of_section(&bytes[..sdk::encoded_len(&m, "1.0.0")]).map(|m| m.pipes)
        };
        let grant = |name: &str, prefix| PipeGrant { name: name.into(), prefix };
        assert_eq!(install(&["discord-ipc-*", "discord-ipc-0"]), Ok(vec![grant("discord-ipc-", true), grant("discord-ipc-0", false)]));
        for pipes in [&["bus"][..], &["mpvsocket"], &["docker.sock"], &["docker_engine"], &["wayland-0"], &["pipewire-0"], &["discord-*"], &["discord-ipc-1*"], &["mpv*"], &["*"], &["disc*rd-ipc-0"], &["../bus"], &["app/discord-ipc-0"], &[r"\\.\pipe\discord-ipc-0"], &[""]] {
            assert!(matches!(install(pipes), Err(Refusal::Unreadable(_))), "{pipes:?}");
        }
    }

    /// Every plugin is written for the one API this host runs, whatever it imports.
    #[test]
    fn a_plugin_is_written_for_this_api() {
        for pipes in [&[][..], &["discord-ipc-*"]] {
            let api = written(&sdk::Manifest { pipes, ..sdk::Manifest::new("fm.nori.a") }, 0).api;
            assert_eq!(api, API);
            assert!(nori_plugin_index::section::runs(api));
        }
        assert!(!nori_plugin_index::section::runs(API - 1), "a type changed since: older plugins can't start");
    }

    #[test]
    fn http_reaches_only_its_hosts() {
        let m = written(&sdk::Manifest { net: &["music.youtube.com", "*.googlevideo.com"], ..sdk::Manifest::new("fm.nori.yt") }, 0);
        for (host, ok) in [("music.youtube.com", true), ("MUSIC.youtube.com", true), ("youtube.com", false), ("r3.googlevideo.com", true), ("googlevideo.com", true), ("evilgooglevideo.com", false)] {
            assert_eq!(m.reaches(host), ok, "{host}");
        }
    }

    /// `lan`, `server` and `*` name no host: each is what it stands for, and none is reached by its name.
    #[test]
    fn lan_server_and_any_host_are_no_host_s_name() {
        let m = written(&sdk::Manifest { net: &["lan", "server", "*", "a.example"], ..sdk::Manifest::new("fm.nori.all") }, 0);
        assert_eq!((m.lan(), m.server(), m.any_host()), (true, true, true));
        assert_eq!(m.named_hosts().collect::<Vec<_>>(), ["a.example"]);
        for host in ["lan", "server", "*"] {
            assert!(!m.reaches(host), "{host}");
        }
        let plain = written(&sdk::Manifest { net: &["a.example"], ..sdk::Manifest::new("fm.nori.one") }, 0);
        assert_eq!((plain.lan(), plain.server(), plain.any_host()), (false, false, false));
    }
}
