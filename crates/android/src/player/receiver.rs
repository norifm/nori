//! The provider owns its playlist. Only commands and queue entries cross JNI.
//! The socket, plugin and PCM path stay on the native side.

use super::{player, Player};
use crate::{native, Class};
use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jlongArray};
use jni::JNIEnv;
use nori_core::remote::Press;
use nori_core::{Core, ItemKey};
use nori_host::receiver::Receiver;
use std::sync::Arc;

pub(crate) static CLASS: Class = Class {
    name: c"dev/nori/music/playback/ReceiverJni",
    methods: &[
        native!(c"open", c"(JJLjava/lang/String;Ljava/lang/String;Z)Z", open),
        native!(c"close", c"(J)V", close),
        native!(c"reconfigure", c"(J)V", reconfigure),
        native!(c"casting", c"(JZ)V", casting),
        native!(c"play", c"(J[Ljava/lang/String;IZ)V", play),
        native!(c"enqueue", c"(J[Ljava/lang/String;Z)V", enqueue),
        native!(c"shuffle", c"(JZ)V", shuffle),
        native!(c"repeat", c"(JI)V", repeat),
        native!(c"clear", c"(J)V", clear),
        native!(c"remove", c"(JI)V", remove),
        native!(c"move", c"(JII)V", move_entry),
        native!(c"skip", c"(JZ)J", skip),
        native!(c"seek", c"(JJ)V", seek),
        native!(c"sequences", c"(J)[J", sequences),
    ],
};

extern "system" fn open(env: JNIEnv, _: JClass, h: jlong, core: jlong, key: JString, name: JString, target: jboolean) -> jboolean {
    nori_core::door::door_or(0, || {
        // SAFETY: Kotlin passes Core.uniffiCloneHandle() once, even if the player has gone away.
        let core: Arc<Core> = unsafe { crate::uniffi_object(core) };
        let Some(p) = player(h) else { return 0 };
        let Some(plugins) = p.plugins.get() else { return 0 };
        if !p.current.get().is_some_and(|c| Arc::ptr_eq(c.core(), &core)) {
            return 0;
        }
        let Some(key) = crate::string(&env, &key) else { return 0 };
        let Some(name) = crate::string(&env, &name) else { return 0 };
        let Some(profile) = p.queue.settings.prefs(|s| s.active_server().filter(|s| s.id == key).cloned()) else { return 0 };
        let Some(receiver) = Receiver::open(plugins, &profile, &name, &core, &p.engine) else { return 0 };
        receiver.casting(target != 0);
        *p.receiver.lock() = Some(receiver);
        1
    })
}

extern "system" fn close(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.receiver.lock().take();
        }
    })
}

extern "system" fn reconfigure(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        let Some(p) = player(h) else { return };
        let profile = p.queue.settings.prefs(|s| s.active_server().cloned());
        if let (Some(receiver), Some(profile)) = (p.receiver.lock().as_ref(), profile) {
            receiver.reconfigure(&profile);
        };
    })
}

extern "system" fn casting(h: jlong, target: jboolean) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            if let Some(receiver) = p.receiver.lock().as_ref() {
                receiver.casting(target != 0);
            }
        }
    })
}

fn local(h: jlong, f: impl FnOnce(&Player, &Receiver)) {
    if let Some(p) = player(h) {
        if let Some(receiver) = p.receiver.lock().as_ref().filter(|r| r.local()) {
            f(&p, receiver);
        }
    }
}

// Decode the whole request or none of it. Skipping a bad key could start the
// wrong occurrence, and a member of a group is not this provider's song.
fn ids(env: &mut JNIEnv, items: JObjectArray) -> Option<Vec<String>> {
    let len = env.get_array_length(&items).ok()?;
    (0..len).map(|i| {
        let item = env.get_object_array_element(&items, i).ok()?;
        let text = env.auto_local(JString::from(item));
        let ItemKey { source, id } = crate::key_of_text(env, &text)?;
        source.is_none().then_some(id)
    }).collect()
}

extern "system" fn play(mut env: JNIEnv, _: JClass, h: jlong, items: JObjectArray, start: jint, shuffle: jboolean) {
    nori_core::door::door(|| {
        if let (Some(ids), Ok(start)) = (ids(&mut env, items), usize::try_from(start)) {
            local(h, |_, r| r.play(ids, start, shuffle != 0));
        }
    })
}

extern "system" fn enqueue(mut env: JNIEnv, _: JClass, h: jlong, items: JObjectArray, next: jboolean) {
    nori_core::door::door(|| {
        if let Some(ids) = ids(&mut env, items) {
            local(h, |_, r| r.enqueue(ids, next != 0));
        }
    })
}

fn edit(h: jlong, press: Press) {
    local(h, |_, r| { r.press(press); });
}

extern "system" fn shuffle(h: jlong, on: jboolean) {
    nori_core::door::door(|| edit(h, Press::Shuffle { on: on != 0 }))
}

extern "system" fn repeat(h: jlong, mode: jint) {
    nori_core::door::door(|| edit(h, Press::Repeat { mode: mode as u8 }))
}

extern "system" fn clear(h: jlong) {
    nori_core::door::door(|| edit(h, Press::Clear))
}

extern "system" fn remove(h: jlong, index: jint) {
    nori_core::door::door(|| edit(h, Press::Remove { index: index as u32 }))
}

extern "system" fn move_entry(h: jlong, from: jint, to: jint) {
    nori_core::door::door(|| edit(h, Press::Move { from: from as u32, to: to as u32 }))
}

extern "system" fn skip(h: jlong, next: jboolean) -> jlong {
    nori_core::door::door_or(0, || {
        let mut jumps = 0;
        local(h, |p, _| {
            jumps = if next != 0 { p.engine.next() } else { p.engine.previous() };
        });
        jumps as jlong
    })
}

extern "system" fn seek(h: jlong, ms: jlong) {
    nori_core::door::door(|| local(h, |p, _| p.engine.seek(ms.max(0))))
}

/// Media3 window identities, in queue order. Local player UIDs count up from zero.
extern "system" fn sequences(env: JNIEnv, _: JClass, h: jlong) -> jlongArray {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        let Some(p) = player(h) else { return std::ptr::null_mut() };
        let seqs = p.queue.playlist(|q| q.seqs().clone());
        let Ok(array) = env.new_long_array(seqs.len() as jint) else { return std::ptr::null_mut() };
        let mut page = [0; 256];
        for (i, chunk) in seqs.chunks(page.len()).enumerate() {
            for (uid, seq) in page.iter_mut().zip(chunk) {
                *uid = !(*seq as jlong);
            }
            if env.set_long_array_region(&array, (i * page.len()) as jint, &page[..chunk.len()]).is_err() {
                return std::ptr::null_mut();
            }
        }
        array.into_raw()
    })
}
