//! The test binary's allocator: the system's, counting allocations and bytes, and the heap's peak, for
//! the perf report ([`counts`], [`peak`]), and optionally where the bytes are allocated ([`sample_stacks`]).
//! Process-wide by nature (a global allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

struct Counted;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Live bytes span all threads because a buffer can be freed on another thread.
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

/// A stack is taken once per this many bytes a thread allocates, weighted by them.
const SAMPLE_BYTES: u64 = 64 * 1024;
static SAMPLING: AtomicBool = AtomicBool::new(false);
/// Folded stack ("outer;...;inner") -> bytes allocated there, while [`SAMPLING`].
static STACKS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

thread_local! {
    static EXCLUDED: Cell<bool> = const { Cell::new(false) };
    /// Taking a stack: its own allocations are not the engine's.
    static IN_SAMPLE: Cell<bool> = const { Cell::new(false) };
    static UNTIL_SAMPLE: Cell<u64> = const { Cell::new(SAMPLE_BYTES) };
}

/// Whether this thread's allocations count (it is not excluded, and not taking a stack).
fn counted() -> bool {
    !EXCLUDED.try_with(Cell::get).unwrap_or(true) && !IN_SAMPLE.try_with(Cell::get).unwrap_or(true)
}

/// Counts an allocation of `bytes`, unless this thread is excluded.
fn count(bytes: usize) {
    if counted() {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
        if SAMPLING.load(Ordering::Relaxed) {
            sample(bytes as u64);
        }
    }
}

/// Takes this thread's stack when its next [`SAMPLE_BYTES`] are used up.
fn sample(bytes: u64) {
    let Ok(left) = UNTIL_SAMPLE.try_with(Cell::get) else { return };
    if bytes < left {
        UNTIL_SAMPLE.with(|u| u.set(left - bytes));
        return;
    }
    let weight = SAMPLE_BYTES * (1 + (bytes - left) / SAMPLE_BYTES);
    UNTIL_SAMPLE.with(|u| u.set(SAMPLE_BYTES - (bytes - left) % SAMPLE_BYTES));
    IN_SAMPLE.with(|s| s.set(true));
    let stack = folded(&std::backtrace::Backtrace::force_capture().to_string());
    if let Some(stacks) = STACKS.lock().unwrap().as_mut() {
        *stacks.entry(stack).or_default() += weight;
    }
    IN_SAMPLE.with(|s| s.set(false));
}

/// Frames of Rust's own allocation machinery, between the allocator and the code asking.
const MACHINERY: &[&str] = &[
    "alloc", "alloc_zeroed", "realloc", "alloc_impl", "alloc_impl_runtime", "allocate", "allocate_zeroed", "allocate_in", "try_allocate_in",
    "grow", "grow_amortized", "grow_exact", "grow_one", "finish_grow", "reserve", "reserve_exact", "do_reserve_and_handle", "with_capacity",
    "with_capacity_in", "with_capacity_zeroed_in", "from_elem", "extend_trusted", "extend_desugared", "spec_extend", "extend_from_slice", "push", "resize", "extend_with", "exchange_malloc", "new_uninit_in", "try_new_uninit_in",
];

/// A backtrace's frames, outermost first, from the code that asked for the memory.
fn folded(trace: &str) -> String {
    let frames: Vec<&str> = trace.lines().filter_map(|l| l.trim_start().split_once(": ").filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit())).map(|(_, f)| f)).collect();
    let entry = frames.iter().position(|f| f.starts_with("__rust_") || f.starts_with("__rustc::")).map_or(0, |i| i + 1);
    let machinery = |f: &&str| MACHINERY.contains(&f.split('<').next().unwrap_or(f)) || f.contains("RawVec") || f.starts_with("realloc");
    let asked = frames[entry..].iter().position(|f| !machinery(f)).map_or(frames.len(), |i| entry + i);
    let name = |f: &&str| f.rsplit_once("::h").filter(|(_, h)| h.len() == 16).map_or(*f, |(f, _)| f).replace(';', ":");
    frames[asked..].iter().rev().map(name).collect::<Vec<_>>().join(";")
}

/// A failed realloc leaves the original allocation live.
fn allocated(ptr: *mut u8, size: usize, previous: usize) -> *mut u8 {
    if !ptr.is_null() {
        let delta = size as i64 - previous as i64;
        let live = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
        if delta > 0 {
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        count(size);
    }
    ptr
}

// SAFETY: every call is the system allocator's own; only counts are kept beside it.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        allocated(unsafe { System.alloc(l) }, l.size(), 0)
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        allocated(unsafe { System.alloc_zeroed(l) }, l.size(), 0)
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        allocated(unsafe { System.realloc(p, l, size) }, size, l.size())
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as i64, Ordering::Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// Allocations so far, and their bytes, by threads not excluded.
pub fn counts() -> (u64, u64) {
    (ALLOCATIONS.load(Ordering::Relaxed), BYTES.load(Ordering::Relaxed))
}

/// This thread's allocations stay out of [`counts`] and stack samples.
pub fn exclude_this_thread() {
    EXCLUDED.with(|e| e.set(true));
}

/// Starts a new peak and returns the live bytes at its baseline.
pub fn restart_peak() -> i64 {
    PEAK.store(0, Ordering::Relaxed);
    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.fetch_max(baseline, Ordering::Relaxed);
    baseline
}

/// Most bytes held at once across all threads since [`restart_peak`].
pub fn peak() -> i64 {
    PEAK.load(Ordering::Relaxed)
}

/// Starts taking allocation stacks, empty.
pub fn sample_stacks() {
    *STACKS.lock().unwrap() = Some(HashMap::new());
    SAMPLING.store(true, Ordering::Relaxed);
}

/// Stops taking stacks and writes them to `path` as folded lines under `root` (tools/flame.py reads them).
pub fn write_stacks(path: &std::path::Path, root: &str) {
    SAMPLING.store(false, Ordering::Relaxed);
    let stacks = STACKS.lock().unwrap().take().unwrap_or_default();
    let lines: String = stacks.iter().map(|(s, b)| format!("{root};{s} {b}\n")).collect();
    std::fs::write(path, lines).unwrap();
}

#[test]
fn heap_balances_across_threads() {
    // The engine's other tests allocate in parallel in the same binary.
    if std::env::var_os("NORI_HEAP_TEST_CHILD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["heap_balances_across_threads", "--test-threads=1"])
            .env("NORI_HEAP_TEST_CHILD", "1")
            .output().unwrap();
        assert!(child.status.success(), "{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        return;
    }

    const SIZE: usize = 1024 * 1024;
    let allocate = |fill: u8| {
        let before = restart_peak();
        let buffer = std::hint::black_box(vec![fill; SIZE]);
        (buffer, peak() - before == SIZE as i64)
    };
    let release = |buffer: Vec<u8>| {
        let before = restart_peak();
        drop(buffer);
        peak() == before && before - restart_peak() == SIZE as i64
    };
    let balances = || {
        let before = counts();
        let (outgoing, grew) = allocate(0);
        let excluded = counts() == before;
        let (incoming, there) = std::thread::spawn(move || {
            let released = release(outgoing);
            let (allocs, bytes) = counts();
            let (incoming, grew) = allocate(1);
            (incoming, [released, grew, counts() == (allocs + 1, bytes + SIZE as u64)])
        }).join().unwrap();
        ([grew, excluded, release(incoming)], there)
    };

    exclude_this_thread();
    // The test harness's own thread allocates now and then, as it starts this test: a heap counted wrong
    // is wrong each time.
    let right = ([true; 3], [true; 3]);
    let last = (0..100).map(|_| balances()).find(|b| *b == right).unwrap_or_else(&balances);
    assert_eq!(last, right, "here: grew, excluded, released; on another thread: released, grew, counted");
}
