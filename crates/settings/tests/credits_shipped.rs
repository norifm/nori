//! Every crate a client's licenses page credits is in that client's dependency tree, as its release builds
//! it: `cargo tree` over its package, target and features.

use std::collections::BTreeSet;
use std::process::Command;

use nori_settings::credits::{credited_crates, CreditClient};

/// Each client's package, the target its tree is read for, and the features its builds turn on: Android's
/// beat model (android/core/build.gradle.kts), and plugins' USB in GitHub's desktop and terminal packages
/// (tools/host-release/build.py). The web's are two modules (web/build.sh), and on Linux the desktop and the
/// terminal are installed with nori-gtk.
const BUILDS: [(CreditClient, &str, &str, &str); 5] = [
    (CreditClient::Android, "nori-android", "aarch64-linux-android", "neural-beats"),
    (CreditClient::Web, "nori-web nori-web-codecs", "wasm32-unknown-unknown", ""),
    (CreditClient::Desktop, "nori-desktop nori-gtk", "x86_64-unknown-linux-gnu", "nori-host/usb-hid"),
    (CreditClient::Terminal, "nori-cli nori-gtk", "x86_64-unknown-linux-gnu", "nori-host/usb-hid"),
    (CreditClient::Iphone, "nori-ios", "aarch64-apple-ios", ""),
];

/// The packages `package` (or several, spaced) links for `target`: normal dependencies, not build tools or proc macros.
fn tree(package: &str, target: &str, features: &str) -> BTreeSet<String> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(format!("{}/../..", std::env::var("CARGO_MANIFEST_DIR").unwrap())).args(["tree", "--locked", "--target", target, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}"]);
    for p in package.split(' ') {
        cargo.args(["-p", p]);
    }
    if !features.is_empty() {
        cargo.args(["--features", features]);
    }
    let out = cargo.output().expect("cargo tree");
    assert!(out.status.success(), "cargo tree -p {package}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf-8").lines().filter_map(|l| l.split_whitespace().next()).map(str::to_string).collect()
}

#[test]
fn every_credited_crate_ships() {
    // Each tree resolved side by side: cargo spends its time reading the workspace for each one.
    let trees: Vec<_> = std::thread::scope(|s| {
        let reading: Vec<_> = BUILDS.map(|(_, package, target, features)| s.spawn(move || tree(package, target, features))).into();
        // The web's rhythm model is a module of its own beside the player.
        let rhythm = tree("nori-web-rhythm", "wasm32-unknown-unknown", "");
        let mut trees: Vec<_> = reading.into_iter().map(|t| t.join().unwrap()).collect();
        trees[1].extend(rhythm);
        trees
    });
    for ((client, package, _, _), tree) in BUILDS.into_iter().zip(trees) {
        let missing: Vec<String> = credited_crates(client)
            .into_iter()
            .flat_map(|(name, crates)| crates.iter().filter(|c| !c.split('|').any(|c| tree.contains(c))).map(move |c| format!("{name}: {c}")))
            .collect();
        assert!(missing.is_empty(), "{client:?} credits crates {package} doesn't link: {missing:?}");
    }
}
