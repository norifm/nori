//! Checks that `nativeCrates` in `android/core/build.gradle.kts` covers every workspace crate that
//! `nori-android` transitively depends on (normal and build deps), so Gradle's `cargoNdkBuild` cache
//! never misses an input when a new crate is added.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..").canonicalize().unwrap()
}

/// Workspace crate directory names referenced via `path = "../<dir>"` in normal or build deps.
fn path_deps(manifest: &str) -> Vec<String> {
    let mut section = "";
    let mut out = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let in_dep = section.contains("dependencies") && !section.contains("dev-dependencies");
        if !in_dep {
            continue;
        }
        if let Some((_, rest)) = line.split_once("path = \"../") {
            if let Some(dir) = rest.split('"').next() {
                out.push(dir.trim_end_matches('/').to_string());
            }
        }
    }
    out
}

/// Parses `val nativeCrates = listOf("a", "b", ...)` from `android/core/build.gradle.kts`.
fn gradle_native_crates(gradle: &str) -> BTreeSet<String> {
    let line = gradle.lines().find(|l| l.trim_start().starts_with("val nativeCrates = listOf(")).expect("nativeCrates in android/core/build.gradle.kts");
    let inside = line.split_once("listOf(").unwrap().1.split_once(')').unwrap().0;
    inside.split(',').map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect()
}

#[test]
fn android_native_crates_cover_all_android_dependencies() {
    let root = repo_root();
    let crates = root.join("crates");
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in fs::read_dir(&crates).unwrap().flatten() {
        let manifest = entry.path().join("Cargo.toml");
        if let Ok(text) = fs::read_to_string(&manifest) {
            graph.insert(entry.file_name().to_string_lossy().into_owned(), path_deps(&text));
        }
    }
    let mut expected = BTreeSet::new();
    let mut stack = vec!["android".to_string()];
    while let Some(dir) = stack.pop() {
        if expected.insert(dir.clone()) {
            if let Some(deps) = graph.get(&dir) {
                stack.extend(deps.iter().cloned());
            }
        }
    }
    let gradle = fs::read_to_string(root.join("android/core/build.gradle.kts")).unwrap();
    let listed = gradle_native_crates(&gradle);
    let missing: Vec<_> = expected.difference(&listed).cloned().collect();
    let extra: Vec<_> = listed.difference(&expected).cloned().collect();
    assert!(missing.is_empty(), "android/core/build.gradle.kts nativeCrates is missing: {missing:?}");
    assert!(extra.is_empty(), "android/core/build.gradle.kts nativeCrates has unused crates: {extra:?}");
}
