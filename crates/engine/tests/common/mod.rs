//! What the engine tests share: the virtual clock (`nori_engine::testing`), songs, servers and waits.

#![allow(dead_code, unused_imports)]

pub mod card;
pub mod planned;
pub mod reference;

use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

pub use nori_engine::testing::{Delivery, Device, Hang, Stepper, Virtual};

/// An engine stopped when dropped.
pub struct Running(pub nori_engine::Engine);

impl std::ops::Deref for Running {
    type Target = nori_engine::Engine;

    fn deref(&self) -> &nori_engine::Engine {
        &self.0
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// A server's answer held until the test opens the gate.
#[derive(Default)]
pub struct Gate(Mutex<bool>, Condvar);

impl Gate {
    pub fn open(&self) {
        *self.0.lock() = true;
        self.1.notify_all();
    }

    pub fn wait(&self) {
        let mut open = self.0.lock();
        while !*open {
            self.1.wait(&mut open);
        }
    }

    /// Holds a server's thread until the gate opens or the test ends, `clock` moving meanwhile.
    pub fn hold(self: &Arc<Self>, clock: &Virtual) {
        let gate = self.clone();
        drop(clock.hang_while(move || !*gate.0.lock(), std::time::Duration::MAX));
    }
}

pub use nori_engine::testing::{wav, wav_bits, sine};

thread_local! {
    // Platform factories are function pointers. The file decodes run on the calling test's thread.
    pub static PLATFORM_DRAINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f` over every item, on up to four threads.
pub fn par_each<T: Sync>(items: &[T], f: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = items.len().min(4);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    f(item);
                }
            });
        }
    });
}

/// Forty seconds of a 120 bpm click over a quiet tone at `hz`, stereo 16-bit at 44.1 kHz.
pub fn beat(hz: f64) -> Vec<i16> {
    beat_at(hz, 44_100, 40)
}

// For tests of when a song is fetched or measured, use the shortest recording
// the core stores, at the analysis and beat model's native rate.
pub const MEASUREMENT_SECONDS: u32 = 30;

pub fn measurement_wav(hz: f64) -> Vec<u8> {
    const RATE: u32 = 22_050;
    wav(RATE, &beat_at(hz, RATE, MEASUREMENT_SECONDS))
}

fn beat_at(hz: f64, rate: u32, seconds: u32) -> Vec<i16> {
    let rate = rate as usize;
    (0..rate * seconds as usize).flat_map(|i| {
        let in_beat = i % (rate / 2);
        let click = if in_beat < 2000 { (1.0 - in_beat as f64 / 2000.0) * 0.8 } else { 0.0 };
        let tone = (i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() * 0.1;
        let v = (((click * ((i * 7919) % 97) as f64 / 97.0) + tone) * 32767.0) as i16;
        [v, v]
    }).collect()
}

/// Whether ffmpeg is installed; says so when not (tests that need encoded songs pass without it).
pub fn ffmpeg() -> bool {
    ffmpeg_version().is_some()
}

/// The installed ffmpeg's `-version` output, cached once per process; None when ffmpeg is absent.
fn ffmpeg_version() -> Option<&'static str> {
    static VER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VER.get_or_init(|| {
        let out = match std::process::Command::new("ffmpeg").arg("-version").output() {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("ffmpeg is not installed: skipped");
                return None;
            }
            Err(e) => panic!("could not run ffmpeg: {e}"),
        };
        assert!(out.status.success(), "ffmpeg -version failed: {out:?}");
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .as_deref()
}

/// 128-bit content digest (two independent FNV-1a passes) for test fixture cache keys.
fn fixture_digest(parts: &[&[u8]]) -> String {
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    let mut h2 = 0x1000_0000_01b3_c0deu64;
    for part in parts {
        for &b in *part {
            h1 = (h1 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
            h2 = (h2.rotate_left(7) ^ b as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        h1 = (h1 ^ 0xff).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2 ^ 0xff).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    format!("{h1:016x}{h2:016x}")
}

/// The arguments `ffmpeg_cached` gives ffmpeg before the caller's.
const FFMPEG_ARGS: [&str; 4] = ["-hide_banner", "-loglevel", "error", "-y"];

/// The cache key of what `ffmpeg_cached` makes with the ffmpeg whose `-version` output is `version`: the
/// whole of it, as the build's configuration and libraries decide the bytes as much as its release does.
pub fn fixture_key(version: &str, ext: &str, input_args: &[&str], input: Option<&[u8]>, out_args: &[&str]) -> String {
    let mut parts: Vec<&[u8]> = vec![version.as_bytes(), ext.as_bytes()];
    parts.extend(FFMPEG_ARGS.iter().chain(input_args).map(|s| s.as_bytes()));
    parts.push(b"--");
    parts.extend(out_args.iter().map(|s| s.as_bytes()));
    if let Some(bytes) = input {
        parts.push(b"--in--");
        parts.push(bytes);
    }
    fixture_digest(&parts)
}

/// Where the output with this cache key is kept, shared across nextest processes; its directory is made.
fn kept_at(key: &str, ext: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../target/test-fixtures/ffmpeg");
    let _ = std::fs::create_dir_all(&dir);
    if ext.is_empty() { dir.join(key) } else { dir.join(format!("{key}.{ext}")) }
}

/// Disk-cached deterministic ffmpeg output under `target/test-fixtures/ffmpeg/`, shared across nextest
/// processes. `input` is optional raw input bytes written to a temp file passed after `input_args`.
pub fn ffmpeg_cached(ext: &str, input_args: &[&str], input: Option<&[u8]>, out_args: &[&str]) -> Option<Vec<u8>> {
    let path = kept_at(&fixture_key(ffmpeg_version()?, ext, input_args, input, out_args), ext);
    if let Ok(bytes) = std::fs::read(&path) {
        return Some(bytes);
    }
    let tmp = nori_testdir::TempDir::new("ffmpeg-cache");
    let out = if ext.is_empty() { tmp.join("out") } else { tmp.join(format!("out.{ext}")) };
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args(FFMPEG_ARGS).args(input_args);
    if let Some(bytes) = input {
        let raw = tmp.join("in.raw");
        std::fs::write(&raw, bytes).unwrap();
        cmd.arg(&raw);
    }
    let ok = cmd.args(out_args).arg(&out).status().is_ok_and(|s| s.success());
    if !ok {
        return None;
    }
    let bytes = std::fs::read(&out).unwrap();
    publish(&path, &bytes);
    Some(bytes)
}

/// The files ffmpeg writes by name when run with `args` in an empty directory, kept as [`ffmpeg_cached`]'s one.
pub fn ffmpeg_files_cached(args: &[&str]) -> Option<std::collections::HashMap<String, Vec<u8>>> {
    let path = kept_at(&fixture_key(ffmpeg_version()?, "files", &[], None, args), "files");
    // Each file as the length of its name, its own length, its name and its bytes.
    if let Ok(kept) = std::fs::read(&path) {
        let mut rest = &kept[..];
        let mut files = std::collections::HashMap::new();
        while let Some((lens, after)) = rest.split_first_chunk::<16>() {
            let [name, len] = [0, 8].map(|at| u64::from_le_bytes(lens[at..at + 8].try_into().unwrap()) as usize);
            files.insert(String::from_utf8(after[..name].to_vec()).unwrap(), after[name..name + len].to_vec());
            rest = &after[name + len..];
        }
        return Some(files);
    }
    let dir = nori_testdir::TempDir::new("ffmpeg-files");
    if !std::process::Command::new("ffmpeg").current_dir(&*dir).args(FFMPEG_ARGS).args(args).status().is_ok_and(|s| s.success()) {
        return None;
    }
    let files: std::collections::HashMap<String, Vec<u8>> =
        std::fs::read_dir(&*dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), std::fs::read(f.path()).unwrap())).collect();
    let mut kept = Vec::new();
    for (name, bytes) in &files {
        kept.extend([name.len() as u64, bytes.len() as u64].map(u64::to_le_bytes).concat());
        kept.extend(name.as_bytes());
        kept.extend(bytes);
    }
    publish(&path, &kept);
    Some(files)
}

/// `bytes` written to a file of their own beside `path` and moved there, so a reader finds all of them
/// or none, whichever thread or process writes it too.
pub fn publish(path: &std::path::Path, bytes: &[u8]) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}-{}.part", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    if std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path)).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// A core transport that answers every API call with a 500, noting what it was asked: resolving songs
/// needs none.
#[cfg(feature = "core")]
#[derive(Default)]
pub struct NoApi {
    pub metered: std::sync::atomic::AtomicBool,
    pub offline: std::sync::atomic::AtomicBool,
    pub asked: Mutex<Vec<String>>,
}

#[cfg(feature = "core")]
#[async_trait::async_trait]
impl nori_core::transport::Transport for NoApi {
    async fn get(&self, url: String, _timeout_ms: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        self.asked.lock().push(url);
        Ok(nori_core::transport::TransportResponse { status: 500, body: Vec::new(), headers: Vec::new() })
    }

    async fn send(&self, request: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
        self.get(request.url, request.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        if self.offline.load(std::sync::atomic::Ordering::Relaxed) {
            nori_core::transport::Network::Offline
        } else if self.metered.load(std::sync::atomic::Ordering::Relaxed) {
            nori_core::transport::Network::Metered
        } else {
            nori_core::transport::Network::Unmetered
        }
    }
}

/// A count of events a test waits on.
#[derive(Default)]
pub struct Signal(Mutex<u64>, Condvar);

impl Signal {
    pub fn bump(&self) {
        *self.0.lock() += 1;
        self.1.notify_all();
    }

    /// Waits until `n` events came.
    pub fn reach(&self, n: u64) {
        self.until(|seen| seen >= n);
    }

    /// Waits until `done` holds, looked at again after each event; `done` gets the count.
    pub fn until(&self, mut done: impl FnMut(u64) -> bool) {
        let mut c = self.0.lock();
        while !done(*c) {
            self.1.wait(&mut c);
        }
    }
}

/// Blocks until `store` fetches nothing ahead and `analyses` and `measurer` measure nothing: on a device
/// that work finishes long before the next song, but a test's clock would overtake it.
#[cfg(feature = "core")]
pub fn settle(store: &nori_engine::Store, analyses: &nori_engine::core::Analyses, measurer: &nori_engine::core::Measurer) {
    while store.fetching_ahead() || analyses.measuring_as_they_come() || measurer.busy() {
        store.wait_ahead();
        analyses.wait_arrivals();
        measurer.wait();
    }
}

/// A core of the test's own in `dir`: its settings opened (and changed by `prefs`), its queue, and a
/// client for it that answers no API call.
#[cfg(feature = "core")]
pub fn own_core(dir: &std::path::Path, prefs: impl FnOnce(&mut nori_core::settings::StoredPrefs)) -> (Arc<nori_core::Core>, Arc<nori_core::client::Client>) {
    let settings = Arc::new(nori_core::settings_store::Settings::default());
    let mut p = settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
    prefs(&mut p);
    settings.put(p);
    let session = Arc::new(nori_core::queue::Session::new(settings));
    let core = nori_core::Core::new(dir.join("nori.db").to_string_lossy().into_owned(), "test".into(), session).unwrap();
    core.configure(nori_core::ServerConfig { url: "http://music.test".into(), user: "u".into(), password: "p".into(), api_key: None, legacy_auth: false }).unwrap();
    let client = nori_core::client::Client::new(core.clone(), Arc::new(NoApi::default()), Default::default());
    client.set_profile(nori_core::client::NetProfile { url: "http://music.test".into(), ..Default::default() });
    (core, client)
}

