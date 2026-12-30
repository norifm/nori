//! A plugin repo's `index.json`, what stops a plugin running in a browser, and whether a package may
//! install ([`package`]): pure, with no plugin host, so the web client reads it too. [`web_blocks`] is the
//! one rule, for a listing and an install.

pub mod address;
pub mod package;
pub mod readme;
pub mod section;
pub mod standing;

use section::Section;
use serde::{Deserialize, Serialize};

/// nori's own repo: nori-plugins' index (its packages are that repository's releases).
pub const OFFICIAL: &str = "https://raw.githubusercontent.com/norifm/nori-plugins/main/index.json";

/// `url` relative to the index at `index`.
pub fn resolved(index: &str, url: &str) -> String {
    if url.contains("://") {
        return url.to_string();
    }
    let base = index.rsplit_once('/').map_or(index, |(b, _)| b);
    format!("{base}/{}", url.trim_start_matches("./"))
}

/// A dotted version's numbers, which order versions.
pub fn version_numbers(v: &str) -> Vec<u64> {
    v.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0)).collect()
}

pub fn older(a: &str, b: &str) -> bool {
    version_numbers(a) < version_numbers(b)
}

/// Those of `list` whose `name` or `about` holds `query`, by name.
pub fn found<T>(mut list: Vec<T>, query: &str, name: impl Fn(&T) -> &str, about: impl Fn(&T) -> Option<&str>) -> Vec<T> {
    let query = query.trim().to_lowercase();
    let holds = |text: &str| text.to_lowercase().contains(&query);
    list.retain(|t| holds(name(t)) || about(t).is_some_and(holds));
    list.sort_by_cached_key(|t| name(t).to_lowercase());
    list
}

/// What a repo's `index.json` holds.
#[derive(Debug, Deserialize)]
pub struct Index {
    /// What the repo calls itself.
    #[serde(default)]
    pub name: Option<String>,
    pub plugins: Vec<Listed>,
}

/// A plugin as an index lists it.
#[derive(Debug, Deserialize)]
pub struct Listed {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where its code is.
    #[serde(default)]
    pub source: Option<String>,
    /// Its README, absolute or relative to the index.
    #[serde(default)]
    pub readme: Option<String>,
    /// Its icon, absolute or relative to the index.
    #[serde(default)]
    pub icon: Option<String>,
    /// The extension points it fills (`wit/`'s names).
    #[serde(default)]
    pub points: Vec<String>,
    /// Host interfaces the index lists, including those used only for types.
    #[serde(default)]
    pub imports: Option<Vec<String>>,
    /// The hosts it reaches, `lan` among them when it does (the manifest's `net`).
    #[serde(default)]
    pub net: Vec<String>,
    /// One of [`section::CATEGORIES`]; none: the index doesn't say.
    #[serde(default)]
    pub category: Option<String>,
    pub versions: Vec<Release>,
}

#[derive(Debug, Deserialize)]
pub struct Release {
    pub version: String,
    pub api: u32,
    #[serde(default)]
    pub released: Option<String>,
    /// Absolute, or relative to the index.
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
}

/// An `index.json`'s text as an index.
pub fn parse(text: &[u8]) -> Result<Index, String> {
    serde_json::from_slice(text).map_err(|e| {
        if text.trim_ascii_start().starts_with(b"<") {
            "Expected a JSON plugin index but received a markup page".into()
        } else {
            let reason = if e.is_data() { "Invalid plugin index structure" } else { "Invalid plugin index JSON" };
            format!("{reason} at line {}, column {}", e.line(), e.column())
        }
    })
}

/// What a browser has no way to give a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WebBlock {
    /// Raw TCP and UDP.
    Sockets,
    /// Devices on the local network.
    LocalNetwork,
    /// mDNS.
    Discovery,
    /// Serving other devices.
    Serving,
    /// Handing nori's audio to a device.
    Casting,
    Bluetooth,
    /// HID reports to a USB device. WebHID could, once the web's host has it.
    Usb,
    /// Headphone control, which is Bluetooth's.
    DeviceControl,
    /// Starting while nori is closed.
    Wake,
    /// Other programs on the same computer, over their pipes.
    LocalApps,
    /// A sign-in page handing back another site's cookies.
    SignIn,
    /// Requests to sites that don't allow a web page's, with no proxy to send them through.
    OtherSites,
    /// A kind of profile to add: the web's profiles are servers.
    Provider,
    /// An extension point or host call the web's host doesn't have yet.
    NotYet,
}

/// The extension points the web's host calls.
const WEB_POINTS: [&str; 4] = ["lifecycle", "hooks", "sound-stage", "slots"];

/// The host calls the web's host answers, and those only a client's own stack can.
const WEB_IMPORTS: [&str; 8] = ["log", "store", "cache", "http", "notices", "rows", "settings", "timers"];

/// The name of the host interface in a component's import (`nori:plugin/sockets@10.0.0`).
fn interface(import: &str) -> Option<&str> {
    let name = import.strip_prefix("nori:plugin/")?;
    Some(name.split('@').next().unwrap_or(name))
}

/// Each reason a plugin cannot run in a browser, given its extension points, hosts and
/// imported interfaces. With `proxied`, the page's server carries requests to those hosts.
pub fn web_blocks<'a>(points: &[String], net: &[String], imports: impl Iterator<Item = &'a str>, proxied: bool) -> Vec<WebBlock> {
    use WebBlock::*;
    let mut blocks = Vec::new();
    let mut add = |b: WebBlock| {
        if !blocks.contains(&b) {
            blocks.push(b);
        }
    };
    for point in points {
        match point.as_str() {
            "device-control" => add(DeviceControl),
            "provider" | "receiver" => add(Provider),
            p if !WEB_POINTS.contains(&p) => add(NotYet),
            _ => {}
        }
    }
    if net.iter().any(|h| h == "lan") {
        add(LocalNetwork);
    }
    for import in imports {
        match import {
            "sockets" => add(Sockets),
            "discovery" => add(Discovery),
            "lan-serve" => add(Serving),
            "audio-out" | "cast" | "media" => add(Casting),
            "bluetooth" => add(Bluetooth),
            "usb-hid" | "usb-reports" => add(Usb),
            "wake" => add(Wake),
            "pipes" => add(LocalApps),
            "sign-in" => add(SignIn),
            "http" if !proxied && net.iter().any(|h| h != "lan") => add(OtherSites),
            "types" => {}
            // Only a provider's, which the browser stops as one.
            "parts" | "home-filters" => {}
            i if !WEB_IMPORTS.contains(&i) => add(NotYet),
            _ => {}
        }
    }
    blocks
}

/// Whether a listed plugin can run in a browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "blocks")]
pub enum WebFit {
    Supported,
    /// What stops it, every reason.
    Blocked(Vec<WebBlock>),
    /// The package must tell us which host calls it needs.
    Unknown,
}

/// [`web_blocks`] of what `listed` says of itself.
pub fn web_fit(listed: &Listed, proxied: bool) -> WebFit {
    // API 7 reuses session.repeat in the notification interface. A listing can name
    // session for this type alone. Only the generated bindings say which calls it needs.
    let imports = listed.imports.as_deref().unwrap_or_default();
    let known = imports.iter().map(String::as_str).filter(|&i| i != "session");
    let blocks = web_blocks(&listed.points, &listed.net, known, proxied);
    if !blocks.is_empty() {
        WebFit::Blocked(blocks)
    } else if listed.imports.is_none() || imports.iter().any(|i| i == "session") {
        WebFit::Unknown
    } else {
        WebFit::Supported
    }
}

/// A row of a plugin as a browser draws it, in the plugin's words.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebRow {
    pub id: String,
    /// One of [`section::ROW_KINDS`].
    pub kind: &'static str,
    /// A number to a sound stage: a switch's 0 or 1, a choice's index, a level.
    pub numeric: bool,
    pub label: String,
    pub options: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub default: Option<f64>,
    pub hint: Option<String>,
    pub unit: Option<String>,
    pub decimals: u8,
    pub url: Option<String>,
    /// The id of the page row it sits on; none for the plugin's own page.
    pub page: Option<String>,
}

/// A package as the web client installs it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebPlugin {
    pub id: String,
    pub version: String,
    pub name: String,
    pub about: Option<String>,
    pub points: Vec<&'static str>,
    pub stage: bool,
    pub net: Vec<String>,
    /// The keys it may override.
    pub overrides: Vec<String>,
    /// By name, in `Later::permissions`' order.
    pub permissions: Vec<&'static str>,
    pub rows: Vec<WebRow>,
    pub blocks: Vec<WebBlock>,
    /// Its shelves on Home.
    pub shelves: Vec<WebShelf>,
    /// It fills a group of Search's results.
    pub search: bool,
}

/// A shelf of a plugin's on Home, `title` in its words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebShelf {
    pub id: String,
    pub title: String,
}

/// The browser generator lists the imports its bindings call, omitting type-only imports.
fn web_plugin(section: &Section, imports: &[String], strings: &str, proxied: bool) -> WebPlugin {
    let words = section::strings(strings);
    let said = |k: &str| words.get(k).cloned();
    let points = section.points();
    let named: Vec<String> = points.iter().map(|p| p.to_string()).collect();
    WebPlugin {
        id: section.id.clone(),
        version: section.version.clone(),
        name: said("name").unwrap_or_else(|| section.id.clone()),
        about: said("about"),
        stage: section.stage != 0,
        net: section.net.clone(),
        overrides: section.overrides.clone(),
        permissions: section.later.iter().flat_map(|l| &l.permissions).filter_map(|b| section::PERMISSIONS.get(*b as usize).copied()).collect(),
        blocks: web_blocks(&named, &section.net, imports.iter().filter_map(|i| interface(i)), proxied),
        points,
        shelves: section.shelves.iter().map(|id| WebShelf { id: id.clone(), title: said(id).unwrap_or_else(|| id.clone()) }).collect(),
        search: section.search,
        rows: section
            .rows
            .iter()
            .map(|r| {
                let kind = section::ROW_KINDS.get(r.kind as usize).copied().unwrap_or("Note");
                WebRow {
                    id: r.id.clone(),
                    kind,
                    numeric: matches!(kind, "Switch" | "Choice" | "Level" | "Segments"),
                    label: said(&r.id).unwrap_or_else(|| r.id.clone()),
                    options: r.options.iter().map(|o| said(o).unwrap_or_else(|| o.clone())).collect(),
                    min: r.min,
                    max: r.max,
                    step: r.step,
                    default: r.default,
                    hint: r.hint.as_deref().and_then(said),
                    unit: r.unit.as_deref().and_then(said),
                    decimals: r.decimals,
                    url: r.url.clone(),
                    page: r.page.clone(),
                }
            })
            .collect(),
    }
}

/// Read the manifest from `plugin.wasm` and check the host interfaces the generated bindings need.
pub fn read_web_plugin(wasm: &[u8], strings: &str, proxied: bool, imports: &[String]) -> Result<WebPlugin, String> {
    let bytes = section::custom_section(wasm, "nori:plugin").ok_or("no manifest")?;
    let section = Section::read(&bytes).ok_or("unreadable manifest")?;
    if !section::runs(section.api) {
        return Err(format!("built for plugin API {}", section.api));
    }
    Ok(web_plugin(&section, imports, strings, proxied))
}

#[cfg(test)]
mod tests {
    use super::*;
    use WebBlock::*;

    fn all(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn what_a_plugin_needs_says_what_stops_it_in_a_browser() {
        for (points, net, imports, proxied, want) in [
            (vec!["sound-stage"], vec![], vec!["log", "store"], false, vec![]),
            (vec!["lifecycle"], vec!["lan"], vec!["sockets", "discovery", "cast", "audio-out"], false, vec![LocalNetwork, Sockets, Discovery, Casting]),
            (vec!["device-control"], vec![], vec!["bluetooth"], false, vec![DeviceControl, Bluetooth]),
            (vec!["provider", "receiver"], vec!["server"], vec![], false, vec![Provider]),
            (vec!["provider"], vec!["music.youtube.com"], vec!["http", "sign-in", "wake"], true, vec![Provider, SignIn, Wake]),
            (vec!["lifecycle"], vec!["lan"], vec!["http"], false, vec![LocalNetwork]),
            (vec!["lifecycle"], vec![], vec!["cast", "audio-out", "media"], false, vec![Casting]),
            (vec!["hooks"], vec![], vec!["pipes", "log"], false, vec![LocalApps]),
            (vec!["slots"], vec!["amp-api.music.apple.com"], vec!["http", "log", "store"], false, vec![OtherSites]),
            (vec!["slots"], vec!["amp-api.music.apple.com"], vec!["http", "log", "store"], true, vec![]),
            (vec!["lifecycle", "preparation"], vec![], vec!["log"], false, vec![NotYet]),
            (vec!["lifecycle"], vec![], vec!["settings", "rows"], false, vec![]),
            (vec!["hooks"], vec![], vec!["session", "subsonic", "assets"], false, vec![NotYet]),
        ] {
            assert_eq!(web_blocks(&all(&points), &all(&net), imports.iter().copied(), proxied), want, "{points:?} {net:?} {imports:?} {proxied}");
        }
    }

    #[test]
    fn a_listing_is_called_supported_only_when_it_says_what_it_imports() {
        let listed = |points: &[&str], imports: Option<&[&str]>| Listed { id: "a".into(), name: "A".into(), about: None, source: None, readme: None, icon: None, points: all(points), imports: imports.map(all), net: Vec::new(), category: None, versions: Vec::new() };
        assert_eq!(web_fit(&listed(&["lifecycle"], None), false), WebFit::Unknown);
        assert_eq!(web_fit(&listed(&["lifecycle"], Some(&["log"])), false), WebFit::Supported);
        assert_eq!(web_fit(&listed(&["sound-stage"], Some(&["session", "types"])), true), WebFit::Unknown);
        assert_eq!(web_fit(&listed(&["hooks"], Some(&["session", "sockets"])), true), WebFit::Blocked(vec![Sockets]));
        assert_eq!(web_fit(&listed(&["device-control"], None), false), WebFit::Blocked(vec![DeviceControl]), "what is known stops it already");
        assert_eq!(web_fit(&listed(&["lifecycle"], Some(&["sockets", "bluetooth"])), false), WebFit::Blocked(vec![Sockets, Bluetooth]));
    }

    #[test]
    fn an_index_reads_with_or_without_what_a_plugin_imports() {
        let text = br#"{"plugins":[{"id":"a","name":"A","versions":[{"version":"1","api":2,"url":"a","sha256":"0"}]},{"id":"b","name":"B","imports":["http"],"net":["x.example"],"versions":[]}]}"#;
        let index = parse(text).unwrap();
        assert_eq!(index.plugins[0].imports, None);
        assert_eq!(index.plugins[1].imports.as_deref(), Some(&["http".to_string()][..]));
        assert!(parse(b"[]").unwrap_err().contains("Invalid plugin index structure"));
        assert!(parse(b"<html>Sign in</html>").unwrap_err().contains("received a markup page"));
    }

    #[test]
    fn a_section_reads_as_the_sdk_wrote_it() {
        fn string(o: &mut Vec<u8>, s: &str) {
            o.extend((s.len() as u16).to_le_bytes());
            o.extend(s.as_bytes());
        }
        let mut b = vec![2];
        string(&mut b, "fm.nori.a");
        string(&mut b, "1.2.3");
        b.extend(2u32.to_le_bytes());
        b.extend(0b1001u32.to_le_bytes());
        b.push(2);
        b.extend(1u16.to_le_bytes());
        string(&mut b, "lan");
        b.extend([0, 0, 0, 0]);
        b.extend(1u16.to_le_bytes());
        string(&mut b, "gain");
        b.push(2);
        b.extend(0u16.to_le_bytes());
        for v in [Some(-1.0), Some(2.0), None, Some(0.5)] {
            b.extend(v.unwrap_or(f64::NAN).to_le_bytes());
        }
        string(&mut b, "");
        string(&mut b, "db");
        b.push(1);
        string(&mut b, "");
        b.extend([0, 0, 0, 0]);
        let s = section::Section::read(&b).unwrap();
        assert_eq!((s.id.as_str(), s.api, s.stage, s.points()), ("fm.nori.a", 2, 2, vec!["lifecycle", "sound-stage"]));
        assert_eq!(s.net, ["lan"]);
        let r = &s.rows[0];
        assert_eq!((r.id.as_str(), section::ROW_KINDS[r.kind as usize], r.min, r.step, r.default), ("gain", "Level", Some(-1.0), None, Some(0.5)));
        assert_eq!((r.hint.clone(), r.unit.as_deref()), (None, Some("db")));
        assert_eq!(s.later, None, "written before those fields");
        assert_eq!(s.category, None);
        assert_eq!(section::Section::read(&b[..9]), None);
    }

    #[test]
    fn strings_read_one_per_line() {
        let w = section::strings("# Orbit\nname = \"Orbit\"\nabout = \"Circles \\\"you\\\"\\nround\"\nunit-s = \"\\u00e9\"\n[table]\nbroken = \"no end\nwhat\n");
        assert_eq!(w.get("name").map(String::as_str), Some("Orbit"));
        assert_eq!(w.get("about").map(String::as_str), Some("Circles \"you\"\nround"));
        assert_eq!(w.get("unit-s").map(String::as_str), Some("é"));
        assert_eq!(w.len(), 3);
    }

    #[test]
    fn a_plugin_reads_for_a_browser_in_its_words() {
        let section = Section {
            id: "fm.nori.orbit".into(),
            version: "0.2.0".into(),
            api: section::API,
            bits: 1 << 3,
            stage: 2,
            net: vec![],
            signin: vec![],
            overrides: vec![],
            rows: vec![
                section::Row { id: "on".into(), kind: 0, options: vec![], min: None, max: None, step: None, default: Some(1.0), hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None },
                section::Row { id: "shape".into(), kind: 1, options: vec!["round".into(), "flat".into()], min: None, max: None, step: None, default: None, hint: Some("shape_hint".into()), unit: None, decimals: 0, url: None, page: None, glyph: None },
                section::Row { id: "about".into(), kind: 8, options: vec![], min: None, max: None, step: None, default: None, hint: None, unit: None, decimals: 0, url: None, page: None, glyph: None },
            ],
            menu: vec![],
            places: vec![],
            devices: vec![],
            later: None,
            category: None,
            cover_sizes: vec![],
            pipes: vec![],
            song_link: None,
            travel: None,
            usb: vec![],
            equalizers: vec![],
            shelves: vec![],
            search: false,
        };
        assert_eq!(web_plugin(&section, &all(&["nori:plugin/session"]), "", true).blocks, [NotYet]);
        assert_eq!(web_plugin(&section, &all(&["nori:plugin/sockets@10.0.0"]), "", true).blocks, [Sockets]);
        let p = web_plugin(&section, &all(&["wasi:cli/stdout", "nori:plugin/log"]), "name = \"Orbit\"\nround = \"Round\"\nshape_hint = \"How\"\n", false);
        assert!(p.blocks.is_empty());
        assert_eq!((p.name.as_str(), p.about), ("Orbit", None));
        let row = |i: usize| &p.rows[i];
        assert_eq!((row(0).kind, row(0).numeric, row(0).label.as_str()), ("Switch", true, "on"));
        assert_eq!(row(1).options, ["Round", "flat"]);
        assert_eq!(row(1).hint.as_deref(), Some("How"));
        assert!(!row(2).numeric);
        assert!(p.shelves.is_empty() && !p.search);

        let companion = Section { shelves: all(&["fresh", "untitled"]), search: true, ..section };
        let p = web_plugin(&companion, &[], "fresh = \"Fresh picks\"\n", false);
        assert!(p.search);
        assert_eq!(p.shelves.iter().map(|s| (s.id.as_str(), s.title.as_str())).collect::<Vec<_>>(), [("fresh", "Fresh picks"), ("untitled", "untitled")]);
    }
}
