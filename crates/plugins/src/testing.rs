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
    fn asks_before_updates(&self) -> bool {
        false
    }
}

/// Has nori's DLNA caster search at `to` instead of SSDP's group: a test's renderer answers there.
pub fn dlna_search_at(plugins: &crate::Plugins, to: std::net::SocketAddr) {
    plugins.casters.search_at(to);
}

/// A sink the engine pumps into a socket as 16-bit little-endian samples, and the device's end of it.
pub fn socket_sink() -> (crate::Sink, std::net::TcpStream) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let device = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (socket, _) = l.accept().unwrap();
    (crate::Sink::to_socket(crate::sink::Encoding::Pcm16, socket, None, None), device)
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

/// The checkout the test runs in. Cargo and nextest run a test in its package's folder, named in
/// `CARGO_MANIFEST_DIR`; read at run time, the library holds no checkout's path.
fn checkout() -> PathBuf {
    let start = std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| std::env::current_dir().unwrap(), PathBuf::from);
    start.ancestors().find(|dir| dir.join("crates/plugins/fixture").is_dir()).expect("the test runs in nori's checkout").to_path_buf()
}

/// Root directory for cached test plugin builds and compiled artifacts, one for every checkout of this
/// user (`$XDG_CACHE_HOME`, else `~/.cache`), so a new worktree builds no fixture another already built:
/// each file is named by a digest of what it is made from. Without a home, the checkout's `target/`.
pub(crate) fn fixture_cache_root() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")));
    match cache {
        Some(cache) => cache.join("nori-tests/plugin-fixture"),
        None => checkout().join("target/plugin-fixture"),
    }
}

/// Digest of what the fixture's build reads: `features`, the toolchain and the variables Cargo builds
/// under, Cargo's configuration files, and the fixture's, SDK's and WIT's files. Files in the checkout
/// count by their path in it, so every worktree of one commit shares a digest.
fn fixture_hash(features: &str) -> String {
    let checkout = checkout();
    let mut inputs: Vec<(String, PathBuf)> = ["crates/plugins/fixture", "crates/plugin-sdk", "wit"].into_iter().map(|p| (p.to_string(), checkout.join(p))).collect();
    // A configuration in the checkout by its place in it, so every checkout of the same files shares a digest.
    let workspace = std::fs::canonicalize(&checkout).unwrap_or_else(|_| checkout.clone());
    inputs.extend(cargo_configs().into_iter().map(|p| (p.strip_prefix(&workspace).or_else(|_| p.strip_prefix(&checkout)).unwrap_or(&p).display().to_string(), p)));
    tree_digest(format!("{features}\0{}", build_context()).as_bytes(), &inputs)
}

/// The configuration files Cargo reads when started here: `.cargo/config.toml` (or the older
/// `.cargo/config`) in this directory and each above it, and in Cargo's home.
fn cargo_configs() -> Vec<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")));
    let dirs = cwd.ancestors().map(|d| d.join(".cargo")).chain(home);
    dirs.flat_map(|d| [d.join("config.toml"), d.join("config")]).filter(|p| p.is_file()).collect()
}

/// The toolchain the fixture builds with (`cargo -V`, and `rustc -vV` found as Cargo finds it) and the
/// variables that change how Cargo builds it; read once per process.
fn build_context() -> &'static str {
    static CONTEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CONTEXT.get_or_init(|| {
        let said = |cmd: &mut Command| cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let mut vars: Vec<String> = std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .filter(|(k, _)| ["RUSTC", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"].contains(&k.as_str()) || ["CARGO_BUILD_", "CARGO_PROFILE_", "CARGO_TARGET_WASM32_WASIP2_", "CARGO_UNSTABLE_"].iter().any(|p| k.starts_with(p)))
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        vars.sort();
        format!("{}\0{}\0{}", said(Command::new(env!("CARGO")).arg("-V")), said(Command::new(rustc).arg("-vV")), vars.join("\0"))
    })
}

/// Digest of `seed` and every file under `inputs` (each a directory or a file under a label), by its
/// labelled path and contents.
fn tree_digest(seed: &[u8], inputs: &[(String, PathBuf)]) -> String {
    use sha2::{Digest, Sha256};

    fn walk(path: &Path, name: String, files: &mut Vec<(String, PathBuf)>) {
        if path.is_file() {
            files.push((name, path.to_path_buf()));
            return;
        }
        let Ok(entries) = std::fs::read_dir(path) else { return };
        for entry in entries.flatten() {
            walk(&entry.path(), format!("{name}/{}", entry.file_name().to_string_lossy()), files);
        }
    }

    let mut files = Vec::new();
    for (label, path) in inputs {
        walk(path, label.clone(), &mut files);
    }
    files.sort();
    let mut hasher = Sha256::new();
    hasher.update(seed);
    for (name, path) in files {
        hasher.update([0]);
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(std::fs::read(&path).unwrap_or_default());
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The test plugin built with `features`, in a plugin folder of its own.
pub fn fixture(features: &str) -> PathBuf {
    static MADE: AtomicU32 = AtomicU32::new(0);
    let here = checkout().join("crates/plugins/fixture");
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
    // A previous run with the same PID may have left extra package files here.
    let folder = checkout().join("target/plugin-fixture/out").join(format!("{tag}-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    if folder.exists() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
    std::fs::create_dir_all(folder.join("strings")).unwrap();
    std::fs::copy(&cached, folder.join("plugin.wasm")).unwrap();
    std::fs::copy(here.join("strings/en.toml"), folder.join("strings/en.toml")).unwrap();
    folder
}

/// The test plugin as nori 0.8 built it, for plugin API 3 (tests/data/test-api3.noriplugin): fixture/ at
/// d9ac50703, built with `--release --target wasm32-wasip2` and `profile.release` opt-level "z", strip,
/// LTO and one codegen unit, so it stays small. Its exports are the `@3.0.0` interfaces; it can't run here.
pub fn older_api_package() -> PathBuf {
    checkout().join("crates/plugins/tests/data/test-api3.noriplugin")
}

/// API 10 fixture built at 5b63b7e00 with the release profile and opt-level "z" for wasm32-wasip2.
/// It predates the optional account export and travel settings.
pub fn before_account_export() -> PathBuf {
    checkout().join("crates/plugins/tests/data/test-api10.noriplugin")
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

/// A platform's USB over TCP to a program that simulates a device, for trying a plugin without one. Each
/// call is a line, answered by a line:
///
/// - `attached 1209:0001:3 ...`: `<id> <vendor:product:interface> <name>` when it is one of those, else `none`
/// - `open <id>`, `send <hex>`, `close`: `ok`, else why not
/// - `receive <ms>`: the report in hex, else `none`
pub struct SocketUsb {
    at: String,
    link: std::sync::Mutex<Option<std::io::BufReader<std::net::TcpStream>>>,
}

impl SocketUsb {
    /// The device listening at `at` (`127.0.0.1:7070`), looked for at each call while it doesn't answer.
    pub fn new(at: String) -> SocketUsb {
        SocketUsb { at, link: Default::default() }
    }

    fn told(&self, line: String) -> Option<String> {
        use std::io::{BufRead, Write};
        let mut held = self.link.lock().unwrap();
        if held.is_none() {
            *held = std::net::TcpStream::connect(&self.at).ok().map(std::io::BufReader::new);
        }
        let link = held.as_mut()?;
        let mut answer = String::new();
        let sent = link.get_mut().write_all(format!("{line}\n").as_bytes());
        if sent.is_err() || link.read_line(&mut answer).unwrap_or(0) == 0 {
            *held = None;
            return None;
        }
        Some(answer.trim_end().to_string())
    }

    fn done(&self, line: String) -> Result<(), crate::UsbFailure> {
        match self.told(line) {
            Some(a) if a == "ok" => Ok(()),
            Some(detail) => Err(crate::UsbFailure::Failed { detail }),
            None => Err(crate::UsbFailure::NotFound),
        }
    }
}

impl crate::UsbHid for SocketUsb {
    fn attached(&self, models: Vec<crate::UsbModel>) -> Result<Vec<crate::UsbDevice>, crate::UsbFailure> {
        let key = |m: &crate::UsbModel| format!("{:04x}:{:04x}:{}", m.vendor, m.product, m.interface);
        let answer = self.told(format!("attached {}", models.iter().map(key).collect::<Vec<_>>().join(" "))).unwrap_or_default();
        let mut said = answer.splitn(3, ' ');
        let (Some(id), Some(model), Some(name)) = (said.next(), said.next(), said.next()) else { return Ok(Vec::new()) };
        Ok(models.iter().find(|m| key(m) == model).map(|m| crate::UsbDevice { id: id.into(), model: *m, name: name.into() }).into_iter().collect())
    }
    fn allowed(&self, _: String) -> Result<(), crate::UsbFailure> {
        Ok(())
    }
    fn ask(&self, _: String) -> Result<(), crate::UsbFailure> {
        Ok(())
    }
    fn open(&self, device: String, _: crate::UsbModel) -> Result<(), crate::UsbFailure> {
        self.done(format!("open {device}"))
    }
    fn send(&self, report: Vec<u8>) -> Result<(), crate::UsbFailure> {
        self.done(format!("send {}", report.iter().map(|b| format!("{b:02x}")).collect::<String>()))
    }
    fn receive(&self, timeout_ms: u32) -> Result<Vec<u8>, crate::UsbFailure> {
        let hex = self.told(format!("receive {timeout_ms}")).ok_or(crate::UsbFailure::NotFound)?;
        let byte = |i: usize| hex.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok());
        (0..hex.len()).step_by(2).map(byte).collect::<Option<Vec<_>>>().filter(|r| !r.is_empty()).ok_or(crate::UsbFailure::Timeout)
    }
    fn get_report(&self, _: bool, _: u8, _: u16) -> Result<Vec<u8>, crate::UsbFailure> {
        Err(crate::UsbFailure::Unsupported)
    }
    fn let_go(&self) {
        let _ = self.done("close".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renamed_file_or_changed_config_changes_the_digest() {
        let dir = nori_testdir::TempDir::new("fixture-digest");
        let src = dir.join("fixture/src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("unlinked.rs"), "pub fn f() {}").unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "").unwrap();
        let digest = || tree_digest(b"", &[("fixture".into(), dir.join("fixture")), ("config".into(), config.clone())]);
        let first = digest();
        std::fs::rename(src.join("unlinked.rs"), src.join("unlinked2.rs")).unwrap();
        let renamed = digest();
        std::fs::write(&config, "[target.wasm32-wasip2]\nrustflags = [\"-Cbad\"]\n").unwrap();
        assert!(first != renamed && renamed != digest(), "{first} {renamed}");
    }
}
