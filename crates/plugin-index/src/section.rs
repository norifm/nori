//! A plugin's `nori:plugin` custom section, as the SDK's `plugin!` writes it: the one reader of those
//! bytes, in plain fields. The host maps them to its own kinds; the web client reads them as they are.

/// The plugin API this host speaks. API 10 gave playlists a seal (`star-kind`, `playlist.starred`), a
/// changed type, so a plugin built for an older one can't start here.
pub const API: u32 = 10;

/// Whether this host runs a plugin built for `api`.
pub fn runs(api: u32) -> bool {
    api == API
}

/// The extension points in the order of `wit/`'s `current` world exports: a section's bits, in turn.
pub const POINTS: [&str; 18] = ["lifecycle", "hooks", "provider", "sound-stage", "preparation", "automix", "deciders", "slots", "device-control", "lyrics", "scrobbler", "notification", "account", "onboard-eq", "listening", "library-index", "playlist-rows", "receiver"];

/// A plugin's categories, in the order the SDK writes them; the last is a plugin's that names none.
pub const CATEGORIES: [&str; 4] = ["service", "device", "playback", "other"];

/// Into [`CATEGORIES`]: the category an index names, if it names one this host knows, else the last.
pub fn category_named(name: Option<&str>) -> u8 {
    CATEGORIES.iter().position(|c| Some(*c) == name).unwrap_or(CATEGORIES.len() - 1) as u8
}

/// A row's kinds, in the order the SDK writes them.
pub const ROW_KINDS: [&str; 14] = ["Switch", "Choice", "Level", "Secret", "Text", "Action", "Status", "Section", "Note", "Link", "Flags", "Page", "Segments", "Meter"];

/// A row as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    /// Into [`ROW_KINDS`].
    pub kind: u8,
    pub options: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub default: Option<f64>,
    pub hint: Option<String>,
    pub unit: Option<String>,
    pub decimals: u8,
    pub url: Option<String>,
    /// The id of the page row it sits on.
    pub page: Option<String>,
    /// A glyph before its label, as the menu's glyphs count.
    pub glyph: Option<u8>,
}

/// A menu action as written: its id, glyph, the kinds it shows on, and its inline scale (0 for a plain action).
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub id: String,
    pub glyph: u8,
    pub kinds: Vec<u8>,
    pub scale: u8,
}

/// A device filter as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: Option<String>,
    pub service: Option<String>,
    pub vendor: u32,
}

/// A USB device's HID interface, as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Usb {
    pub vendor: u16,
    pub product: u16,
    pub interface: u8,
    /// How each report that only asks starts, in hex.
    pub reads: Vec<String>,
    /// How each report that changes what the device plays starts, and each that has it store that; empty from a
    /// plugin built before them.
    pub writes: Vec<String>,
    pub stores: Vec<String>,
    pub queries: Vec<String>,
    pub controls: Vec<String>,
    pub sequence: bool,
}

/// A device whose own equalizer it speaks for, as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Equalizer {
    pub id: String,
    pub name: String,
    /// 0 USB, 1 Bluetooth.
    pub port: u8,
    pub outputs: Vec<String>,
}

/// A large file the manifest names.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// A plugin's permissions by the byte its section keeps.
pub const PERMISSIONS: [&str; 6] = ["PlaybackRead", "PlaybackControl", "LibraryRead", "LibraryWrite", "Subsonic", "Schedule"];

/// How a provider's sign-in and songs go to other devices, as bytes into the SDK's `SignInCopy` and
/// `GuestStreams`: what a plugin built before them doesn't say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Travel {
    pub sign_in_copy: u8,
    pub guest_streams: u8,
}

/// The part a plugin built before it doesn't have.
#[derive(Debug, Clone, PartialEq)]
pub struct Later {
    pub permissions: Vec<u8>,
    pub hooks: Vec<u8>,
    pub wake: Vec<u8>,
    pub commands: Vec<String>,
    pub cache_mb: u32,
    pub assets: Vec<Asset>,
}

/// What a section says.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub id: String,
    pub version: String,
    pub api: u32,
    /// Its extension points, one bit each in [`POINTS`]' order.
    pub bits: u32,
    /// 0 no stage, 1 the song slot, 2 the master's.
    pub stage: u8,
    pub net: Vec<String>,
    pub signin: Vec<String>,
    pub overrides: Vec<String>,
    pub rows: Vec<Row>,
    pub menu: Vec<Action>,
    pub places: Vec<u8>,
    pub devices: Vec<Device>,
    pub later: Option<Later>,
    pub category: Option<u8>,
    /// The sizes its cover addresses' image server keeps ready; empty from a plugin built before them.
    pub cover_sizes: Vec<u32>,
    /// The pipes it may open, a trailing `*` taking in any ending; empty from a plugin built before them.
    pub pipes: Vec<String>,
    /// Its songs' public addresses: the start of the ids it takes and the address, `{id}` for the rest of
    /// the id; none from a plugin built before them.
    pub song_link: Option<(String, String)>,
    /// How it travels; none from a plugin built before it.
    pub travel: Option<Travel>,
    /// The USB devices it speaks HID to; empty from a plugin built before them.
    pub usb: Vec<Usb>,
    /// The devices whose own equalizer it speaks for; empty from a plugin built before them.
    pub equalizers: Vec<Equalizer>,
    /// Its shelves on Home; empty from a plugin built before them.
    pub shelves: Vec<String>,
    /// It fills a group of Search's results. Not among `places`, where an older host would refuse it.
    pub search: bool,
}

/// Reads the section's fields in order.
struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = b;
        Some(a)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn strs(&mut self) -> Option<Vec<String>> {
        (0..self.u16()?).map(|_| self.str()).collect()
    }
    /// None for an empty string.
    fn opt_str(&mut self) -> Option<Option<String>> {
        self.str().map(|s| (!s.is_empty()).then_some(s))
    }
    fn number(&mut self) -> Option<Option<f64>> {
        let v = f64::from_bits(u64::from_le_bytes(self.take(8)?.try_into().ok()?));
        Some((!v.is_nan()).then_some(v))
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        (0..self.u16()?).map(|_| self.byte()).collect()
    }
}

impl Section {
    /// The section in `bytes`; None when they aren't one.
    pub fn read(bytes: &[u8]) -> Option<Section> {
        let mut i = In(bytes);
        (i.byte()? == 2).then_some(())?;
        let (id, version, api, bits) = (i.str()?, i.str()?, i.u32()?, i.u32()?);
        let stage = i.byte()?;
        (stage <= 2).then_some(())?;
        let (net, signin, overrides) = (i.strs()?, i.strs()?, i.strs()?);
        let mut rows = (0..i.u16()?)
            .map(|_| {
                Some(Row {
                    id: i.str()?,
                    kind: i.byte()?,
                    options: i.strs()?,
                    min: i.number()?,
                    max: i.number()?,
                    step: i.number()?,
                    default: i.number()?,
                    hint: i.opt_str()?,
                    unit: i.opt_str()?,
                    decimals: i.byte()?,
                    url: i.opt_str()?,
                    page: None,
                    glyph: None,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let mut menu = (0..i.u16()?).map(|_| Some(Action { id: i.str()?, glyph: i.byte()?, kinds: i.bytes()?, scale: 0 })).collect::<Option<Vec<_>>>()?;
        let places = i.bytes()?;
        // Absent from a manifest written before it.
        let devices = if i.0.is_empty() {
            Vec::new()
        } else {
            (0..i.u16()?).map(|_| Some(Device { name: i.opt_str()?, service: i.opt_str()?, vendor: i.u32()? })).collect::<Option<Vec<_>>>()?
        };
        // A plugin built before these fields ends here.
        let later = if i.0.is_empty() {
            None
        } else {
            Some(Later {
                permissions: i.bytes()?,
                hooks: i.bytes()?,
                wake: i.bytes()?,
                commands: i.strs()?,
                cache_mb: i.u32()?,
                assets: (0..i.u16()?).map(|_| Some(Asset { name: i.str()?, url: i.str()?, size: u64::from_le_bytes(i.take(8)?.try_into().ok()?), sha256: i.str()? })).collect::<Option<Vec<_>>>()?,
            })
        };
        // Each row's page and glyph, from the SDK of API 5 on.
        if !i.0.is_empty() {
            (i.u16()? as usize == rows.len()).then_some(())?;
            for r in &mut rows {
                (r.page, r.glyph) = (i.opt_str()?, Some(i.byte()?).filter(|g| *g != u8::MAX));
            }
        }
        // Its category, which a client reads from the index (`Listed::category`), then the cover sizes.
        let category = i.byte();
        let cover_sizes = match category {
            Some(_) if !i.0.is_empty() => (0..i.u16()?).map(|_| i.u32()).collect::<Option<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let pipes = if i.0.is_empty() { Vec::new() } else { i.strs()? };
        let song_link = if i.0.is_empty() {
            None
        } else {
            let ids = i.str()?;
            i.opt_str()?.map(|url| (ids, url))
        };
        if !i.0.is_empty() {
            (i.u16()? as usize == menu.len()).then_some(())?;
            for a in &mut menu {
                a.scale = i.byte()?;
            }
        }
        // How it travels.
        let travel = match (i.byte(), i.byte()) {
            (Some(sign_in_copy), Some(guest_streams)) => Some(Travel { sign_in_copy, guest_streams }),
            _ => None,
        };
        let mut usb = if i.0.is_empty() {
            Vec::new()
        } else {
            (0..i.u16()?)
                .map(|_| Some(Usb { vendor: i.u16()?, product: i.u16()?, interface: i.byte()?, reads: i.strs()?, writes: Vec::new(), stores: Vec::new(), queries: Vec::new(), controls: Vec::new(), sequence: false }))
                .collect::<Option<Vec<_>>>()?
        };
        // Each USB filter's writes and stores, in its order, then the equalizers.
        let mut equalizers = Vec::new();
        if !i.0.is_empty() {
            (i.u16()? as usize == usb.len()).then_some(())?;
            for u in &mut usb {
                (u.writes, u.stores) = (i.strs()?, i.strs()?);
            }
            equalizers = (0..i.u16()?).map(|_| Some(Equalizer { id: i.str()?, name: i.str()?, port: i.byte()?, outputs: i.strs()? })).collect::<Option<Vec<_>>>()?;
        }
        let (shelves, search) = if i.0.is_empty() { (Vec::new(), false) } else { (i.strs()?, i.byte()? != 0) };
        // The optional USB extensions follow all fields known to the original HID host.
        if !i.0.is_empty() {
            (i.u16()? as usize == usb.len()).then_some(())?;
            for filter in &mut usb {
                (filter.queries, filter.controls, filter.sequence) = (i.strs()?, i.strs()?, i.byte()? != 0);
            }
        }
        Some(Section { id, version, api, bits, stage, net, signin, overrides, rows, menu, places, devices, later, category, cover_sizes, pipes, song_link, travel, usb, equalizers, shelves, search })
    }

    /// Its extension points, by name.
    pub fn points(&self) -> Vec<&'static str> {
        POINTS.iter().enumerate().filter(|(k, _)| self.bits & (1 << k) != 0).map(|(_, p)| *p).collect()
    }
}

/// The first custom section `name` in `wasm`, a component's nested modules included.
pub fn custom_section(wasm: &[u8], name: &str) -> Option<Vec<u8>> {
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let Ok(wasmparser::Payload::CustomSection(c)) = payload {
            if c.name() == name {
                return Some(c.data().to_vec());
            }
        }
    }
    None
}

/// A strings file: one `key = "text"` per line (TOML's basic strings and comments); any other line is
/// skipped.
pub fn strings(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once('=') else { continue };
        let (key, rest) = (key.trim(), rest.trim());
        let Some(body) = rest.strip_prefix('"') else { continue };
        let mut value = String::new();
        let mut chars = body.chars();
        let closed = loop {
            match chars.next() {
                None => break false,
                Some('"') => break true,
                Some('\\') => match chars.next() {
                    Some('n') => value.push('\n'),
                    Some('t') => value.push('\t'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        value.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                    }
                    Some(c) => value.push(c),
                    None => break false,
                },
                Some(c) => value.push(c),
            }
        };
        if closed && !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            out.insert(key.to_string(), value);
        }
    }
    out
}
