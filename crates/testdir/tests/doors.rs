//! Checks that every door another language calls into (Android's JNI natives, the iPhone's C ABI) runs
//! its body through `nori_core::door`: a panic unwinding out of one aborts the app. An Android door that
//! answers names what it answers after a panic (`door_or`): its failure value, which Kotlin takes as one.

use std::fs;
use std::path::Path;

/// The doors in the sources under `dir` whose body does not start with a `door` call, as `file:line`;
/// with `named`, also those that answer without naming their failure value.
fn unguarded(dir: &Path, named: bool, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).expect("src") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            unguarded(&path, named, found);
            continue;
        }
        // Test modules, in a file of their own or last in one; their callbacks stand in for the other side.
        if path.file_name().is_some_and(|name| name == "tests.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("source");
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
            let answers = lines[i..=open].concat().contains(") -> ");
            let guard = if named && answers { "nori_core::door::door_or(" } else { "nori_core::door::door" };
            if !first.starts_with(guard) {
                found.push(format!("{}:{}", path.display(), i + 1));
            }
        }
    }
}

#[test]
fn every_door_is_guarded() {
    let root = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let mut found = Vec::new();
    for (crate_dir, named) in [("crates/android/src", true), ("crates/ios/src", false)] {
        unguarded(&root.join(crate_dir), named, &mut found);
    }
    assert_eq!(found, Vec::<String>::new());
}
