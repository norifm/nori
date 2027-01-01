//! Freed memory handed back to the system.

/// Returns freed memory to the system after a burst of large frees (a beat model run, an import): Android's
/// allocator otherwise kept ~150 MB. A few ms per run.
pub fn give_memory_back() {
    #[cfg(target_os = "android")]
    {
        use core::ffi::c_int;
        // bionic's M_PURGE_ALL (API 34+), else M_PURGE.
        const M_PURGE: c_int = -101;
        const M_PURGE_ALL: c_int = -104;
        extern "C" {
            fn mallopt(param: c_int, value: c_int) -> c_int;
        }
        // SAFETY: plain integers; an unknown option returns 0 and does nothing.
        unsafe {
            if mallopt(M_PURGE_ALL, 0) == 0 {
                mallopt(M_PURGE, 0);
            }
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> core::ffi::c_int;
        }
        // SAFETY: malloc_trim only releases free memory.
        unsafe {
            malloc_trim(0);
        }
    }
}
