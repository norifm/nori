//! A plugin repo's `index.json`, the manifest section of a package, and whether it may install
//! ([`package`]): pure, with no plugin host.

pub mod address;
pub mod package;
pub mod readme;
pub mod section;
pub mod standing;

use serde::Deserialize;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_reads_past_fields_it_does_not_know_and_says_why_it_cannot() {
        let text = br#"{"plugins":[{"id":"a","name":"A","imports":["http"],"versions":[]}]}"#;
        assert_eq!(parse(text).unwrap().plugins[0].id, "a");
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
        assert_eq!((r.id.as_str(), r.kind, r.min, r.step, r.default), ("gain", 2, Some(-1.0), None, Some(0.5)));
        assert_eq!((r.hint.clone(), r.unit.as_deref()), (None, Some("db")));
        assert_eq!(s.later, None, "written before those fields");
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
}
