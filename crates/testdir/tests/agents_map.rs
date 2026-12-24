//! Check the crate map against the workspace and the paths in AGENTS.md against the checkout.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..")
}

/// The workspace members' directory names, from the root Cargo.toml.
fn members() -> BTreeSet<String> {
    let manifest = fs::read_to_string(root().join("Cargo.toml")).expect("Cargo.toml");
    let list = manifest
        .split_once("members = [")
        .expect("members")
        .1
        .split_once(']')
        .expect("]")
        .0;
    list.split(',')
        .filter_map(|m| m.trim().trim_matches('"').strip_prefix("crates/"))
        .map(str::to_owned)
        .collect()
}

/// The first column can group several related crates in one row.
fn mapped() -> BTreeSet<String> {
    let text = fs::read_to_string(root().join("crates/README.md")).expect("crates/README.md");
    text.lines()
        .filter_map(|line| line.strip_prefix("| "))
        .filter_map(|row| row.split_once(" |").map(|(first, _)| first))
        .filter(|first| !matches!(*first, "crate" | "---"))
        .flat_map(|first| first.split([',', '/']).map(|name| name.trim().to_owned()))
        .collect()
}

#[test]
fn crate_map_matches_workspace() {
    let (members, mapped) = (members(), mapped());
    let missing: Vec<_> = members.difference(&mapped).collect();
    let gone: Vec<_> = mapped.difference(&members).collect();
    assert!(
        missing.is_empty() && gone.is_empty(),
        "crates/README.md: missing {missing:?}, not a crate {gone:?}"
    );
}

#[test]
fn paths_named_in_agents_md_exist() {
    const TOP: [&str; 7] = [
        "crates/", "tools/", "docs/", "android/", "iphone/", "web/", "vendor/",
    ];
    let text = fs::read_to_string(root().join("AGENTS.md")).expect("AGENTS.md");
    let missing: Vec<_> = text
        .split(['`', '(', ')', ' ', '\n', '\''])
        .map(|word| word.trim_end_matches(['.', ',', ':', ';']))
        .filter(|word| TOP.iter().any(|top| word.starts_with(top)))
        .map(|word| word.split_once('#').map_or(word, |(path, _)| path))
        .filter(|word| !word.contains(['*', '<', '[', '{']) && !word.contains("..."))
        .filter(|word| !root().join(word).exists())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(
        missing.is_empty(),
        "AGENTS.md names paths that don't exist: {missing:?}"
    );
}
