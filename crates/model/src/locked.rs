//! A file this process locked.

use std::fs::File;

/// A file this process locked. Dropped, it unlocks, which frees it at once: a process spawned meanwhile
/// holds a copy of the descriptor until its exec closes it, and a lock otherwise lasts while any copy is
/// open.
pub struct Locked(pub File);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_it_frees_the_file_though_a_spawned_process_shares_it() {
        let dir = nori_testdir::TempDir::new("locked");
        let open = || File::options().create(true).truncate(false).write(true).open(dir.join("lock")).unwrap();
        let file = open();
        file.lock().unwrap();
        let locked = Locked(file);
        let spawned = locked.0.try_clone().unwrap();
        drop(locked);
        assert!(open().try_lock().is_ok(), "free once dropped");
        drop(spawned);
    }
}
