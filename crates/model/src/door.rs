//! Doors another language calls into (Android's JNI natives, the iPhone's C ABI). A panic must not unwind
//! out of one: Rust then aborts, ending the app. The door returns its fallback instead; the panic hook
//! has already logged the panic with where it happened.

use std::panic::{catch_unwind, AssertUnwindSafe};

/// What a door returns when its body panicked: nothing, zero, false or null.
pub trait Fallback {
    fn fallback() -> Self;
}

impl Fallback for () {
    fn fallback() -> Self {}
}

macro_rules! zero {
    ($($t:ty),*) => {$(
        impl Fallback for $t {
            fn fallback() -> Self {
                0 as $t
            }
        }
    )*};
}
zero!(i8, u8, i16, u16, i32, u32, i64, u64, isize, usize, f32, f64);

impl Fallback for bool {
    fn fallback() -> Self {
        false
    }
}

impl<T> Fallback for *mut T {
    fn fallback() -> Self {
        std::ptr::null_mut()
    }
}

impl<T> Fallback for *const T {
    fn fallback() -> Self {
        std::ptr::null()
    }
}

/// `body`'s answer, or `R`'s fallback if it panicked.
pub fn door<R: Fallback>(body: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| R::fallback())
}

/// `body`'s answer, or `fallback` if it panicked: for a door whose zero means something else.
pub fn door_or<R>(fallback: R, body: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_returns_the_fallback() {
        assert_eq!(door(|| -> i64 { panic!("a bug") }), 0);
        assert!(door(|| -> *mut u8 { panic!("a bug") }).is_null());
        assert_eq!(door_or(-1, || -> i32 { panic!("a bug") }), -1);
    }

    #[test]
    fn an_answer_passes_through() {
        assert_eq!(door(|| 7i32), 7);
        assert_eq!(door_or(-1, || 3i32), 3);
    }
}
