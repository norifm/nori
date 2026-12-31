//! AutoMix analysis ahead of playback: nori-engine's `Measurer` over media3's caches. Kotlin reports
//! where a complete song's files are (`MeasureBridge.whole`, the bridge each shelf is handed) and when one
//! completes (`arrived`); the files are read directly. Also measures downloads as they are written, and
//! post-download processing.

use nori_core::ItemKey;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use jni::objects::{GlobalRef, JByteArray, JClass, JMethodID, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jint, jlong};
use jni::signature::{Primitive, ReturnType};
use jni::{JNIEnv, JavaVM};
use nori_core::client::CurrentClient;
use nori_core::queue::Session;
use nori_engine::arriving::Written;
use nori_engine::core::{key_format, Analyses, Measurer, Shelf, Whole};

use crate::{cleared, native, Class, Handles};

pub(crate) static CLASS: Class = Class {
    name: c"dev/nori/music/playback/MeasureJni",
    methods: &[
        native!(c"analyses", c"(JJLjava/lang/String;)J", create_analyses),
        native!(c"start", c"(Ldev/nori/music/playback/MeasureBridge;J)J", start),
        native!(c"update", c"(J)V", update),
        native!(c"arrived", c"(J)V", arrived),
        native!(c"stop", c"(J)V", stop),
        native!(c"downloadOpen", c"(JLjava/lang/String;)J", download_open),
        native!(c"downloadTake", c"(J[BILjava/lang/String;JJ)V", download_take),
        native!(c"downloadEnd", c"(JZ)V", download_end),
        native!(c"processStart", c"(Ldev/nori/music/playback/MeasureBridge;J)V", process_start),
        native!(c"processSaved", c"(J[Ljava/lang/String;)V", process_saved),
        native!(c"processAnalyse", c"(J[Ljava/lang/String;)I", process_analyse),
        native!(c"probeDownloads", c"(J[Ljava/lang/String;)V", probe_downloads),
        native!(c"probeDownload", c"(JLjava/lang/String;Ljava/lang/String;)V", probe_download),
    ],
};

/// `MeasureBridge`'s methods, looked up once.
struct Java {
    vm: JavaVM,
    whole: JMethodID,
    measured: JMethodID,
}

/// Global: measurer threads call back with no env to carry them.
static JAVA: OnceLock<Java> = OnceLock::new();

/// AutoMix's analyses over the client in use, and the app's queue session the songs come from.
pub(crate) struct Measuring {
    pub(crate) analyses: Arc<Analyses>,
    pub(crate) session: Arc<Session>,
}

/// What [`create_analyses`] made (held by Kotlin for the process's life); None for 0.
pub(crate) fn measuring<'a>(h: jlong) -> Option<&'a Measuring> {
    // SAFETY: a non-zero `h` came from `create_analyses` and is never freed.
    unsafe { crate::handle(h) }
}

/// AutoMix's analyses over `current`'s client (a `CurrentClient.uniffiCloneHandle()`, taken over) and the
/// queue session `session` (`crate::kept`), for the player, the measurer and the downloads; Kotlin holds
/// the handle for the process's life.
extern "system" fn create_analyses(env: JNIEnv, _: JClass, current: jlong, session: jlong, cache: JString) -> jlong {
    nori_core::door::door_or(0, || {
        // SAFETY: Kotlin passes `CurrentClient.uniffiCloneHandle()`, once.
        let current: Arc<CurrentClient> = unsafe { crate::uniffi_object(current) };
        let client = move || current.get();
        #[cfg(feature = "neural-beats")]
        let analyses = Analyses::in_cache(client, crate::string(&env, &cache).map(PathBuf::from));
        #[cfg(not(feature = "neural-beats"))]
        let analyses = {
            let _ = (env, cache);
            Analyses::new(client)
        };
        Box::into_raw(Box::new(Measuring { analyses, session: crate::kept(session) })) as jlong
    })
}

fn look_up(env: &mut JNIEnv) -> jni::errors::Result<Java> {
    let class = env.find_class("dev/nori/music/playback/MeasureBridge")?;
    Ok(Java {
        vm: env.get_java_vm()?,
        whole: env.get_method_id(&class, "whole", "(Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/String;")?,
        measured: env.get_method_id(&class, "measured", "()V")?,
    })
}

/// This thread's JNIEnv, attached for life.
fn env() -> Option<(&'static Java, JNIEnv<'static>)> {
    let java = JAVA.get()?;
    Some((java, crate::attached(&java.vm)?))
}

/// Song locations in media3's caches, asked of the shelf's own `MeasureBridge`; the queue `session` knows
/// the songs' formats.
struct Media3 {
    session: Arc<Session>,
    bridge: GlobalRef,
}

impl Shelf for Media3 {
    fn whole(&self, id: &ItemKey) -> Option<Whole> {
        let (java, mut env) = env()?;
        let parts = env.with_local_frame(8, |env| -> jni::errors::Result<Option<Vec<String>>> {
            let source = match &id.source {
                Some(s) => JObject::from(env.new_string(s)?),
                None => JObject::null(),
            };
            let song = env.new_string(&id.id)?;
            // SAFETY: MeasureBridge.whole(String?, String): String[], looked up with this signature.
            let found = unsafe { env.call_method_unchecked(self.bridge.as_obj(), java.whole, ReturnType::Object, &[JValue::Object(&source).as_jni(), JValue::Object(&song).as_jni()]) }?.l()?;
            if found.is_null() {
                return Ok(None);
            }
            let found = JObjectArray::from(found);
            let n = env.get_array_length(&found)?;
            let mut parts = Vec::with_capacity(n as usize);
            for i in 0..n {
                let s = JString::from(env.get_object_array_element(&found, i)?);
                parts.push(String::from(env.get_string(&s)?));
                env.delete_local_ref(s)?;
            }
            Ok(Some(parts))
        });
        cleared(&mut env);
        let mut parts = parts.ok().flatten()?;
        if parts.len() < 2 {
            return None;
        }
        // The cache key, then the files. A stream's key names its format; a download's does not (it may
        // be transcoded), so its file is sniffed.
        let key = parts.remove(0);
        let hint = if nori_core::stream::download_name_of(&key).is_some() {
            None
        } else {
            key_format(&key).or_else(|| self.session.song(id).map(|s| s.suffix)).filter(|s| !s.is_empty())
        };
        Some(Whole { files: parts.into_iter().map(PathBuf::from).collect(), hint })
    }
}

/// `bridge.measured()`: a song was measured, so transitions are replanned.
fn notify_measured(bridge: &GlobalRef) {
    if let Some((java, mut env)) = env() {
        // SAFETY: MeasureBridge.measured(), looked up with this signature.
        let _ = unsafe { env.call_method_unchecked(bridge.as_obj(), java.measured, ReturnType::Primitive(Primitive::Void), &[]) };
        cleared(&mut env);
    }
}

/// A measurer while the playback service runs, and the queue session whose songs it measures.
struct Running {
    measurer: Arc<Measurer>,
    session: Arc<Session>,
}

/// Measurers by Kotlin handle: a cache writer's `arrived` racing `stop` finds nothing.
static MEASURERS: Handles<Running> = Handles::new();

/// Looks up [`JAVA`] as the library loads.
pub(crate) fn remember_java(env: &mut JNIEnv) {
    crate::remember(env, &JAVA, "measuring", look_up);
}

/// `bridge` as a shelf's own; None when `MeasureBridge`'s methods are missing.
fn bridge_of(env: &mut JNIEnv, bridge: &JObject) -> Option<GlobalRef> {
    JAVA.get()?;
    env.new_global_ref(bridge).ok()
}

/// Playback service started: the (idle) measurer over `analyses`, asking `bridge` (its `AutoMixPrefetch`'s),
/// as a handle [`stop`] takes back; 0 when the Java side is missing.
extern "system" fn start(mut env: JNIEnv, _: JClass, bridge: JObject, analyses: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        let Some(m) = measuring(analyses) else { return 0 };
        let Some(bridge) = bridge_of(&mut env, &bridge) else { return 0 };
        let told = bridge.clone();
        let measurer = Measurer::on_shelf(m.analyses.clone(), Box::new(Media3 { session: m.session.clone(), bridge }), Some(Box::new(move || notify_measured(&told))));
        MEASURERS.add(Arc::new(Running { measurer, session: m.session.clone() }))
    })
}

/// The upcoming songs may have changed: asks for the queue's `measure` (empty when the profile measures nothing).
extern "system" fn update(h: jlong) {
    nori_core::door::door(|| {
        if let Some(r) = MEASURERS.get(h) {
            r.measurer.ask(r.session.measure());
        }
    })
}

/// A song became complete in one of the caches.
extern "system" fn arrived(h: jlong) {
    nori_core::door::door(|| {
        if let Some(r) = MEASURERS.get(h) {
            r.measurer.arrived();
        }
    })
}

/// Playback service stopped: abandons the current song and drops the measurer.
extern "system" fn stop(h: jlong) {
    nori_core::door::door(|| {
        if let Some(r) = MEASURERS.remove(h) {
            r.measurer.ask(Vec::new());
        }
    })
}

// ---- downloads measured as they are written ----

/// Starts measuring a download from its bytes as media3 writes them (Kotlin's `MeasuringSink`;
/// `measure_download_as_it_comes`). Returns a handle, 0 when nothing is to be measured.
extern "system" fn download_open(env: JNIEnv, _: JClass, analyses: jlong, key: JString) -> jlong {
    nori_core::door::door_or(0, || {
        let Some(m) = measuring(analyses) else { return 0 };
        let Some(key) = crate::string(&env, &key) else { return 0 };
        let Some(id) = nori_core::stream::download_name_of(&key).and_then(|name| m.analyses.client()?.core().download_of_name(name)) else { return 0 };
        let hint = m.session.song(&id).map(|s| s.suffix).filter(|s| !s.is_empty());
        match m.analyses.measure_download_as_it_comes(&id, hint.as_deref()) {
            Some(listening) => Box::into_raw(Box::new(Taking { listening, buf: Vec::new() })) as jlong,
            None => 0,
        }
    })
}

/// One download being measured; `buf` is reused across calls.
struct Taking {
    listening: nori_engine::arriving::Listening,
    buf: Vec<u8>,
}

/// The download's next `len` bytes, and the `file` they are written to, which may lack the song's last `late` ones.
extern "system" fn download_take(mut env: JNIEnv, _: JClass, h: jlong, bytes: JByteArray, len: jint, file: JString, from: jlong, late: jlong) {
    nori_core::door::door(|| {
        if h == 0 || len <= 0 {
            return;
        }
        // SAFETY: a handle download_open made and download_end has not taken back.
        let taking = unsafe { &mut *(h as *mut Taking) };
        taking.buf.resize(len as usize, 0);
        // SAFETY: i8 and u8 have the same size and alignment.
        let into = unsafe { std::slice::from_raw_parts_mut(taking.buf.as_mut_ptr() as *mut i8, taking.buf.len()) };
        if env.get_byte_array_region(&bytes, 0, into).is_ok() {
            let to = || Some(Written { path: crate::string(&env, &file)?.into(), from: from.max(0) as u64, late: late.max(0) as u64 });
            taking.listening.take_written(&taking.buf, to);
        } else {
            cleared(&mut env);
        }
    })
}

/// The download ended (`whole`: complete and kept). Frees the handle.
extern "system" fn download_end(_: JNIEnv, _: JClass, h: jlong, whole: jboolean) {
    nori_core::door::door(|| {
        if h == 0 {
            return;
        }
        // SAFETY: a handle download_open made, taken back once.
        let taking = unsafe { Box::from_raw(h as *mut Taking) };
        taking.listening.end(whole != 0);
    })
}

// ---- post-download processing (nori-engine's `processing`) ----

/// Installs the download cache reader for processing, asking `bridge` (works without the playback service).
extern "system" fn process_start(mut env: JNIEnv, _: JClass, bridge: JObject, analyses: jlong) {
    nori_core::door::door(|| {
        let Some(m) = measuring(analyses) else { return };
        if let Some(bridge) = bridge_of(&mut env, &bridge) {
            m.analyses.install(Box::new(Media3 { session: m.session.clone(), bridge }));
        }
    })
}

/// The keys of the downloads Kotlin names by their ids ([`ItemKey::text`]).
fn ids(env: &mut JNIEnv, array: &JObjectArray) -> Vec<ItemKey> {
    let n = env.get_array_length(array).unwrap_or(0);
    let mut out = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n {
        let Ok(o) = env.get_object_array_element(array, i) else { break };
        let s = JString::from(o);
        if let Some(id) = crate::key_of_text(env, &s) {
            out.push(id);
        }
        let _ = env.delete_local_ref(s);
    }
    cleared(env);
    out
}

/// Newly saved downloads: queues the processing each needs. Off the main thread.
extern "system" fn process_saved(mut env: JNIEnv, _: JClass, analyses: jlong, array: JObjectArray) {
    nori_core::door::door(|| {
        let ids = ids(&mut env, &array);
        if let Some(m) = measuring(analyses) {
            m.analyses.saved(ids);
        }
    })
}

/// "Analyse downloaded songs": queues `ids`, returns how many were queued.
extern "system" fn process_analyse(mut env: JNIEnv, _: JClass, analyses: jlong, array: JObjectArray) -> jint {
    nori_core::door::door_or(0, || {
        let ids = ids(&mut env, &array);
        measuring(analyses).map_or(0, |m| m.analyses.analyse(ids) as jint)
    })
}

/// Probes newly finished or legacy unprobed downloads in `array` for their actual file quality.
extern "system" fn probe_downloads(mut env: JNIEnv, _: JClass, analyses: jlong, array: JObjectArray) {
    nori_core::door::door(|| {
        let ids = ids(&mut env, &array);
        if let Some(m) = measuring(analyses) {
            m.analyses.probe_downloads(&ids);
        }
    })
}

/// Probes saved download `(source, id)` for its actual file quality and stores it on its row.
extern "system" fn probe_download(env: JNIEnv, _: JClass, analyses: jlong, source: JString, id: JString) {
    nori_core::door::door(|| {
        let Some(m) = measuring(analyses) else { return };
        let Some(id) = crate::string(&env, &id) else { return };
        let source = (!source.is_null()).then(|| crate::string(&env, &source)).flatten();
        m.analyses.probe_download(&ItemKey { source, id });
    })
}
