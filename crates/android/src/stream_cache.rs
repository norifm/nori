//! nori-engine's stream cache order for media3's stream cache, held by Kotlin's evictor as a handle.

use jni::objects::{JClass, JObject, JObjectArray, JString};
use jni::sys::{jlong, jobjectArray, jstring};
use jni::JNIEnv;
use nori_engine::CacheOrder;
use parking_lot::Mutex;

use crate::{java_string, native, with_key, with_str, Class};

pub(crate) static CLASS: Class = Class {
    name: c"dev/nori/music/playback/StreamCacheJni",
    methods: &[
        native!(c"create", c"()J", create),
        native!(c"touch", c"(JLjava/lang/String;)V", touch),
        native!(c"seed", c"(J[Ljava/lang/String;)V", seed),
        native!(c"next", c"(J)Ljava/lang/String;", next),
        native!(c"copies", c"(JLjava/lang/String;Ljava/lang/String;)[Ljava/lang/String;", copies),
        native!(c"clear", c"(J)V", clear),
    ],
};

/// A new, empty order; it lives as long as the cache whose evictor holds it. 0 when none was made, which
/// every door below takes as an empty order.
extern "system" fn create(_: JNIEnv, _: JClass) -> jlong {
    nori_core::door::door_or(0, || {
        Box::into_raw(Box::new(Mutex::new(CacheOrder::default()))) as jlong
    })
}

fn order<'a>(h: jlong) -> Option<&'a Mutex<CacheOrder>> {
    // SAFETY: a non-zero `h` came from `create` and is never freed.
    unsafe { crate::handle(h) }
}

/// A cache span was read or written. Allocation-free for a known key.
extern "system" fn touch(env: JNIEnv, _: JClass, h: jlong, key: JString) {
    nori_core::door::door(|| {
        let Some(order) = order(h) else { return };
        with_str(&env, &key, |k| order.lock().touch(k));
    })
}

/// The keys in the cache at startup. Called once.
extern "system" fn seed(mut env: JNIEnv, _: JClass, h: jlong, keys: JObjectArray) {
    nori_core::door::door(|| {
        let Some(order) = order(h) else { return };
        let n = env.get_array_length(&keys).unwrap_or(0);
        let mut held = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            let Ok(o) = env.get_object_array_element(&keys, i) else { return };
            let s = JString::from(o);
            let Some(v) = crate::string(&env, &s) else { return };
            held.push(v);
            // Thousands of keys would overflow the local reference table.
            let _ = env.delete_local_ref(s);
        }
        order.lock().seed(held.iter().map(String::as_str));
    })
}

/// The next key to evict, or null.
extern "system" fn next(env: JNIEnv, _: JClass, h: jlong) -> jstring {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        let key = order(h).and_then(|o| o.lock().pop_oldest());
        key.map_or(std::ptr::null_mut(), |k| java_string(&env, &k))
    })
}

/// Cache keys of song `id`'s streamed copies; null when they could not be handed over.
extern "system" fn copies(mut env: JNIEnv, _: JClass, h: jlong, source: JString, id: JString) -> jobjectArray {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        let keys = order(h).and_then(|o| with_key(&env, &source, &id, |id| o.lock().copies(id))).unwrap_or_default();
        let Ok(out) = env.new_object_array(keys.len() as i32, "java/lang/String", JObject::null()) else { return std::ptr::null_mut() };
        for (i, k) in keys.iter().enumerate() {
            let Ok(s) = env.new_string(k) else { return std::ptr::null_mut() };
            if env.set_object_array_element(&out, i as i32, &s).is_err() {
                return std::ptr::null_mut();
            }
            let _ = env.delete_local_ref(s);
        }
        out.into_raw()
    })
}

extern "system" fn clear(h: jlong) {
    nori_core::door::door(|| {
        if let Some(order) = order(h) {
            order.lock().clear();
        }
    })
}
