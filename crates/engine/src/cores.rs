//! Which cores background analysis runs on. A phone's scheduler puts a busy thread on its fastest cores whatever its
//! priority, where the same work takes several times the energy it does on the smallest ones.

use std::cell::Cell;
use std::marker::PhantomData;

/// The calling thread's cores: the smallest ones while its work may wait, all of them otherwise and once this is dropped.
/// Threads started meanwhile would inherit them, so it is held only over the work itself. Does nothing but on Android.
#[derive(Default)]
pub(crate) struct Cores {
    small: Cell<bool>,
    /// Of the thread it was made on.
    _here: PhantomData<*const ()>,
}

impl Cores {
    /// Asks again whether the work may wait; cheap, for every buffer.
    pub(crate) fn choose(&self, may_wait: impl FnOnce() -> bool) {
        #[cfg(target_os = "android")]
        if let Some(small) = android::small() {
            let wait = may_wait();
            if self.small.replace(wait) != wait {
                android::run_on(wait.then_some(small));
            }
        }
        #[cfg(not(target_os = "android"))]
        let _ = (may_wait, &self.small);
    }
}

impl Drop for Cores {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        if self.small.get() {
            android::run_on(None);
        }
    }
}

/// The cores of the least capacity, unless one's is not known or all are alike.
#[cfg(any(test, target_os = "android"))]
fn smallest(capacities: &[Option<u64>]) -> Option<Vec<usize>> {
    let known = capacities.iter().copied().collect::<Option<Vec<u64>>>()?;
    let (least, most) = (*known.iter().min()?, *known.iter().max()?);
    (least < most).then(|| (0..known.len()).filter(|&i| known[i] == least).collect())
}

#[cfg(target_os = "android")]
mod android {
    use std::sync::OnceLock;

    /// The smallest cores, read once.
    pub(super) fn small() -> Option<&'static [usize]> {
        static SMALL: OnceLock<Option<Vec<usize>>> = OnceLock::new();
        SMALL.get_or_init(|| {
            // SAFETY: reads a system constant.
            let cores = usize::try_from(unsafe { libc::sysconf(libc::_SC_NPROCESSORS_CONF) }).unwrap_or(0).min(libc::CPU_SETSIZE as usize);
            let each = |file: &str| (0..cores).map(|i| std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{i}/{file}")).ok()?.trim().parse().ok()).collect::<Vec<_>>();
            super::smallest(&each("cpu_capacity")).or_else(|| super::smallest(&each("cpufreq/cpuinfo_max_freq")))
        }).as_deref()
    }

    /// Keeps the calling thread to `cores`, or lets it use all its app may. Left as it was where the system refuses.
    pub(super) fn run_on(cores: Option<&[usize]>) {
        // SAFETY: a zeroed set is an empty one, each index is below CPU_SETSIZE, and 0 is the calling thread.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            match cores {
                Some(cores) => cores.iter().for_each(|&i| libc::CPU_SET(i, &mut set)),
                None => (0..libc::CPU_SETSIZE as usize).for_each(|i| libc::CPU_SET(i, &mut set)),
            }
            libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set);
        }
    }
}

#[cfg(test)]
#[test]
fn the_smallest_cores_only_where_known_and_not_alike() {
    let of = |c: &[u64]| smallest(&c.iter().map(|&v| Some(v)).collect::<Vec<_>>());
    assert_eq!(of(&[325, 325, 325, 325, 828, 828, 828, 1024]), Some(vec![0, 1, 2, 3]));
    assert_eq!(of(&[1024, 400, 400]), Some(vec![1, 2]));
    assert_eq!(of(&[1024; 8]), None);
    assert_eq!(of(&[]), None);
    assert_eq!(smallest(&[Some(325), None, Some(1024)]), None);
}
