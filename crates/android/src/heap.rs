//! Freed memory handed back to the system, asked for by the app.

use jni::objects::JClass;
use jni::JNIEnv;

use crate::{native, Class};

pub(crate) static CLASS: Class = Class { name: c"dev/nori/music/NativeHeap", methods: &[native!(c"giveBack", c"()V", give_back)] };

/// `give_memory_back`, on the caller's thread: a few milliseconds.
extern "system" fn give_back(_: JNIEnv, _: JClass) {
    nori_core::door::door(nori_engine::arriving::give_memory_back)
}
