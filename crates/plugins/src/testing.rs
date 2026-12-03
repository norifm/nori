//! For tests in nori's crates: the test plugin (fixture/), built to wasm and laid out as a plugin
//! folder to install. It has a lifecycle that overrides `playback.speed` and fetches over HTTP, a
//! sound stage whose gain grows each block (its state), and a provider with nori's own answers (a
//! profile with no Subsonic server); with `headphones`, device control instead (fixture/src/headphones.rs).
//! Needs `rustup target add wasm32-wasip2`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// The test plugin's id.
pub const FIXTURE: &str = "fm.nori.test";
/// Its id built with the `second` feature.
pub const SECOND: &str = "fm.nori.test.second";

/// A client of the plugin host that ignores what it is told.
pub struct Quiet;

impl crate::Client for Quiet {
    fn layer_changed(&self, _: u32) {}
    fn devices_changed(&self) {}
    fn status(&self, _: String, _: String, _: String, _: Vec<String>) {}
    fn shown(&self, _: String, _: String, _: bool, _: bool) {}
    fn notice(&self, _: String, _: bool, _: String, _: Vec<String>) {}
    fn browse(&self, _: String, _: bool) {}
    fn multicast(&self, _: bool) {}
    fn streaming(&self, _: bool) {}
    fn pressed(&self, _: nori_model::deciders::Press) {}
    fn cast(&self, _: Option<crate::Cast>) {}
    fn control(&self, _: crate::Control) {}
    fn sign_in(&self, _: String, _: String, _: String) -> bool {
        false
    }
    fn wake(&self, _: Vec<crate::WakeEvent>) {}
    fn commands(&self, _: Vec<crate::Command>) {}
    fn watch_screen(&self, _: bool) {}
    fn asset(&self, _: String, _: String, _: crate::AssetState) {}
    fn buttons_changed(&self) {}
    fn last_exit(&self) -> crate::LastExit {
        crate::LastExit::Unknown
    }
}

/// Marks `plugins` as calling plugin `id` from now on, as when nori stops in one of its calls.
pub fn stop_in_a_call(plugins: &crate::Plugins, id: &str) {
    plugins.marks.mark(id, crate::safe::Caller::Worker).set(crate::safe::CALLING, 1);
}

/// Waits for the run before over plugins folder `dir` to let its marks go: its threads end after it.
pub fn marks_released(dir: &Path) {
    if let Ok(file) = std::fs::File::open(dir.join("safe")) {
        file.lock().unwrap();
    }
}

/// Root directory for cached test plugin builds and compiled artifacts.
pub(crate) fn fixture_cache_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/plugin-fixture")
}

/// Content hash of the fixture, SDK, and WIT inputs plus `features`.
fn fixture_hash(features: &str) -> String {
    use sha2::{Digest, Sha256};

    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, files);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in [root.join("fixture"), root.join("../plugin-sdk"), root.join("../../wit")] {
        walk(&dir, &mut files);
    }
    files.sort();
    let mut hasher = Sha256::new();
    hasher.update(features.as_bytes());
    hasher.update([0]);
    for path in files {
        if let Ok(rel) = path.strip_prefix(root.join("../..")) {
            hasher.update(rel.to_string_lossy().as_bytes());
        }
        hasher.update([0]);
        if let Ok(bytes) = std::fs::read(&path) {
            hasher.update(&bytes);
        }
        hasher.update([0]);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The test plugin built with `features`, in a plugin folder of its own.
pub fn fixture(features: &str) -> PathBuf {
    static MADE: AtomicU32 = AtomicU32::new(0);
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixture");
    let root = fixture_cache_root();
    let tag = if features.is_empty() { "plain".to_string() } else { features.replace([',', ' ', '/'], "_") };
    let hash = fixture_hash(features);
    let cached = root.join("wasm").join(format!("{tag}-{hash}.wasm"));
    if !cached.is_file() {
        // Share one Cargo target dir across feature sets so nori-plugin-sdk and wit-bindgen build once.
        let build = root.join("build");
        std::fs::create_dir_all(root.join("wasm")).unwrap();
        std::fs::create_dir_all(&build).unwrap();
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(root.join("build.lock")).unwrap();
        lock.lock().unwrap();
        if !cached.is_file() {
            let status = Command::new(env!("CARGO"))
                .args(["build", "-q", "--release", "--target", "wasm32-wasip2", "--features", features, "--manifest-path"])
                .arg(here.join("Cargo.toml"))
                .env("CARGO_TARGET_DIR", &build)
                .status()
                .expect("cargo runs");
            assert!(status.success(), "the fixture builds (rustup target add wasm32-wasip2)");
            let built = build.join("wasm32-wasip2/release/nori_test_plugin.wasm");
            let part = cached.with_extension(format!("{}.part", std::process::id()));
            std::fs::copy(&built, &part).unwrap();
            std::fs::rename(&part, &cached).unwrap();
        }
    }
    // One folder per call: tests side by side don't overwrite each other's files.
    let folder = root.join("out").join(format!("{tag}-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(folder.join("strings")).unwrap();
    std::fs::copy(&cached, folder.join("plugin.wasm")).unwrap();
    std::fs::copy(here.join("strings/en.toml"), folder.join("strings/en.toml")).unwrap();
    folder
}

/// The test plugin as nori 0.8 built it, for plugin API 3 (tests/data/test-api3.noriplugin): fixture/ at
/// d9ac50703, built with `--release --target wasm32-wasip2` and `profile.release` opt-level "z", strip,
/// LTO and one codegen unit, so it stays small. Its exports are the `@3.0.0` interfaces; it can't run here.
pub fn older_api_package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/test-api3.noriplugin")
}

/// Lays out [`older_api_package`] under plugins folder `dir` as an older nori left it installed: on, from
/// `repo`, held or not, with a key in its store. Installing refuses it here, so it is written as is.
pub fn installed_by_an_older_nori(dir: &Path, repo: Option<&str>, held: bool) {
    let folder = dir.join(FIXTURE);
    std::fs::create_dir_all(folder.join("strings")).unwrap();
    let files = crate::package::files(&older_api_package()).unwrap();
    for (name, bytes) in &files {
        std::fs::write(folder.join(name), bytes).unwrap();
    }
    let wasm = &files.iter().find(|(n, _)| n == "plugin.wasm").unwrap().1;
    std::fs::write(folder.join(crate::package::MANIFEST), nori_plugin_index::section::custom_section(wasm, "nori:plugin").unwrap()).unwrap();
    crate::store::Store::new(&folder).set("kept", b"yes");
    let entry = crate::IndexEntry { id: FIXTURE.into(), enabled: true, repo: repo.map(Into::into), held, key: None, crashed: false };
    let index = crate::Index { plugin: vec![entry], repos: crate::AddedRepos { repos: repo.into_iter().map(Into::into).collect(), ..Default::default() }, checked_ms: 0 };
    std::fs::write(dir.join("index.json"), serde_json::to_vec(&index).unwrap()).unwrap();
}

/// The test plugin built with `features`, as a `.noriplugin`.
pub fn package(features: &str) -> Vec<u8> {
    use std::io::Write;
    let folder = fixture(features);
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["plugin.wasm", "strings/en.toml"] {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&std::fs::read(folder.join(name)).unwrap()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// A repo whose index is at `index` (under https://own.example/), offering the test plugin built now as
/// `version`, for this API: each URL it answers, with its body.
pub fn repo_offering(index: &str, version: &str) -> Vec<(String, Vec<u8>)> {
    use sha2::Digest;
    let pkg = package("");
    let sha: String = sha2::Sha256::digest(&pkg).iter().map(|b| format!("{b:02x}")).collect();
    let listed = format!(r#"{{"plugins": [{{"id": "{FIXTURE}", "name": "Test", "versions": [{{"version": "{version}", "api": {}, "url": "t.noriplugin", "sha256": "{sha}"}}]}}]}}"#, crate::API);
    vec![(index.to_string(), listed.into_bytes()), (nori_plugin_index::resolved(index, "t.noriplugin"), pkg)]
}

/// Poisons `plugins`' map of instances, as a panic while starting one does.
pub fn poison_workers(plugins: &crate::Plugins) {
    let workers = plugins.workers.clone();
    let _ = std::thread::spawn(move || {
        let _held = workers.lock();
        panic!("a worker's start panicked");
    })
    .join();
}
