//! Pin the plugin interfaces so a host update keeps running existing plugins. Changing
//! `device-state` under API 3 in nori 0.8.0 broke every plugin built before it (issue #143).

use sha2::{Digest, Sha256};

/// The API and its WIT's fingerprint.
const PINNED: (u32, &str) = (10, "a869d702a093924055deee245d8929a8693f3e763150e5bd31ae6a891eff10b1");

/// `wit/`'s files as the interfaces they declare: comments and blank lines left out, each line trimmed.
fn fingerprint() -> String {
    let dir = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../wit");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "wit")).collect();
    files.sort();
    let mut hash = Sha256::new();
    for f in files {
        hash.update(f.file_name().unwrap().as_encoded_bytes());
        for line in std::fs::read_to_string(&f).unwrap().lines() {
            let code = line.split("//").next().unwrap().trim();
            if !code.is_empty() {
                hash.update(code.as_bytes());
                hash.update(b"\n");
            }
        }
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// A new host interface, or an extension point in a world of its own, only changes the fingerprint. Older
/// hosts detect plugins that call an unlinked interface in `runtime::missing`. Changing an existing record, function or export
/// also requires a new API and rebuilt plugins. See docs/developers/plugin-host.md.
#[test]
fn the_wit_is_pinned_to_its_api() {
    let (api, pinned) = PINNED;
    assert_eq!(api, nori_plugins::API, "a new API pins its WIT here");
    assert_eq!(fingerprint(), pinned, "the WIT changed under API {api}: see this test's doc");
}
