//! A plugin's own store: small values by key, one file each in its folder, capped in all.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The most a plugin's store holds, bytes.
pub const STORE_CAP: u64 = 1 << 20;

pub struct Store {
    dir: PathBuf,
    lock: PathBuf,
}

const STAGED_VALUE: &str = ".value";

/// A key as a file name: hex, so any key is one.
fn file(key: &str) -> String {
    key.bytes().map(|b| format!("{b:02x}")).collect()
}

fn key(file: &str) -> Option<String> {
    let bytes: Option<Vec<u8>> = (0..file.len()).step_by(2).map(|i| u8::from_str_radix(file.get(i..i + 2)?, 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

impl Store {
    pub fn new(folder: &Path) -> Store {
        let id = folder.file_name().expect("a plugin folder").to_string_lossy();
        Store { dir: folder.join("store"), lock: folder.with_file_name(format!(".{id}.store.lock")) }
    }

    /// The lock lives beside the plugin folder, which install and uninstall can replace or remove.
    pub(crate) fn lock(&self) -> io::Result<File> {
        let file = File::options().read(true).write(true).create(true).truncate(false).open(&self.lock)?;
        file.lock()?;
        Ok(file)
    }

    pub fn get(&self, k: &str) -> Option<Vec<u8>> {
        let _lock = self.lock().ok()?;
        fs::read(self.dir.join(file(k))).ok()
    }

    /// False when it would take the store over [`STORE_CAP`], or can't be written.
    pub fn set(&self, k: &str, value: &[u8]) -> bool {
        let Ok(_lock) = self.lock() else { return false };
        let name = file(k);
        let Ok(bytes) = self.size_except(&name) else { return false };
        bytes + value.len() as u64 <= STORE_CAP && self.write(&name, value).is_ok()
    }

    pub fn remove(&self, k: &str) {
        let Ok(_lock) = self.lock() else { return };
        let _ = fs::remove_file(self.dir.join(file(k)));
    }

    pub fn keys(&self, prefix: &str) -> Vec<String> {
        let Ok(_lock) = self.lock() else { return Vec::new() };
        self.keys_locked(prefix)
    }

    fn keys_locked(&self, prefix: &str) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut keys: Vec<String> = entries.filter_map(|e| key(e.ok()?.file_name().to_str()?)).filter(|k| k.starts_with(prefix)).collect();
        keys.sort();
        keys
    }

    /// A snapshot of the keys and their values, taken together.
    pub fn values(&self, prefix: &str) -> BTreeMap<String, Vec<u8>> {
        let Ok(_lock) = self.lock() else { return BTreeMap::new() };
        self.keys_locked(prefix).into_iter().filter_map(|k| fs::read(self.dir.join(file(&k))).ok().map(|value| (k, value))).collect()
    }

    /// Replaces the store as one operation for concurrent readers and writers.
    pub fn replace(&self, values: &BTreeMap<String, Vec<u8>>) {
        let Ok(_lock) = self.lock() else { return };
        match fs::remove_dir_all(&self.dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return,
        }
        let mut bytes = 0;
        for (k, value) in values {
            let len = value.len() as u64;
            if bytes + len <= STORE_CAP && self.write(&file(k), value).is_ok() {
                bytes += len;
            }
        }
    }

    fn size_except(&self, name: &str) -> io::Result<u64> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut bytes = 0;
        for entry in entries {
            let entry = entry?;
            let file = entry.file_name();
            if file != name && file != STAGED_VALUE {
                bytes += entry.metadata()?.len();
            }
        }
        Ok(bytes)
    }

    fn write(&self, name: &str, value: &[u8]) -> io::Result<()> {
        match fs::create_dir(&self.dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let staged = self.dir.join(STAGED_VALUE);
        fs::write(&staged, value).and_then(|()| fs::rename(&staged, self.dir.join(name))).inspect_err(|_| {
            let _ = fs::remove_file(&staged);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn keeps_values_by_key_within_its_cap() {
        let dir = nori_testdir::TempDir::new("plugin-store");
        let path = dir.join("plugin");
        fs::create_dir(&path).unwrap();
        let s = Store::new(&path);
        assert_eq!(s.get("a/b"), None);
        assert!(s.set("a/b", b"one"));
        assert!(s.set("a/c", b"two"));
        assert!(s.set("z", b"three"));
        assert_eq!(s.get("a/b").as_deref(), Some(&b"one"[..]));
        assert_eq!(s.keys("a/"), vec!["a/b".to_string(), "a/c".to_string()]);
        s.remove("a/b");
        assert_eq!(s.keys("a/"), vec!["a/c".to_string()]);
        assert!(!s.set("big", &vec![0; STORE_CAP as usize]), "over the cap");
        assert!(s.set("z", &vec![0; (STORE_CAP - 3) as usize]), "a value replaced counts once");
    }

    #[test]
    fn concurrent_reads_see_whole_values() {
        let dir = nori_testdir::TempDir::new("plugin-store");
        let path = dir.join("plugin");
        fs::create_dir(&path).unwrap();
        let first = vec![1; 64 * 1024];
        let second = vec![2; 128 * 1024];
        let s = Store::new(&path);
        assert!(s.set("key", &first));
        let start = Barrier::new(3);
        std::thread::scope(|scope| {
            for value in [&first, &second] {
                let writer = Store::new(&path);
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..128 {
                        assert!(writer.set("key", value));
                    }
                });
            }
            start.wait();
            for _ in 0..128 {
                let value = s.get("key").unwrap();
                assert!(value == first || value == second, "read {} bytes", value.len());
            }
        });
    }

    #[test]
    fn concurrent_writes_share_the_cap() {
        let dir = nori_testdir::TempDir::new("plugin-store");
        let path = dir.join("plugin");
        fs::create_dir(&path).unwrap();
        let s = Store::new(&path);
        let other = Store::new(&path);
        let value = vec![1; STORE_CAP as usize];
        for _ in 0..16 {
            let start = Barrier::new(2);
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    start.wait();
                    other.set("first", &value)
                });
                start.wait();
                let second = s.set("second", &value);
                assert_ne!(worker.join().unwrap(), second);
            });
            assert_eq!(s.keys("").len(), 1);
            s.remove("first");
            s.remove("second");
        }
    }

    #[test]
    fn snapshots_see_whole_replacements() {
        let dir = nori_testdir::TempDir::new("plugin-store");
        let path = dir.join("plugin");
        fs::create_dir(&path).unwrap();
        let s = Store::new(&path);
        let other = Store::new(&path);
        let first = BTreeMap::from([("a".into(), vec![1]), ("b".into(), vec![1])]);
        let second = BTreeMap::from([("b".into(), vec![2]), ("c".into(), vec![2])]);
        s.replace(&first);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for values in [&second, &first].into_iter().cycle().take(128) {
                    other.replace(values);
                }
            });
            start.wait();
            for _ in 0..128 {
                let values = s.values("");
                assert!(values == first || values == second, "{values:?}");
            }
        });
    }
}
