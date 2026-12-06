//! Covers kept for downloads, apart from the disk cache: its limit never evicts them, and a platform
//! clearing its cache leaves them. One directory per owner (a profile), one file per [`Key`].

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::disk::Key;

pub struct KeptCovers {
    dir: PathBuf,
    writes: AtomicU64,
}

impl KeptCovers {
    pub fn new(dir: impl Into<PathBuf>) -> KeptCovers {
        KeptCovers { dir: dir.into(), writes: AtomicU64::new(0) }
    }

    fn path(&self, owner: &str, key: Key) -> PathBuf {
        self.dir.join(owner_dir(owner)).join(key.name())
    }

    pub fn contains(&self, owner: &str, key: Key) -> bool {
        self.path(owner, key).is_file()
    }

    /// Reads cover `key`, kept by any owner, into `out`.
    pub fn read(&self, key: Key, out: &mut Vec<u8>) -> bool {
        let Ok(owners) = fs::read_dir(&self.dir) else { return false };
        owners.flatten().any(|owner| {
            out.clear();
            File::open(owner.path().join(key.name())).and_then(|mut f| f.read_to_end(out)).is_ok_and(|n| n > 0)
        })
    }

    pub fn put(&self, owner: &str, key: Key, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(owner, key);
        fs::create_dir_all(path.parent().expect("a file in an owner's directory"))?;
        let n = self.writes.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
        let written = File::create(&tmp).and_then(|mut f| f.write_all(bytes)).and_then(|_| fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    /// Deletes what `owner` keeps but `keys`, temp files left by a write cut short included.
    pub fn keep_only(&self, owner: &str, keys: &HashSet<Key>) {
        let Ok(files) = fs::read_dir(self.dir.join(owner_dir(owner))) else { return };
        for file in files.flatten() {
            let name = file.file_name();
            if !name.to_str().and_then(Key::parse).is_some_and(|key| keys.contains(&key)) {
                let _ = fs::remove_file(file.path());
            }
        }
    }
}

/// An owner's directory: its id hashed, as ids may hold any character.
fn owner_dir(owner: &str) -> String {
    Key::of_address(owner).name()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> Key {
        Key([n; 16])
    }

    #[test]
    fn each_owner_keeps_its_own_and_any_owners_cover_reads() {
        let d = nori_testdir::TempDir::new("covers-kept");
        let kept = KeptCovers::new(d.path());
        kept.put("p1", key(1), b"one").unwrap();
        kept.put("p1", key(2), b"two").unwrap();
        kept.put("p2", key(2), b"two").unwrap();
        let mut out = Vec::new();
        assert!(kept.read(key(1), &mut out));
        assert_eq!(out, b"one");
        assert!(!kept.read(key(3), &mut out));

        kept.keep_only("p1", &HashSet::from([key(2)]));
        assert!(!kept.contains("p1", key(1)));
        assert!(!kept.read(key(1), &mut out), "no one keeps it now");
        assert!(kept.contains("p1", key(2)));

        kept.keep_only("p1", &HashSet::new());
        assert!(kept.read(key(2), &mut out), "another owner's stays");
        assert!(kept.contains("p2", key(2)));
    }
}
