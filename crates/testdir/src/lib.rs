//! `TempDir`: a unique test directory under the temp directory, removed on drop (also on panic).
//! `STUCK`: how long a test waits for what must happen.
//! `count_allocations!`: a test binary's allocator counting allocations per thread.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a test waits for something that must happen before it calls the code stuck. Only a deadlock
/// runs it out, never a slow or busy machine: it is no measure of speed, and nothing in a test may
/// depend on a shorter real-time wait.
pub const STUCK: Duration = Duration::from_secs(120);

/// A directory removed with its contents when dropped.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    /// A new, empty directory named `nori-<prefix>-<pid>-<count>-<nanos>`.
    pub fn new(prefix: &str) -> TempDir {
        // Global: a per-process counter keeps names unique across threads.
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base().join(format!("nori-{prefix}-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("a test directory at {}: {e}", dir.display()));
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Where test directories go: the system's temp directory, but `/tmp` on macOS, whose per-user one is long
/// enough that a Unix socket a test makes in it runs past the 104 bytes macOS allows a socket's path.
fn base() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes the test binary's global allocator one that counts allocations per thread, and defines
/// `allocations(f)`: how many `f` made on the calling thread. A global allocator must be a static, so
/// each binary that counts invokes this once.
#[macro_export]
macro_rules! count_allocations {
    () => {
        struct Counting;

        ::std::thread_local! {
            static ALLOCS: ::std::cell::Cell<u64> = const { ::std::cell::Cell::new(0) };
            static LIVE: ::std::cell::Cell<i64> = const { ::std::cell::Cell::new(0) };
        }

        unsafe impl ::std::alloc::GlobalAlloc for Counting {
            unsafe fn alloc(&self, l: ::std::alloc::Layout) -> *mut u8 {
                let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = LIVE.try_with(|c| c.set(c.get() + l.size() as i64));
                unsafe { ::std::alloc::System.alloc(l) }
            }
            unsafe fn alloc_zeroed(&self, l: ::std::alloc::Layout) -> *mut u8 {
                let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = LIVE.try_with(|c| c.set(c.get() + l.size() as i64));
                unsafe { ::std::alloc::System.alloc_zeroed(l) }
            }
            unsafe fn realloc(&self, p: *mut u8, l: ::std::alloc::Layout, n: usize) -> *mut u8 {
                let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = LIVE.try_with(|c| c.set(c.get() + n as i64 - l.size() as i64));
                unsafe { ::std::alloc::System.realloc(p, l, n) }
            }
            unsafe fn dealloc(&self, p: *mut u8, l: ::std::alloc::Layout) {
                let _ = LIVE.try_with(|c| c.set(c.get() - l.size() as i64));
                unsafe { ::std::alloc::System.dealloc(p, l) }
            }
        }

        #[global_allocator]
        static GLOBAL: Counting = Counting;

        /// Allocations `f` made on this thread.
        fn allocations(f: impl FnOnce()) -> u64 {
            let before = ALLOCS.with(::std::cell::Cell::get);
            f();
            ALLOCS.with(::std::cell::Cell::get) - before
        }

        /// Bytes this thread allocated and has not freed; what another thread frees stays counted.
        #[allow(dead_code)]
        fn live_bytes() -> i64 {
            LIVE.with(::std::cell::Cell::get)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_and_removed_on_drop() {
        let (a, b) = (TempDir::new("testdir"), TempDir::new("testdir"));
        assert_ne!(a.path(), b.path());
        std::fs::write(a.join("f"), b"x").unwrap();
        let kept = a.to_path_buf();
        drop(a);
        assert!(!kept.exists(), "removed with what was in it");
        let inside = std::sync::Arc::new(std::sync::Mutex::new(None));
        let seen = inside.clone();
        let failed = std::thread::spawn(move || {
            let d = TempDir::new("testdir");
            *seen.lock().unwrap() = Some(d.to_path_buf());
            panic!("a failing test");
        })
        .join();
        assert!(failed.is_err());
        let path = inside.lock().unwrap().clone().unwrap();
        assert!(!path.exists(), "removed as the panic unwound");
    }
}
