//! A Windows executable's resources, written as a `.res` file by its build script and linked in: the
//! icon Explorer, shortcuts and the taskbar show, and the version record (product name and version) that
//! Explorer's details and code signing read. No resource compiler is needed on MSVC; a GNU target turns the
//! file into an object with `windres`.

use std::path::Path;

/// What an executable says it is.
pub struct About<'a> {
    /// Its file name without `.exe`, which is also its Cargo binary's name.
    pub binary: &'a str,
    /// What it is, in a few words (Explorer's "File description").
    pub description: &'a str,
    /// The release, as Cargo has it (`1.3.1-beta.3`).
    pub version: &'a str,
}

/// Links `about` and the icon at `icon` (a `.ico` file) into the binary being built, when it is built for
/// Windows; called from a build script.
pub fn embed(about: &About, icon: &Path) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        // Without an input Cargo reruns the script on every edit to the client.
        println!("cargo:rerun-if-changed=build.rs");
        return;
    }
    println!("cargo:rerun-if-changed={}", icon.display());
    let ico = std::fs::read(icon).unwrap_or_else(|e| panic!("read {}: {e}", icon.display()));
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("run from a build script"));
    let res = out.join(format!("{}.res", about.binary));
    std::fs::write(&res, resources(about, &ico)).expect("write the resource file");
    let linked = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let obj = out.join(format!("{}-res.o", about.binary));
        let windres = ["x86_64-w64-mingw32-windres", "windres"]
            .into_iter()
            .find(|tool| std::process::Command::new(tool).arg("--version").output().is_ok())
            .expect("windres needed to link Windows resources on GNU targets");
        let status = std::process::Command::new(windres).args(["-i", res.to_str().unwrap(), "-o", obj.to_str().unwrap()]).status().expect("run windres");
        assert!(status.success(), "windres failed");
        obj
    } else {
        res
    };
    println!("cargo:rustc-link-arg-bin={}={}", about.binary, linked.display());
}

/// A 32-bit `.res` file: `ico`'s pictures as `RT_ICON`s and one `RT_GROUP_ICON` (id 1), and `about` as the
/// `RT_VERSION` record.
fn resources(about: &About, ico: &[u8]) -> Vec<u8> {
    let u16_le = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_le = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);
    assert!(ico.len() >= 6 && u16_le(0) == 0 && u16_le(2) == 1, "not an ICO file");
    let count = u16_le(4) as usize;
    let mut out = Vec::new();
    // The empty resource that marks a 32-bit .res file.
    push_res(&mut out, 0, 0, &[], 0, 0);
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&ico[..6]);
    for i in 0..count {
        let dir = 6 + i * 16;
        let size = u32_le(dir + 8) as usize;
        let offset = u32_le(dir + 12) as usize;
        let id = (i + 1) as u16;
        push_res(&mut out, RT_ICON, id, &ico[offset..offset + size], 0x1030, ENGLISH);
        group.extend_from_slice(&ico[dir..dir + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_res(&mut out, RT_GROUP_ICON, 1, &group, 0x1030, ENGLISH);
    push_res(&mut out, RT_VERSION, 1, &version_info(about), 0x0030, ENGLISH);
    out
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
/// US English, the language the version record's strings are kept under.
const ENGLISH: u16 = 0x0409;
/// The strings' code page: UTF-16.
const UNICODE: u16 = 0x04B0;

fn push_res(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8], flags: u16, lang: u16) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&lang.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    pad(out);
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// One node of a version record: its length, its value's length (`value_len`, in bytes for binary data
/// and in characters for text), its kind (0 binary, 1 text), its key, then its value and its children,
/// each on a 4-byte boundary.
fn node(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut n = vec![0, 0];
    n.extend_from_slice(&value_len.to_le_bytes());
    n.extend_from_slice(&u16::from(text).to_le_bytes());
    n.extend_from_slice(&utf16z(key));
    pad(&mut n);
    n.extend_from_slice(value);
    for child in children {
        pad(&mut n);
        n.extend_from_slice(child);
    }
    let length = n.len() as u16;
    n[..2].copy_from_slice(&length.to_le_bytes());
    n
}

/// The release's four numbers for the fixed part of the record: `1.3.1-beta.3` is 1.3.1.0.
fn numbers(version: &str) -> [u16; 4] {
    let mut parts = version.split(['-', '+']).next().unwrap_or_default().split('.').map(|p| p.parse().unwrap_or(0));
    [(); 4].map(|_| parts.next().unwrap_or(0))
}

/// `VS_VERSIONINFO`: the fixed numbers, and the strings Explorer and code signing read.
fn version_info(about: &About) -> Vec<u8> {
    let [a, b, c, d] = numbers(about.version).map(u32::from);
    let (high, low) = ((a << 16) | b, (c << 16) | d);
    let fixed: Vec<u8> = [0xFEEF04BD, 0x0001_0000, high, low, high, low, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let file = format!("{}.exe", about.binary);
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "nori"),
        ("FileDescription", about.description),
        ("FileVersion", about.version),
        ("InternalName", about.binary),
        ("LegalCopyright", "GNU AGPL 3.0 or later"),
        ("OriginalFilename", &file),
        ("ProductName", "nori"),
        ("ProductVersion", about.version),
    ]
    .into_iter()
    .map(|(key, value)| node(key, &utf16z(value), value.encode_utf16().count() as u16 + 1, true, &[]))
    .collect();
    let table = node(&format!("{ENGLISH:04X}{UNICODE:04X}"), &[], 0, true, &strings);
    let string_info = node("StringFileInfo", &[], 0, true, &[table]);
    let translation: Vec<u8> = [ENGLISH, UNICODE].into_iter().flat_map(u16::to_le_bytes).collect();
    let var_info = node("VarFileInfo", &[], 0, true, &[node("Translation", &translation, 4, false, &[])]);
    node("VS_VERSION_INFO", &fixed, fixed.len() as u16, false, &[string_info, var_info])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node read back: its key, its value's bytes and its children, as Windows walks the record.
    struct Read {
        key: String,
        value: Vec<u8>,
        children: Vec<Read>,
    }

    fn read(b: &[u8]) -> Read {
        let word = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]) as usize;
        let (length, value_len, text) = (word(0), word(2), word(4) == 1);
        let mut at = 6;
        let mut key = Vec::new();
        while word(at) != 0 {
            key.push(word(at) as u16);
            at += 2;
        }
        at = (at + 2).next_multiple_of(4);
        let value_bytes = if text { value_len * 2 } else { value_len };
        let value = b[at..at + value_bytes].to_vec();
        at = (at + value_bytes).next_multiple_of(4);
        let mut children = Vec::new();
        while at < length {
            let child = read(&b[at..]);
            at = (at + word_at(&b[at..])).next_multiple_of(4);
            children.push(child);
        }
        Read { key: String::from_utf16(&key).unwrap(), value, children }
    }

    fn word_at(b: &[u8]) -> usize {
        u16::from_le_bytes([b[0], b[1]]) as usize
    }

    fn text(value: &[u8]) -> String {
        let units: Vec<u16> = value.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn the_version_record_names_the_product_and_its_release() {
        let about = About { binary: "nori-cli", description: "nori in the terminal", version: "1.3.1-beta.3" };
        let root = read(&version_info(&about));
        assert_eq!(root.key, "VS_VERSION_INFO");
        let fixed: Vec<u32> = root.value.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!((fixed[0], fixed[2], fixed[3]), (0xFEEF04BD, (1 << 16) | 3, 1 << 16), "1.3.1.0");
        let strings = &root.children[0];
        assert_eq!((strings.key.as_str(), strings.children[0].key.as_str()), ("StringFileInfo", "040904B0"));
        let said: Vec<(String, String)> = strings.children[0].children.iter().map(|s| (s.key.clone(), text(&s.value))).collect();
        let of = |k: &str| said.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!((of("ProductName"), of("ProductVersion"), of("OriginalFilename"), of("FileDescription")), (Some("nori"), Some("1.3.1-beta.3"), Some("nori-cli.exe"), Some("nori in the terminal")));
        let var = &root.children[1].children[0];
        assert_eq!((var.key.as_str(), var.value.as_slice()), ("Translation", &[0x09, 0x04, 0xB0, 0x04][..]));
    }

    #[test]
    fn a_release_s_numbers_drop_its_pre_release_part() {
        assert_eq!(numbers("1.3.1-beta.3"), [1, 3, 1, 0]);
        assert_eq!(numbers("2.0.0"), [2, 0, 0, 0]);
        assert_eq!(numbers("1.3.1-nightly.202612050900"), [1, 3, 1, 0]);
    }
}
