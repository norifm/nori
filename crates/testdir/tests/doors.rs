//! Checks that every door another language calls into (Android's JNI natives, the iPod's C ABI) runs
//! its body through `nori_core::door`: a panic unwinding out of one aborts the app.

use std::fs;
use std::path::Path;

/// The doors in the sources under `dir` whose body does not start with a `door` call, as `file:line`.
fn unguarded(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).expect("src") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            unguarded(&path, found);
            continue;
        }
        let text = fs::read_to_string(&path).expect("source");
        // Test modules come last; their callbacks stand in for the other side.
        let text = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let at = line.trim_start();
            let starts = ["extern \"", "pub extern \"", "unsafe extern \"", "pub unsafe extern \""];
            if !starts.iter().any(|s| at.starts_with(s)) || !at.contains(" fn ") {
                continue;
            }
            let open = (i..lines.len()).find(|&j| lines[j].trim_end().ends_with('{')).expect("a body");
            let first = lines.get(open + 1).map_or("", |l| l.trim_start());
            if !first.starts_with("nori_core::door::door") {
                found.push(format!("{}:{}", path.display(), i + 1));
            }
        }
    }
}

#[test]
fn every_door_is_guarded() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for crate_dir in ["crates/android/src", "crates/ios/src"] {
        unguarded(&root.join(crate_dir), &mut found);
    }
    assert_eq!(found, Vec::<String>::new());
}
