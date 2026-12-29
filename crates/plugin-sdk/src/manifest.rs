//! What a plugin is, may reach and shows, written in Rust and kept in its wasm: `plugin!` encodes it
//! at compile time into the `nori:plugin` custom section, which nori reads before running any of it.
//! What it calls (HTTP, settings) nori reads from the wasm's imports; this says only what code can't:
//! which hosts, which keys, which rows, which places in nori's screens it fills.

/// A glyph of nori's own set, as the WIT has it.
pub use crate::types::Glyph;

/// The page of Settings › Plugins a plugin is listed on.
#[derive(Clone, Copy)]
pub enum Category {
    /// A music service to play from.
    Service,
    /// Headphones, speakers and other devices.
    Device,
    /// How music plays and sounds. A provider in this category supplies
    /// playback for a group and has no browsable library of its own.
    Playback,
    Other,
}

/// Where a sound stage sits in nori's chain.
#[derive(Clone, Copy)]
pub enum Slot {
    /// Before transitions: one song at a time.
    Song,
    /// After the equalizer and effects.
    Master,
}

#[derive(Clone, Copy)]
pub enum RowKind {
    Switch,
    Choice,
    Level,
    /// One line, masked and kept out of logs.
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
    /// Opens a page of its own: the rows placed `on` its id.
    Page,
    /// A choice of two to four options drawn side by side.
    Segments,
    /// A bar between `min` and `max` for a value the plugin shows (`rows::show`), with its unit: a battery.
    Meter,
}

/// One row of its page; `id` is its key in the plugin's strings.
#[derive(Clone, Copy)]
pub struct Row {
    pub id: &'static str,
    pub kind: RowKind,
    /// A choice's options, keys in its strings.
    pub options: &'static [&'static str],
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// A switch's 0 or 1, a choice's index, a level's value.
    pub default: Option<f64>,
    /// A key in its strings: a quiet line under the label.
    pub hint: Option<&'static str>,
    /// A key in its strings: a level's unit ("turns/s"), after its value.
    pub unit: Option<&'static str>,
    /// Digits a level's value is shown with.
    pub decimals: u8,
    /// A link row's address.
    pub url: Option<&'static str>,
    /// The id of the page row it sits on; none for the plugin's own page.
    pub page: Option<&'static str>,
    /// A glyph before its label.
    pub glyph: Option<Glyph>,
}

impl Row {
    pub const fn new(id: &'static str, kind: RowKind) -> Row {
        Row { id, kind, options: &[], min: None, max: None, step: None, default: None, hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None }
    }

    /// A row opening a page of its own, for the rows placed [`Row::on`] it.
    pub const fn page(id: &'static str) -> Row {
        Row::new(id, RowKind::Page)
    }

    pub const fn segments(id: &'static str, options: &'static [&'static str], default: u32) -> Row {
        Row { options, default: Some(default as f64), ..Row::new(id, RowKind::Segments) }
    }

    pub const fn meter(id: &'static str, min: f64, max: f64) -> Row {
        Row { min: Some(min), max: Some(max), ..Row::new(id, RowKind::Meter) }
    }

    /// On the page that page row `page` opens.
    pub const fn on(self, page: &'static str) -> Row {
        Row { page: Some(page), ..self }
    }

    /// With `glyph` before its label.
    pub const fn glyph(self, glyph: Glyph) -> Row {
        Row { glyph: Some(glyph), ..self }
    }

    pub const fn level(id: &'static str, min: f64, max: f64, step: f64, default: f64) -> Row {
        Row { min: Some(min), max: Some(max), step: Some(step), default: Some(default), decimals: decimals(step), ..Row::new(id, RowKind::Level) }
    }

    pub const fn switch(id: &'static str, default: bool) -> Row {
        Row { default: Some(default as u8 as f64), ..Row::new(id, RowKind::Switch) }
    }

    pub const fn choice(id: &'static str, options: &'static [&'static str], default: u32) -> Row {
        Row { options, default: Some(default as f64), ..Row::new(id, RowKind::Choice) }
    }

    pub const fn flags(id: &'static str, options: &'static [&'static str], default: u64) -> Row {
        Row { options, default: Some(default as f64), ..Row::new(id, RowKind::Flags) }
    }

    pub const fn link(id: &'static str, url: &'static str) -> Row {
        Row { url: Some(url), ..Row::new(id, RowKind::Link) }
    }

    /// With a quiet line under its label, `key` in its strings.
    pub const fn hint(self, key: &'static str) -> Row {
        Row { hint: Some(key), ..self }
    }

    /// A level's unit, `key` in its strings.
    pub const fn unit(self, key: &'static str) -> Row {
        Row { unit: Some(key), ..self }
    }
}

/// The digits a step shows: 0.01 → 2.
const fn decimals(step: f64) -> u8 {
    let mut d = 0;
    let mut s = step;
    while d < 6 && s - (s as i64) as f64 > 1e-9 {
        s *= 10.0;
        d += 1;
    }
    d
}

/// The kinds of items a menu action is offered for.
#[derive(Clone, Copy)]
pub enum ItemKind {
    Song,
    Album,
    Artist,
    Playlist,
}

/// An action in nori's menus of `kinds`; `id` is its label's key in the plugin's strings.
/// `scale`: 0 for a plain action button, or 1..=5 for an inline scale on the row (picking step `n`
/// calls `slots.menu("<id>:<n>", items)`; picking the active step again calls `slots.menu("<id>:0", items)`).
#[derive(Clone, Copy)]
pub struct MenuAction {
    pub id: &'static str,
    pub glyph: Glyph,
    pub kinds: &'static [ItemKind],
    pub scale: u8,
}

impl MenuAction {
    pub const fn new(id: &'static str, glyph: Glyph, kinds: &'static [ItemKind]) -> MenuAction {
        MenuAction { id, glyph, kinds, scale: 0 }
    }

    pub const fn scale(id: &'static str, glyph: Glyph, kinds: &'static [ItemKind], steps: u8) -> MenuAction {
        MenuAction { id, glyph, kinds, scale: steps }
    }
}

/// A place in nori's screens the plugin fills.
#[derive(Clone, Copy)]
pub enum Place {
    /// The player's sleeve: a still or a muted loop (`slots.artwork`).
    Artwork,
    /// Lines in a song's info (`slots.song-info`).
    SongInfo,
    /// One line under the player's output row (`slots.player-status`).
    PlayerStatus,
    /// Its rows, on the devices sheet ("Playing on") too.
    Devices,
    /// A group of results in Search (`slots.search`), under the plugin's name.
    Search,
}

/// Bluetooth devices it reaches and may control: one matches when all that is given matches.
#[derive(Clone, Copy)]
pub struct DeviceFilter {
    /// Its name, `*` for any run of characters, ignoring case ("WH-1000XM*").
    pub name: Option<&'static str>,
    /// A service UUID it offers.
    pub service: Option<&'static str>,
    /// Its vendor id (Bluetooth SIG or USB).
    pub vendor: Option<u16>,
}

impl DeviceFilter {
    /// Any device.
    pub const ANY: DeviceFilter = DeviceFilter { name: None, service: None, vendor: None };

    pub const fn name(self, pattern: &'static str) -> DeviceFilter {
        DeviceFilter { name: Some(pattern), ..self }
    }

    pub const fn service(self, uuid: &'static str) -> DeviceFilter {
        DeviceFilter { service: Some(uuid), ..self }
    }

    pub const fn vendor(self, id: u16) -> DeviceFilter {
        DeviceFilter { vendor: Some(id), ..self }
    }
}

/// A USB device whose HID interface it speaks to (`usb-hid`). nori opens only a device matching one, and
/// sends it only reports that start as its `reads` do.
#[derive(Clone, Copy)]
pub struct UsbFilter {
    pub vendor: u16,
    pub product: u16,
    /// The number of the HID interface its reports go to.
    pub interface: u8,
    /// How each report that only asks starts, from its report ID on, in hex: `"07 bb 0b"`. `??` stands for
    /// any byte. Each names two bytes or more.
    pub reads: &'static [&'static str],
    /// How each report that changes what the device plays starts. nori sends one only within
    /// `onboard-eq.write`, in a save the user confirmed. Empty: the plugin only reads.
    pub writes: &'static [&'static str],
    /// Alternative storage commands. With `sequence`, nori allows up to four ordered starts,
    /// each at most once in `onboard-eq.store`. Empty for hardware that commits writes immediately.
    pub stores: &'static [&'static str],
    /// Extra queries for the device's settings.
    pub queries: &'static [&'static str],
    /// Commands allowed only on a tap of the plugin's `usb_apply` action row.
    pub controls: &'static [&'static str],
    /// The listed stores form an ordered sequence instead of alternative ways to store.
    pub sequence: bool,
}

impl UsbFilter {
    /// A device to read alone.
    pub const fn new(vendor: u16, product: u16, interface: u8, reads: &'static [&'static str]) -> UsbFilter {
        UsbFilter { vendor, product, interface, reads, writes: &[], stores: &[], queries: &[], controls: &[], sequence: false }
    }

    /// One nori may also save to.
    pub const fn saved(self, writes: &'static [&'static str], stores: &'static [&'static str]) -> UsbFilter {
        UsbFilter { writes, stores, ..self }
    }
}

/// How an output with an equalizer of its own is connected.
#[derive(Clone, Copy)]
pub enum EqualizerPort {
    Usb,
    Bluetooth,
}

/// A device whose own equalizer the plugin speaks for (`onboard-eq`). nori knows it by its output's name,
/// before anything of the plugin runs.
#[derive(Clone, Copy)]
pub struct Equalizer {
    /// The plugin's own key for it, handed to each `onboard-eq` call.
    pub id: &'static str,
    /// As nori shows it.
    pub name: &'static str,
    pub port: EqualizerPort,
    /// The names its output may have in the system, `*` for any run of characters, ignoring case.
    pub outputs: &'static [&'static str],
}

/// A song's public address: one whose id starts with `ids` is shared as `url`, its `{id}` the rest of the
/// song's id.
#[derive(Clone, Copy)]
pub struct SongLink {
    pub ids: &'static str,
    pub url: &'static str,
}

/// Whether a provider's sign-in may go to the person's other devices, which sync its profiles.
#[derive(Clone, Copy)]
pub enum SignInCopy {
    /// Each device signs in itself, to the same account: the service replaces the session, or ends
    /// one that two devices use.
    EachDevice,
    /// The profile's password and API key work on every device, and go to them. What the plugin
    /// keeps in its store stays on its device.
    Copied,
}

/// How a jam's guest gets a provider's songs.
#[derive(Clone, Copy)]
pub enum GuestStreams {
    /// Only on the host's network: the host's device answers the guest's reads and streams.
    SameNetwork,
    /// The address `provider.source` gives works on any device for hours: the host sends it, and a
    /// guest who has the plugin looks the song up itself when the address fails.
    HostAddress,
    /// The address works only for the device that asked, or only for minutes: a guest who has the
    /// plugin looks the song up by its id, signed out.
    GuestLookup,
}

pub struct Manifest {
    /// Reverse DNS ("fm.nori.orbit").
    pub id: &'static str,
    /// A sound stage's slot, when it has one.
    pub stage: Option<Slot>,
    /// Hosts it may send HTTP to; a leading `*.` takes in their subdomains. `lan`: devices on the local
    /// network; `server`: the open profile's servers; `*`: any public host, once the user allows it.
    pub net: &'static [&'static str],
    /// Hosts whose cookies the sign-in page hands back.
    pub signin: &'static [&'static str],
    /// nori's values it overrides ("playback.speed").
    pub overrides: &'static [&'static str],
    pub rows: &'static [Row],
    pub menu: &'static [MenuAction],
    pub places: &'static [Place],
    /// Its shelves on Home, in order: each an id `slots.shelf` answers for, and its title's key in the
    /// plugin's strings.
    pub shelves: &'static [&'static str],
    /// The Bluetooth devices it reaches (`bluetooth`) and is offered to control (`device-control`).
    pub devices: &'static [DeviceFilter],
    pub permissions: &'static [Permission],
    pub hooks: &'static [Hook],
    pub wake: &'static [Wake],
    /// Commands other apps may run (an Android intent, D-Bus on Linux); each reaches `lifecycle.action`.
    pub commands: &'static [&'static str],
    /// Its `cache`'s quota, MB; 0 for none.
    pub cache_mb: u32,
    pub assets: &'static [Asset],
    pub category: Category,
    /// The sizes, px square, at which the image server of its cover addresses (`{size}` in them) keeps
    /// pictures ready; nori fills each address with the smallest at least the size it wants (the largest past
    /// them all). Empty: any size.
    pub cover_sizes: &'static [u32],
    /// The pipes of apps on this computer it may open (`pipes`), by name: Discord's (`"discord-ipc-*"`,
    /// any of them, or one, `"discord-ipc-0"`). nori installs no plugin naming another.
    pub pipes: &'static [&'static str],
    /// A provider's songs' public addresses, which Share gives.
    pub song_link: Option<SongLink>,
    /// A provider's sign-in on the person's other devices.
    pub sign_in_copy: SignInCopy,
    /// How a jam's guest gets a provider's songs.
    pub guest_streams: GuestStreams,
    /// The USB devices it speaks HID to (`usb-hid`).
    pub usb: &'static [UsbFilter],
    /// The devices whose own equalizer it speaks for (`onboard-eq`).
    pub equalizers: &'static [Equalizer],
}

impl Manifest {
    pub const fn new(id: &'static str) -> Manifest {
        Manifest { id, stage: None, net: &[], signin: &[], overrides: &[], rows: &[], menu: &[], places: &[], shelves: &[], devices: &[], permissions: &[], hooks: &[], wake: &[], commands: &[], cache_mb: 0, assets: &[], category: Category::Other, cover_sizes: &[], pipes: &[], song_link: None, usb: &[], equalizers: &[], sign_in_copy: SignInCopy::EachDevice, guest_streams: GuestStreams::SameNetwork }
    }
}

/// What a plugin may do beyond its own data and rows, each shown on its install sheet.
#[derive(Clone, Copy)]
pub enum Permission {
    /// `session`'s now playing, queue and profile.
    PlaybackRead,
    /// `session`'s playback controls and queue edits.
    PlaybackControl,
    /// `session`'s search and lookups.
    LibraryRead,
    /// `session`'s favorites and playlists.
    LibraryWrite,
    /// `subsonic`: the open profile's Subsonic API.
    Subsonic,
    /// `timers` without an active session: at most one wake per period, never during screen-off playback.
    Schedule,
}

/// One of nori's events a plugin hears through its `hooks` export; only those some plugin names are built.
#[derive(Clone, Copy)]
pub enum Hook {
    PlaybackStarted,
    PlaybackPaused,
    SongChanged,
    QueueChanged,
    FavoriteChanged,
    ProfileOpened,
    RouteChanged,
    /// Connected and disconnected.
    DeviceConnected,
    SettingChanged,
    MediaButton,
    /// Brings a wake per line while music plays, the screen off too; the install sheet says so.
    LyricLine,
    /// A client's output picker opened or closed: when to browse for devices.
    OutputPicker,
}

/// What starts nori while it is closed, for the plugin's `woke` hook, once `wake.want` asks for it.
#[derive(Clone, Copy)]
pub enum Wake {
    /// A Bluetooth audio device connected: "bluetooth-connected".
    BluetoothConnected,
    /// The device started: "boot".
    Boot,
}

/// A large file nori fetches for the plugin (`assets`).
#[derive(Clone, Copy)]
pub struct Asset {
    pub name: &'static str,
    pub url: &'static str,
    /// Bytes.
    pub size: u64,
    /// Lowercase hex.
    pub sha256: &'static str,
}

/// The plugin API this SDK speaks.
pub const API: u32 = 10;
/// The section's own format.
const FORMAT: u8 = 2;

/// Writes bytes at `at`, or only counts them when there is no room (the first pass).
struct Out<const N: usize> {
    bytes: [u8; N],
    at: usize,
}

impl<const N: usize> Out<N> {
    const fn byte(mut self, b: u8) -> Self {
        if self.at < N {
            self.bytes[self.at] = b;
        }
        self.at += 1;
        self
    }

    const fn all(mut self, b: &[u8]) -> Self {
        let mut k = 0;
        while k < b.len() {
            self = self.byte(b[k]);
            k += 1;
        }
        self
    }

    const fn u16(self, v: usize) -> Self {
        assert!(v <= u16::MAX as usize, "too long for the manifest");
        self.all(&(v as u16).to_le_bytes())
    }

    const fn u32(self, v: u32) -> Self {
        self.all(&v.to_le_bytes())
    }

    const fn str(self, s: &str) -> Self {
        self.u16(s.len()).all(s.as_bytes())
    }

    /// An empty string for none.
    const fn opt_str(self, s: Option<&str>) -> Self {
        match s {
            Some(s) => self.str(s),
            None => self.str(""),
        }
    }

    const fn strs(mut self, list: &[&str]) -> Self {
        self = self.u16(list.len());
        let mut k = 0;
        while k < list.len() {
            self = self.str(list[k]);
            k += 1;
        }
        self
    }

    /// NaN for none.
    const fn number(self, v: Option<f64>) -> Self {
        self.all(&match v {
            Some(v) => v,
            None => f64::NAN,
        }
        .to_bits()
        .to_le_bytes())
    }
}

/// Writes `m` with its version and extension points, or with `N` = 0 only counts the bytes.
const fn write<const N: usize>(m: &Manifest, version: &str, points: u32) -> Out<N> {
    let mut o = Out { bytes: [0; N], at: 0 };
    o = o.byte(FORMAT).str(m.id).str(version).u32(API).u32(points);
    o = o.byte(match m.stage {
        None => 0,
        Some(Slot::Song) => 1,
        Some(Slot::Master) => 2,
    });
    o = o.strs(m.net).strs(m.signin).strs(m.overrides).u16(m.rows.len());
    let mut k = 0;
    while k < m.rows.len() {
        let r = &m.rows[k];
        o = o.str(r.id).byte(r.kind as u8).strs(r.options).number(r.min).number(r.max).number(r.step).number(r.default);
        o = o.opt_str(r.hint).opt_str(r.unit).byte(r.decimals).opt_str(r.url);
        k += 1;
    }
    o = o.u16(m.menu.len());
    k = 0;
    while k < m.menu.len() {
        let a = &m.menu[k];
        o = o.str(a.id).byte(a.glyph as u8).u16(a.kinds.len());
        let mut j = 0;
        while j < a.kinds.len() {
            o = o.byte(a.kinds[j] as u8);
            j += 1;
        }
        k += 1;
    }
    // Search is said at the end instead: a host from before it refuses a place it doesn't know.
    let mut searches = 0;
    k = 0;
    while k < m.places.len() {
        searches += matches!(m.places[k], Place::Search) as usize;
        k += 1;
    }
    o = o.u16(m.places.len() - searches);
    k = 0;
    while k < m.places.len() {
        if !matches!(m.places[k], Place::Search) {
            o = o.byte(m.places[k] as u8);
        }
        k += 1;
    }
    // After the places, each group after the last: a host reads what it knows and stops, and finds none
    // of what a manifest written before a group lacks.
    o = o.u16(m.devices.len());
    k = 0;
    while k < m.devices.len() {
        let d = &m.devices[k];
        o = o.opt_str(d.name).opt_str(d.service).u32(match d.vendor {
            Some(v) => v as u32,
            None => u32::MAX,
        });
        k += 1;
    }
    o = o.u16(m.permissions.len());
    k = 0;
    while k < m.permissions.len() {
        o = o.byte(m.permissions[k] as u8);
        k += 1;
    }
    o = o.u16(m.hooks.len());
    k = 0;
    while k < m.hooks.len() {
        o = o.byte(m.hooks[k] as u8);
        k += 1;
    }
    o = o.u16(m.wake.len());
    k = 0;
    while k < m.wake.len() {
        o = o.byte(m.wake[k] as u8);
        k += 1;
    }
    o = o.strs(m.commands).u32(m.cache_mb).u16(m.assets.len());
    k = 0;
    while k < m.assets.len() {
        let a = &m.assets[k];
        o = o.str(a.name).str(a.url).all(&a.size.to_le_bytes()).str(a.sha256);
        k += 1;
    }
    // Each row's page and glyph (255 for none), in its order.
    o = o.u16(m.rows.len());
    k = 0;
    while k < m.rows.len() {
        let r = &m.rows[k];
        o = o.opt_str(r.page).byte(match r.glyph {
            Some(g) => g as u8,
            None => u8::MAX,
        });
        k += 1;
    }
    o = o.byte(m.category as u8).u16(m.cover_sizes.len());
    k = 0;
    while k < m.cover_sizes.len() {
        o = o.u32(m.cover_sizes[k]);
        k += 1;
    }
    o = o.strs(m.pipes);
    // An empty address for none.
    o = match m.song_link {
        Some(l) => o.str(l.ids).str(l.url),
        None => o.str("").str(""),
    };
    // Each menu action's scale (0 for a plain action), in its order.
    o = o.u16(m.menu.len());
    k = 0;
    while k < m.menu.len() {
        o = o.byte(m.menu[k].scale);
        k += 1;
    }
    // How it travels: its sign-in to the person's other devices, its songs to a jam's guests.
    o = o.byte(m.sign_in_copy as u8).byte(m.guest_streams as u8);
    o = o.u16(m.usb.len());
    k = 0;
    while k < m.usb.len() {
        let u = &m.usb[k];
        o = o.u16(u.vendor as usize).u16(u.product as usize).byte(u.interface).strs(u.reads);
        k += 1;
    }
    // Each USB filter's writes and stores, in its order.
    o = o.u16(m.usb.len());
    k = 0;
    while k < m.usb.len() {
        o = o.strs(m.usb[k].writes).strs(m.usb[k].stores);
        k += 1;
    }
    o = o.u16(m.equalizers.len());
    k = 0;
    while k < m.equalizers.len() {
        let e = &m.equalizers[k];
        o = o.str(e.id).str(e.name).byte(e.port as u8).strs(e.outputs);
        k += 1;
    }
    // Older hosts stop after the shelves. Store the extra commands in filter order.
    o = o.strs(m.shelves).byte((searches > 0) as u8);
    k = 0;
    while k < m.usb.len() {
        let u = &m.usb[k];
        if u.sequence || !u.queries.is_empty() || !u.controls.is_empty() {
            break;
        }
        k += 1;
    }
    if k == m.usb.len() {
        return o;
    }
    o = o.u16(m.usb.len());
    k = 0;
    while k < m.usb.len() {
        let u = &m.usb[k];
        o = o.strs(u.queries).strs(u.controls).byte(u.sequence as u8);
        k += 1;
    }
    o
}

/// The section's bytes (`N` from [`encoded_len`]).
pub const fn encode<const N: usize>(m: &Manifest, version: &str, points: u32) -> [u8; N] {
    write::<N>(m, version, points).bytes
}

pub const fn encoded_len(m: &Manifest, version: &str) -> usize {
    write::<0>(m, version, 0).at
}
