//! The Android player: nori-engine playing the core's queue into an AudioTrack (track.rs). Kotlin's
//! `EnginePlayer` is a media3 player over these natives.
//!
//! Platform pieces come from the player's own Kotlin `RustBridge`, handed to `create`: AudioTracks
//! (`openTrack`, `openOffload`), song bytes through media3's data sources and caches (`open`/`read`,
//! `openLive` for radio), a download's files (`downloaded`), stream cache queries for fetching ahead
//! (`kept`, `busy`), the event wake-up
//! (`signal`), the wake lock (`cpu`) and offload support (`offloadSupport`). Classes and methods are looked
//! up once, in the first `create`, on a thread that sees the app's classes; Rust threads calling them stay
//! attached for life.

pub(crate) mod receiver;

use nori_core::ItemKey;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;

use jni::objects::{GlobalRef, JByteArray, JClass, JFieldID, JLongArray, JMethodID, JObject, JObjectArray, JStaticMethodID, JString, JValue, JValueOwned};
use jni::signature::{Primitive, ReturnType};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring, jvalue};
use jni::{JNIEnv, JavaVM};
use nori_engine::ahead::{Ahead, Entry, Keeping};
use nori_engine::arriving::{Listening, Written};
use nori_core::client::CurrentClient;
use nori_core::queue::is_radio;
use nori_engine::core::{ahead_songs, checked_stream, key_bit_rate, key_format, measuring_ahead, resolving, settings, Analyses, CoreApp, CoreQueue};
use nori_engine::{Body, ByteSource, Cancel, Coded, Coding, Config, Device, Engine, Event, Library, Located, MixMarks, OffloadOutput, OpenError, OutputFacts, OutputFormat, Source, State, Support};
use nori_player::focus::{Focus, Hold};
use nori_player::transitions::WindowSong;
use parking_lot::Mutex;

use nori_player::pcm::Depth as Samples;
use crate::track::{mono_ns, HeadCount, Opened, Opener, Route, Shared, Sink, TrackOutput, CHUNK_BYTES};
use crate::{cleared, java_string, native, Class, Handles};

pub(crate) static CLASS: Class = Class {
    name: c"dev/nori/music/playback/RustPlayerJni",
    methods: &[
        native!(c"create", c"(Ldev/nori/music/playback/RustBridge;JJIZI)J", create),
        native!(c"destroy", c"(J)V", destroy),
        native!(c"parkAt", c"(JIJ)J", park_at),
        native!(c"goTo", c"(JIJZ)J", go_to),
        native!(c"pauseAtEnd", c"(JZ)V", pause_at_end),
        native!(c"play", c"(J)V", play),
        native!(c"pause", c"(J)V", pause),
        native!(c"pauseNow", c"(J)V", pause_now),
        native!(c"releaseNow", c"(J)V", release_now),
        native!(c"queueChanged", c"(J)V", queue_changed),
        native!(c"resumeAfterRefill", c"(JJ)V", resume_after_refill),
        native!(c"setRepeat", c"(JI)V", set_repeat),
        native!(c"replan", c"(J)V", replan),
        native!(c"measured", c"(J)V", measured),
        native!(c"gainChanged", c"(J)V", gain_changed),
        native!(c"setShallow", c"(JZ)V", set_shallow),
        native!(c"applySettings", c"(J)Z", apply_settings),
        native!(c"setVolume", c"(JF)V", set_volume),
        native!(c"positionMs", c"(J)J", position_ms),
        native!(c"heardEntry", c"(J)J", heard_entry),
        native!(c"shownMs", c"(JI)J", shown_ms),
        native!(c"look", c"(J)V", look),
        native!(c"mixing", c"(J)Z", mixing),
        native!(c"mixClock", c"(J)J", mix_clock),
        native!(c"mixMarks", c"(JJJ)J", mix_marks),
        native!(c"mixMarksOf", c"(JJJ)J", mix_marks_of),
        native!(c"placeRuns", c"(J)Z", place_runs),
        native!(c"waiting", c"(J)Z", waiting),
        native!(c"networkBack", c"(J)V", network_back),
        native!(c"focus", c"(JI)V", focus),
        native!(c"remotePlayed", c"(JJI)V", remote_played),
        native!(c"chainIn", c"(J)Z", chain_in),
        native!(c"onCpu", c"(J)Z", on_cpu),
        native!(c"pace", c"(J)F", pace),
        native!(c"follow", c"(JJ)V", follow),
        native!(c"syncWakes", c"(JJ)V", sync_wakes),
        native!(c"castTo", c"(JJJ)V", cast_to),
        native!(c"gainReductionDb", c"(J)F", gain_reduction_db),
        native!(c"compressionDb", c"(J)F", compression_db),
        native!(c"setQuiet", c"(JF)V", set_quiet),
        native!(c"bytesWritten", c"(J)J", bytes_written),
        native!(c"event", c"(J)J", event),
        native!(c"eventText", c"(J)Ljava/lang/String;", event_text),
        native!(c"eventJumps", c"(J)J", event_jumps),
        native!(c"device", c"(JILjava/lang/String;)V", device),
        native!(c"setOutput", c"(JZZ)V", set_output),
        native!(c"offloadEvent", c"(JI)V", offload_event),
        native!(c"offloaded", c"(J)Z", offloaded),
        native!(c"offloadWanted", c"(J)Z", offload_wanted),
        native!(c"pcmWhy", c"(J)Ljava/lang/String;", pcm_why),
        native!(c"memory", c"(J[J)V", memory),
        native!(c"fileQuality", c"(JLjava/lang/String;Ljava/lang/String;[J)[Ljava/lang/String;", file_quality),
    ],
};

/// Java classes, methods and fields, looked up once.
struct Java {
    vm: JavaVM,
    open_track: JMethodID,
    open: JMethodID,
    cancel: JMethodID,
    open_live: JMethodID,
    downloaded: JMethodID,
    open_public: JMethodID,
    streamed: JMethodID,
    written: JMethodID,
    cached: JMethodID,
    kept: JMethodID,
    busy: JMethodID,
    disk: JMethodID,
    forget: JMethodID,
    signal: JMethodID,
    cpu: JMethodID,
    focus: JMethodID,
    offload_support: JMethodID,
    open_offload: JMethodID,
    body_read: JMethodID,
    body_close: JMethodID,
    body_buffer: JFieldID,
    body_length: JFieldID,
    body_icy: JFieldID,
    body_past: JFieldID,
    body_status: JFieldID,
    body_refused: JFieldID,
    position: JMethodID,
    track: TrackMethods,
    /// Android 10+.
    offload: Option<OffloadMethods>,
    timestamp: GlobalRef,
    timestamp_new: JMethodID,
    frame_position: JFieldID,
    nano_time: JFieldID,
}

struct OffloadMethods {
    delay_padding: JMethodID,
    end_of_stream: JMethodID,
}

struct TrackMethods {
    write: JMethodID,
    play: JMethodID,
    pause: JMethodID,
    flush: JMethodID,
    set_volume: JMethodID,
    get_timestamp: JMethodID,
    head: JMethodID,
    release: JMethodID,
    buffer_frames: JMethodID,
    performance_mode: JMethodID,
    set_buffer_frames: JMethodID,
    /// `setStartThresholdInFrames`, Android 12+.
    set_start_threshold: Option<JMethodID>,
    underruns: JMethodID,
    capacity_frames: JMethodID,
    routed_device: JMethodID,
    min_buffer_size: JStaticMethodID,
    native_rate: JStaticMethodID,
    /// Hidden `getLatency()` (on the greylist, as ExoPlayer uses it); None where refused.
    latency: Option<JMethodID>,
    /// `AudioDeviceInfo.getType()`.
    device_type: JMethodID,
    class: GlobalRef,
}

/// JNI IDs and the VM, valid for the process: engine callbacks run on Rust threads with no env to carry them.
static JAVA: OnceLock<Java> = OnceLock::new();

/// Looks up [`JAVA`] as the library loads.
pub(crate) fn remember_java(env: &mut JNIEnv) {
    crate::remember(env, &JAVA, "rust player", look_up);
}

fn look_up(env: &mut JNIEnv) -> jni::errors::Result<Java> {
    let bridge = env.find_class("dev/nori/music/playback/RustBridge")?;
    let body = env.find_class("dev/nori/music/playback/RustBody")?;
    let track = env.find_class("android/media/AudioTrack")?;
    let buffer = env.find_class("java/nio/Buffer")?;
    let timestamp = env.find_class("android/media/AudioTimestamp")?;
    // Optional by API level: each lookup may throw.
    let mut optional = |name: &str, sig: &str| {
        let m = env.get_method_id(&track, name, sig).ok();
        cleared(env);
        m
    };
    let delay_padding = optional("setOffloadDelayPadding", "(II)V");
    let end_of_stream = optional("setOffloadEndOfStream", "()V");
    let start_threshold = optional("setStartThresholdInFrames", "(I)I");
    let latency = optional("getLatency", "()I");
    let device_info = env.find_class("android/media/AudioDeviceInfo")?;
    let offload = delay_padding.zip(end_of_stream).map(|(delay_padding, end_of_stream)| OffloadMethods { delay_padding, end_of_stream });
    Ok(Java {
        vm: env.get_java_vm()?,
        open_track: env.get_method_id(&bridge, "openTrack", "(IIIIZ)Landroid/media/AudioTrack;")?,
        open: env.get_method_id(&bridge, "open", "(Ljava/lang/String;Ljava/lang/String;JJJ)Ldev/nori/music/playback/RustBody;")?,
        cancel: env.get_method_id(&bridge, "cancel", "(J)V")?,
        open_live: env.get_method_id(&bridge, "openLive", "(Ljava/lang/String;J)Ldev/nori/music/playback/RustBody;")?,
        open_public: env.get_method_id(&bridge, "openPublic", "(Ljava/lang/String;)I")?,
        downloaded: env.get_method_id(&bridge, "downloaded", "(Ljava/lang/String;)[Ljava/lang/String;")?,
        streamed: env.get_method_id(&bridge, "streamed", "(Ljava/lang/String;)[Ljava/lang/String;")?,
        written: env.get_method_id(&bridge, "written", "(Ljava/lang/String;)[Ljava/lang/String;")?,
        cached: env.get_method_id(&bridge, "cached", "(Ljava/lang/String;)[Ljava/lang/String;")?,
        kept: env.get_method_id(&bridge, "kept", "(Ljava/lang/String;)Z")?,
        busy: env.get_method_id(&bridge, "busy", "(Ljava/lang/String;)Z")?,
        disk: env.get_method_id(&bridge, "disk", "(Ljava/lang/String;)Ljava/lang/String;")?,
        forget: env.get_method_id(&bridge, "forget", "(Ljava/lang/String;)Ljava/lang/String;")?,
        signal: env.get_method_id(&bridge, "signal", "()V")?,
        cpu: env.get_method_id(&bridge, "cpu", "(Z)V")?,
        focus: env.get_method_id(&bridge, "focus", "(Z)Z")?,
        offload_support: env.get_method_id(&bridge, "offloadSupport", "(III)I")?,
        open_offload: env.get_method_id(&bridge, "openOffload", "(IIII)Landroid/media/AudioTrack;")?,
        body_read: env.get_method_id(&body, "read", "(I)I")?,
        body_close: env.get_method_id(&body, "close", "()V")?,
        body_buffer: env.get_field_id(&body, "buffer", "[B")?,
        body_length: env.get_field_id(&body, "length", "J")?,
        body_icy: env.get_field_id(&body, "icy", "I")?,
        body_past: env.get_field_id(&body, "past", "Z")?,
        body_status: env.get_field_id(&body, "status", "I")?,
        body_refused: env.get_field_id(&body, "refused", "Z")?,
        position: env.get_method_id(&buffer, "position", "(I)Ljava/nio/Buffer;")?,
        offload,
        track: TrackMethods {
            write: env.get_method_id(&track, "write", "(Ljava/nio/ByteBuffer;II)I")?,
            play: env.get_method_id(&track, "play", "()V")?,
            pause: env.get_method_id(&track, "pause", "()V")?,
            flush: env.get_method_id(&track, "flush", "()V")?,
            set_volume: env.get_method_id(&track, "setVolume", "(F)I")?,
            get_timestamp: env.get_method_id(&track, "getTimestamp", "(Landroid/media/AudioTimestamp;)Z")?,
            head: env.get_method_id(&track, "getPlaybackHeadPosition", "()I")?,
            release: env.get_method_id(&track, "release", "()V")?,
            buffer_frames: env.get_method_id(&track, "getBufferSizeInFrames", "()I")?,
            performance_mode: env.get_method_id(&track, "getPerformanceMode", "()I")?,
            set_buffer_frames: env.get_method_id(&track, "setBufferSizeInFrames", "(I)I")?,
            set_start_threshold: start_threshold,
            underruns: env.get_method_id(&track, "getUnderrunCount", "()I")?,
            capacity_frames: env.get_method_id(&track, "getBufferCapacityInFrames", "()I")?,
            routed_device: env.get_method_id(&track, "getRoutedDevice", "()Landroid/media/AudioDeviceInfo;")?,
            min_buffer_size: env.get_static_method_id(&track, "getMinBufferSize", "(III)I")?,
            native_rate: env.get_static_method_id(&track, "getNativeOutputSampleRate", "(I)I")?,
            latency,
            device_type: env.get_method_id(&device_info, "getType", "()I")?,
            class: env.new_global_ref(&track)?,
        },
        timestamp_new: env.get_method_id(&timestamp, "<init>", "()V")?,
        frame_position: env.get_field_id(&timestamp, "framePosition", "J")?,
        nano_time: env.get_field_id(&timestamp, "nanoTime", "J")?,
        timestamp: env.new_global_ref(&timestamp)?,
    })
}

/// This thread's JNIEnv, attached for life.
fn env() -> Option<(&'static Java, JNIEnv<'static>)> {
    let java = JAVA.get()?;
    let env = crate::attached(&java.vm)?;
    Some((java, env))
}

fn log(message: &str) {
    nori_core::alog::info(&format!("rust player: {message}"));
}

/// One player's Kotlin `RustBridge`: what its engine asks of the platform goes to the player that
/// started that engine, however late it comes. `tickets` numbers its `open`/`cancel` requests, as its
/// player's request table knows them.
#[derive(Clone)]
struct Bridge {
    obj: GlobalRef,
    tickets: Arc<AtomicI64>,
}

impl Bridge {
    fn new(obj: GlobalRef) -> Bridge {
        Bridge { obj, tickets: Arc::new(AtomicI64::new(1)) }
    }

    fn obj(&self) -> &JObject<'static> {
        self.obj.as_obj()
    }

    /// Register before opening so cancellation can interrupt both the headers and the body.
    fn ticket(&self, cancel: &Cancel) -> i64 {
        let ticket = self.tickets.fetch_add(1, Ordering::Relaxed);
        let bridge = self.clone();
        cancel.on_cancel(move || {
            if let Some((java, mut env)) = env() {
                call_void(&mut env, bridge.obj(), java.cancel, &[JValue::Long(ticket).as_jni()]);
            }
        });
        ticket
    }
}

// Every ID in `Java` was looked up in `look_up` on the class of the object it is used with, with the
// signature its call site passes (return type and arguments). The helpers below rely on that.

/// Calls instance method `m`, clearing any exception; None if it threw.
fn call<'l>(env: &mut JNIEnv<'l>, obj: &JObject, m: JMethodID, ret: ReturnType, args: &[jvalue]) -> Option<JValueOwned<'l>> {
    // SAFETY: `m` belongs to `obj`'s class and `ret`/`args` match its signature (see above).
    let v = unsafe { env.call_method_unchecked(obj, m, ret, args) };
    cleared(env);
    v.ok()
}

fn call_int(env: &mut JNIEnv, obj: &JObject, m: JMethodID, args: &[jvalue]) -> Option<i32> {
    call(env, obj, m, ReturnType::Primitive(Primitive::Int), args)?.i().ok()
}

fn call_bool(env: &mut JNIEnv, obj: &JObject, m: JMethodID, args: &[jvalue]) -> Option<bool> {
    call(env, obj, m, ReturnType::Primitive(Primitive::Boolean), args)?.z().ok()
}

/// True unless it threw.
fn call_void(env: &mut JNIEnv, obj: &JObject, m: JMethodID, args: &[jvalue]) -> bool {
    call(env, obj, m, ReturnType::Primitive(Primitive::Void), args).is_some()
}

/// Calls static method `m` of `class`, clearing any exception; None if it threw.
fn call_static<'l>(env: &mut JNIEnv<'l>, class: &JClass, m: JStaticMethodID, ret: ReturnType, args: &[jvalue]) -> Option<JValueOwned<'l>> {
    // SAFETY: `m` belongs to `class` and `ret`/`args` match its signature (see above).
    let v = unsafe { env.call_static_method_unchecked(class, m, ret, args) };
    cleared(env);
    v.ok()
}

/// `AudioTrack.write(ByteBuffer, len, WRITE_NON_BLOCKING)` of `buffer` from byte `from`: bytes taken, or
/// the error code (a throw counts as `ERROR_DEAD_OBJECT`).
fn write_direct(env: &mut JNIEnv, java: &Java, track: &JObject, buffer: &JObject, from: i32, len: i32) -> Result<usize, i32> {
    if let Some(b) = call(env, buffer, java.position, ReturnType::Object, &[JValue::Int(from).as_jni()]).and_then(|v| v.l().ok()) {
        let _ = env.delete_local_ref(b);
    }
    let args = [JValue::Object(buffer).as_jni(), JValue::Int(len).as_jni(), JValue::Int(WRITE_NON_BLOCKING).as_jni()];
    match call_int(env, track, java.track.write, &args).unwrap_or(ERROR_DEAD_OBJECT) {
        n if n >= 0 => Ok(n as usize),
        code => Err(code),
    }
}

/// `AudioTrack.getTimestamp` into `stamp`: (frames presented, CLOCK_MONOTONIC ns). The frames are the
/// platform's 32 bits, to unwrap with a [`HeadCount`] of their own.
fn read_timestamp(env: &mut JNIEnv, java: &Java, track: &JObject, stamp: &JObject) -> Option<(u32, i64)> {
    if !call_bool(env, track, java.track.get_timestamp, &[JValue::Object(stamp).as_jni()])? {
        return None;
    }
    let mut long = |f| env.get_field_unchecked(stamp, f, ReturnType::Primitive(Primitive::Long)).and_then(|v| v.j());
    let read = long(java.frame_position).and_then(|frames| Ok((frames as u32, long(java.nano_time)?)));
    cleared(env);
    read.ok()
}

fn set_volume_on(env: &mut JNIEnv, java: &Java, track: &JObject, volume: f32) {
    call(env, track, java.track.set_volume, ReturnType::Primitive(Primitive::Int), &[JValue::Float(volume).as_jni()]);
}

/// A player's volume factor under every output's own: the perf build's self test plays quietly, 1
/// everywhere else. f32 bits.
struct Quiet(AtomicU32);

impl Quiet {
    fn new() -> Quiet {
        Quiet(AtomicU32::new(1f32.to_bits()))
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Sets `track`'s volume to `volume` under it.
    fn set_volume(&self, env: &mut JNIEnv, java: &Java, track: &JObject, volume: f32) {
        set_volume_on(env, java, track, volume * self.get());
    }

    /// A track just opened plays under it.
    fn opened(&self, env: &mut JNIEnv, java: &Java, track: &JObject) {
        if self.get() < 1.0 {
            self.set_volume(env, java, track, 1.0);
        }
    }
}

// ---- AudioTrack ----

/// An AudioTrack opened by Kotlin, written through a direct ByteBuffer over `staging`.
struct JavaTrack {
    track: GlobalRef,
    quiet: Arc<Quiet>,
    buffer: GlobalRef,
    staging: Vec<f32>,
    timestamp: GlobalRef,
    /// The 32-bit play head and timestamp position, unwrapped.
    head: HeadCount,
    stamps: HeadCount,
    /// Last flush or start: an older timestamp describes music that is gone.
    since_ns: i64,
    released: bool,
    rate: u32,
    channels: usize,
    /// `AudioFormat.ENCODING_*`.
    encoding: i32,
}

fn route_delay_us(ms: i32, capacity: i32, rate: u32) -> Option<u64> {
    if ms <= 0 || capacity <= 0 || rate == 0 { return None; }
    Some((ms as u64 * 1000).saturating_sub(capacity as u64 * 1_000_000 / rate as u64))
}

/// Releases a track never released explicitly (writer thread failed or panicked): it holds a mixer slot.
impl Drop for JavaTrack {
    fn drop(&mut self) {
        if !self.released {
            self.release();
        }
    }
}

impl JavaTrack {
    fn void(&mut self, m: impl FnOnce(&TrackMethods) -> JMethodID) {
        let Some((java, mut env)) = env() else { return };
        call_void(&mut env, &self.track, m(&java.track), &[]);
    }

    fn int(&self, m: impl FnOnce(&TrackMethods) -> JMethodID) -> Option<i32> {
        let (java, mut env) = env()?;
        call_int(&mut env, &self.track, m(&java.track), &[])
    }

    /// `getTimestamp`: one from before the last flush or start describes music that is gone.
    fn stamp(&mut self) -> Option<(u64, i64)> {
        let (java, mut env) = env()?;
        let (frames, ns) = read_timestamp(&mut env, java, &self.track, &self.timestamp).filter(|&(_, ns)| ns >= self.since_ns)?;
        Some((self.stamps.read(frames), ns))
    }
}

impl Sink for JavaTrack {
    fn staging(&mut self) -> &mut [f32] {
        &mut self.staging
    }

    fn write(&mut self, from: usize, len: usize) -> Result<usize, i32> {
        let Some((java, mut env)) = env() else { return Ok(0) };
        let (Ok(from), Ok(len)) = (i32::try_from(from), i32::try_from(len)) else { return Ok(0) };
        write_direct(&mut env, java, &self.track, &self.buffer, from, len)
    }

    fn play(&mut self) {
        self.void(|t| t.play);
        self.since_ns = mono_ns();
    }

    fn pause(&mut self) {
        self.void(|t| t.pause);
    }

    fn flush(&mut self) {
        self.void(|t| t.flush);
        (self.head, self.stamps) = (HeadCount::default(), HeadCount::default());
        self.since_ns = mono_ns();
    }

    fn set_volume(&mut self, volume: f32) {
        let Some((java, mut env)) = env() else { return };
        self.quiet.set_volume(&mut env, java, self.track.as_obj(), volume);
    }

    /// Playing: the device's timestamp when it has a fresh one; otherwise the play head, now.
    fn heard(&mut self, playing: bool) -> Option<(u64, i64, bool)> {
        if playing {
            if let Some((frames, ns)) = self.stamp() {
                return Some((frames, ns, true));
            }
        }
        let (java, mut env) = env()?;
        let head = call_int(&mut env, &self.track, java.track.head, &[])?;
        Some((self.head.read(head as u32), mono_ns(), false))
    }

    /// `setBufferSizeInFrames`, then the start threshold (Android 12+) set to a quarter second or the
    /// whole new size if smaller, so a flush while shallow does not wait for more than fits.
    fn resize(&mut self, frames: u64) -> u64 {
        let Some((java, mut env)) = env() else { return frames };
        let asked = frames.min(i32::MAX as u64) as i32;
        let given = match call_int(&mut env, &self.track, java.track.set_buffer_frames, &[JValue::Int(asked).as_jni()]) {
            Some(n) if n > 0 => n,
            other => {
                log(&format!("the AudioTrack kept its size: setBufferSizeInFrames({asked}) answered {other:?}"));
                return call_int(&mut env, &self.track, java.track.buffer_frames, &[]).unwrap_or(asked).max(1) as u64;
            }
        };
        if let Some(m) = java.track.set_start_threshold {
            let threshold = (self.rate as i32 / 4).min(given).max(1);
            call_int(&mut env, &self.track, m, &[JValue::Int(threshold).as_jni()]);
        }
        given as u64
    }

    fn starts_at(&mut self, frames: u64) -> bool {
        let Some((java, mut env)) = env() else { return false };
        let Some(m) = java.track.set_start_threshold else { return false };
        call_int(&mut env, &self.track, m, &[JValue::Int(frames.min(i32::MAX as u64) as i32).as_jni()]).is_some_and(|n| n > 0)
    }

    fn route_latency_us(&self) -> Option<u64> {
        let (java, mut env) = env()?;
        // getLatency reports the entire buffer too, even when it contains no music yet.
        let ms = call_int(&mut env, &self.track, java.track.latency?, &[])?;
        let cap = call_int(&mut env, &self.track, java.track.capacity_frames, &[])?;
        route_delay_us(ms, cap, self.rate)
    }

    /// Min buffer for this format on the current route, the route's latency past the track, and its kind.
    fn route(&mut self) -> Route {
        let Some((java, mut env)) = env() else { return Route::default() };
        let mask = if self.channels == 1 { CHANNEL_OUT_MONO } else { CHANNEL_OUT_STEREO };
        let args = [JValue::Int(self.rate as i32).as_jni(), JValue::Int(mask).as_jni(), JValue::Int(self.encoding).as_jni()];
        let class = <&JClass>::from(java.track.class.as_obj());
        let min_bytes = call_static(&mut env, class, java.track.min_buffer_size, ReturnType::Primitive(Primitive::Int), &args).and_then(|v| v.i().ok());
        let frame = self.channels * match self.encoding {
            ENCODING_PCM_FLOAT => 4,
            ENCODING_PCM_24BIT_PACKED => 3,
            _ => 2,
        };
        let min_frames = min_bytes.filter(|&b| b > 0).map(|b| b as u64 / frame.max(1) as u64);
        let latency_frames = self.route_latency_us().map(|us| us * self.rate as u64 / 1_000_000);
        let device = call(&mut env, &self.track, java.track.routed_device, ReturnType::Object, &[]).and_then(|v| v.l().ok());
        let name = device.filter(|d| !d.is_null()).and_then(|d| {
            let kind = call_int(&mut env, &d, java.track.device_type, &[]);
            let _ = env.delete_local_ref(d);
            kind.map(device_name)
        });
        Route { min_frames, latency_frames, name }
    }

    fn underruns(&mut self) -> Option<u64> {
        self.int(|t| t.underruns).filter(|&n| n >= 0).map(|n| n as u64)
    }

    fn size(&mut self) -> Option<u64> {
        self.int(|t| t.buffer_frames).filter(|&n| n > 0).map(|n| n as u64)
    }

    fn consumed(&mut self) -> Option<u64> {
        let head = self.int(|t| t.head)?;
        Some(self.head.read(head as u32))
    }

    fn release(&mut self) {
        self.void(|t| t.release);
        self.released = true;
    }
}

/// `AudioFormat.CHANNEL_OUT_MONO` and `CHANNEL_OUT_STEREO`.
const CHANNEL_OUT_MONO: i32 = 4;
const CHANNEL_OUT_STEREO: i32 = 12;

/// An `AudioDeviceInfo.TYPE_*` for the log.
fn device_name(kind: i32) -> &'static str {
    match kind {
        1 => "the earpiece",
        2 => "the phone speaker",
        3..=5 => "wired headphones",
        7 | 8 | 26 | 27 | 30 => "Bluetooth",
        23 => "a hearing aid",
        9 | 10 => "HDMI",
        11 | 12 | 22 => "USB",
        _ => "this output",
    }
}

/// `AudioTrack.WRITE_NON_BLOCKING`.
const WRITE_NON_BLOCKING: i32 = 1;
/// `AudioTrack.ERROR_DEAD_OBJECT`.
const ERROR_DEAD_OBJECT: i32 = -6;
/// `AudioFormat.ENCODING_*`.
const ENCODING_PCM_16BIT: i32 = 2;
const ENCODING_PCM_FLOAT: i32 = 4;
const ENCODING_PCM_24BIT_PACKED: i32 = 21;
const ENCODING_MP3: i32 = 9;
const ENCODING_AAC_LC: i32 = 10;
const ENCODING_OPUS: i32 = 20;

// ---- offloaded AudioTrack ----

/// The offloaded track's `StreamEventCallback` flags (set by [`offload_event`]) and the engine thread to wake.
#[derive(Default)]
struct OffloadEvents {
    /// `onDataRequest` since the engine last asked.
    wants: AtomicBool,
    /// `onPresentationEnded`.
    ended: AtomicBool,
    /// `onTearDown`.
    torn: AtomicBool,
    engine: Mutex<Option<Thread>>,
}

impl OffloadEvents {
    fn wake(&self) {
        if let Some(t) = &*self.engine.lock() {
            t.unpark();
        }
    }
}

/// Most bytes one write to the offloaded track moves.
const OFFLOAD_CHUNK: usize = 320 * 1024;

/// An AudioTrack opened for offload, fed compressed packets from the engine thread through a direct
/// ByteBuffer over `staging`.
struct JavaOffload {
    bridge: Bridge,
    events: Arc<OffloadEvents>,
    quiet: Arc<Quiet>,
    open: Option<OpenTrack>,
    /// Made once and never resized, so it outlives every buffer over it.
    staging: Vec<u8>,
    timestamp: Option<GlobalRef>,
    /// The platform's answer for each format asked about, for the log.
    said: Vec<(Coded, String)>,
}

/// An open offloaded AudioTrack.
struct OpenTrack {
    track: GlobalRef,
    /// A direct buffer over the staging memory.
    buffer: GlobalRef,
    /// Its buffer size in bytes: no write moves more.
    held: usize,
    rate: u32,
    /// The last timestamp read.
    stamp: Option<Stamp>,
    playing: bool,
    /// Last open, flush or play: older timestamps are ignored.
    since_ns: i64,
    /// The play head and timestamp position past the platform's 32 bits.
    head: HeadCount,
    stamps: HeadCount,
}

#[derive(Clone, Copy)]
struct Stamp {
    frames: u64,
    /// When, as the platform gives it (CLOCK_MONOTONIC): which reading is newer.
    ns: i64,
    /// When, on the clock music plays by ([`nori_engine::music_us`]): run on from here. CLOCK_MONOTONIC
    /// stops while the device sleeps, and an offloaded track plays on through the sleep.
    at_us: i64,
    /// Given by the platform since playback last started: only a fresh one is extrapolated by the clock.
    fresh: bool,
}

impl Stamp {
    /// The platform's reading of `frames` at `ns` (CLOCK_MONOTONIC), placed on the music clock as read now.
    fn given(frames: u64, ns: i64) -> Stamp {
        let at_us = nori_engine::music_us() - (mono_ns() - ns).max(0) / 1_000;
        Stamp { frames, ns, at_us, fresh: true }
    }
}

impl OpenTrack {
    /// The last timestamp, extrapolated by the clock while playing and fresh.
    fn stamped_now(&self) -> Option<u64> {
        let Stamp { frames, at_us, fresh, .. } = self.stamp?;
        if !self.playing || !fresh {
            return Some(frames);
        }
        let run = (nori_engine::music_us() - at_us).max(0) as u128 * self.rate as u128 / 1_000_000;
        Some(frames + run as u64)
    }

    /// Holds the position now until the platform gives a timestamp again.
    fn hold(&mut self) {
        self.stamp = self.stamped_now().map(|frames| Stamp { frames, ns: mono_ns(), at_us: nori_engine::music_us(), fresh: false });
    }
}

impl JavaOffload {
    fn new(bridge: Bridge, events: Arc<OffloadEvents>, quiet: Arc<Quiet>) -> JavaOffload {
        JavaOffload { bridge, events, quiet, open: None, staging: Vec::new(), timestamp: None, said: Vec::new() }
    }

    fn void(&mut self, m: impl FnOnce(&Java) -> JMethodID) {
        let Some(open) = &self.open else { return };
        let Some((java, mut env)) = env() else { return };
        call_void(&mut env, &open.track, m(java), &[]);
    }
}

/// The AudioTrack encoding of `c`; none for FLAC, which no phone offloads.
fn encoding_of(c: Coding) -> Option<i32> {
    match c {
        Coding::Mp3 => Some(ENCODING_MP3),
        Coding::Aac => Some(ENCODING_AAC_LC),
        Coding::Opus => Some(ENCODING_OPUS),
        Coding::Flac => None,
    }
}

/// Decodes `RustBridge.offloadSupport`'s answer as media3 1.11 reads the platform
/// (`DefaultAudioOffloadSupportProvider`). High byte: the API used (3 `getDirectPlaybackSupport`,
/// Android 13+; 2 `getPlaybackOffloadSupport`, 12; 1 `isOffloadedPlaybackSupported`, 10-11); low byte: its
/// answer; -1: not asked. Gapless only from 13 on, as in media3 (b/191950723).
fn offload_support(answer: i32) -> (Support, String) {
    if answer < 0 {
        return (Support::No, "the platform could not be asked".into());
    }
    let (call, v) = (answer >> 8, answer & 0xFF);
    match call {
        3 => {
            let (support, name) = match v & 3 {
                3 => (Support::Gapless, "OFFLOAD_GAPLESS_SUPPORTED"),
                1 => (Support::Plain, "OFFLOAD_SUPPORTED"),
                _ => (Support::No, "NOT_SUPPORTED"),
            };
            let bitstream = if v & 4 != 0 { " | BITSTREAM_SUPPORTED" } else { "" };
            (support, format!("getDirectPlaybackSupport: {name}{bitstream}"))
        }
        2 => match v {
            0 => (Support::No, "getPlaybackOffloadSupport: NOT_SUPPORTED".into()),
            2 => (Support::Plain, "getPlaybackOffloadSupport: GAPLESS_SUPPORTED, taken as without gaps before Android 13".into()),
            _ => (Support::Plain, "getPlaybackOffloadSupport: SUPPORTED".into()),
        },
        _ if v != 0 => (Support::Plain, "isOffloadedPlaybackSupported: true, which says nothing of gaps".into()),
        _ => (Support::No, "isOffloadedPlaybackSupported: false".into()),
    }
}

impl OffloadOutput for JavaOffload {
    fn supports(&mut self, coded: Coded) -> Support {
        let (Some(encoding), Some((java, mut env))) = (encoding_of(coded.coding), env()) else { return Support::No };
        let args = [JValue::Int(encoding).as_jni(), JValue::Int(coded.rate as i32).as_jni(), JValue::Int(coded.channels as i32).as_jni()];
        let answer = call(&mut env, self.bridge.obj(), java.offload_support, ReturnType::Primitive(Primitive::Int), &args).and_then(|v| v.i().ok()).unwrap_or(-1);
        let (s, words) = offload_support(answer);
        log(&format!("offload of {} at {} Hz x{}: {words}: {s:?}", coded.coding.name(), coded.rate, coded.channels));
        self.said.retain(|(c, _)| *c != coded);
        self.said.push((coded, words));
        s
    }

    fn said(&mut self, coded: Coded) -> Option<String> {
        self.said.iter().find(|(c, _)| *c == coded).map(|(_, w)| w.clone())
    }

    fn open(&mut self, coded: Coded, bytes: usize) -> Result<usize, String> {
        self.close();
        let encoding = encoding_of(coded.coding).ok_or("no phone offloads FLAC")?;
        let (java, mut env) = env().ok_or("no JVM")?;
        if java.offload.is_none() {
            return Err("no offload before Android 10".into());
        }
        if self.staging.is_empty() {
            self.staging = vec![0u8; OFFLOAD_CHUNK];
        }
        let (staging, bridge) = (self.staging.as_mut_ptr(), &self.bridge);
        let opened = env.with_local_frame(4, |env| -> jni::errors::Result<Option<(GlobalRef, GlobalRef, usize)>> {
            let args = [
                JValue::Int(encoding).as_jni(),
                JValue::Int(coded.rate as i32).as_jni(),
                JValue::Int(coded.channels as i32).as_jni(),
                JValue::Int(bytes.min(i32::MAX as usize) as i32).as_jni(),
            ];
            // SAFETY: RustBridge.openOffload(int, int, int, int), looked up with this signature.
            let track = unsafe { env.call_method_unchecked(bridge.obj(), java.open_offload, ReturnType::Object, &args) }?.l()?;
            if track.is_null() {
                return Ok(None);
            }
            // A compressed track counts its buffer in bytes.
            let held = call_int(env, &track, java.track.buffer_frames, &[]).unwrap_or(0).max(0) as usize;
            // SAFETY: `staging` outlives every buffer over it ([`JavaOffload::staging`]).
            let buffer = unsafe { env.new_direct_byte_buffer(staging, OFFLOAD_CHUNK) }?;
            Ok(Some((env.new_global_ref(&track)?, env.new_global_ref(&buffer)?, held)))
        });
        cleared(&mut env);
        let Ok(Some((track, buffer, held))) = opened else { return Err("the offloaded AudioTrack would not open".into()) };
        self.quiet.opened(&mut env, java, track.as_obj());
        let held = if held > 0 { held } else { bytes };
        self.open = Some(OpenTrack { track, buffer, held, rate: coded.rate.max(1), stamp: None, playing: false, since_ns: mono_ns(), head: HeadCount::default(), stamps: HeadCount::default() });
        if self.timestamp.is_none() {
            // SAFETY: AudioTimestamp's no-argument constructor.
            let made = unsafe { env.new_object_unchecked(<&JClass>::from(java.timestamp.as_obj()), java.timestamp_new, &[]) };
            self.timestamp = made.and_then(|t| env.new_global_ref(t)).ok();
            cleared(&mut env);
        }
        self.events.torn.store(false, Ordering::Release);
        self.events.ended.store(false, Ordering::Release);
        self.events.wants.store(false, Ordering::Release);
        *self.events.engine.lock() = Some(std::thread::current());
        log(&format!("offloaded {:?} track: {} KB of the {} KB asked", coded.coding, held / 1024, bytes / 1024));
        Ok(held)
    }

    fn write(&mut self, data: &[u8], _frames: u64) -> Result<usize, i32> {
        let Some(open) = &self.open else { return Err(ERROR_DEAD_OBJECT) };
        let Some((java, mut env)) = env() else { return Ok(0) };
        let mut done = 0;
        while done < data.len() {
            let n = (data.len() - done).min(self.staging.len()).min(open.held.max(1));
            self.staging[..n].copy_from_slice(&data[done..done + n]);
            let k = match write_direct(&mut env, java, &open.track, &open.buffer, 0, n as i32) {
                Ok(k) => k.min(n),
                // Bytes taken before the error count; the error surfaces on the next write.
                Err(_) if done > 0 => return Ok(done),
                Err(code) => return Err(code),
            };
            done += k;
            if k < n {
                break;
            }
        }
        Ok(done)
    }

    fn delay_padding(&mut self, delay: u32, padding: u32) {
        let (Some(open), Some((java, mut env))) = (&self.open, env()) else { return };
        let Some(m) = java.offload.as_ref().map(|o| o.delay_padding) else { return };
        let args = [JValue::Int(delay.min(i32::MAX as u32) as i32).as_jni(), JValue::Int(padding.min(i32::MAX as u32) as i32).as_jni()];
        call_void(&mut env, &open.track, m, &args);
    }

    /// `setOffloadEndOfStream` throws unless playing: false then, and the engine retries once it plays.
    fn end_of_stream(&mut self) -> bool {
        // A previous end of stream's presentation is not this one's.
        self.events.ended.store(false, Ordering::Release);
        let (Some(open), Some((java, mut env))) = (&self.open, env()) else { return false };
        let Some(m) = java.offload.as_ref().map(|o| o.end_of_stream) else { return false };
        call_void(&mut env, &open.track, m, &[])
    }

    fn play(&mut self) {
        self.void(|j| j.track.play);
        let Some(open) = &mut self.open else { return };
        // Hold the paused position until the platform gives a timestamp for this play.
        open.hold();
        open.playing = true;
        open.since_ns = mono_ns();
    }

    fn pause(&mut self) {
        self.void(|j| j.track.pause);
        let Some(open) = &mut self.open else { return };
        open.hold();
        open.playing = false;
    }

    fn flush(&mut self) {
        self.events.ended.store(false, Ordering::Release);
        self.void(|j| j.track.flush);
        let Some(open) = &mut self.open else { return };
        (open.stamp, open.head, open.stamps) = (None, HeadCount::default(), HeadCount::default());
        open.since_ns = mono_ns();
    }

    fn set_volume(&mut self, volume: f32) {
        let (Some(open), Some((java, mut env))) = (&self.open, env()) else { return };
        self.quiet.set_volume(&mut env, java, &open.track, volume);
    }

    /// Frames presented since open or flush (restarts at a gapless join). None when the call failed, which
    /// the engine must not read as 0.
    fn head(&mut self) -> Option<u64> {
        let (Some(open), Some((java, mut env))) = (&mut self.open, env()) else { return None };
        call_int(&mut env, &open.track, java.track.head, &[]).map(|raw| open.head.read(raw as u32))
    }

    /// `getTimestamp`, which works where an offloaded play head does not (Galaxy S22), extrapolated by the
    /// clock between readings as media3 does.
    fn timestamp(&mut self) -> Option<u64> {
        let open = self.open.as_mut()?;
        if open.playing {
            if let (Some(stamp), Some((java, mut env))) = (&self.timestamp, env()) {
                // Only a reading taken after the last open/flush/play and not in the future is a new anchor
                // (the platform may return a stale one after a flush).
                if let Some((frames, ns)) = read_timestamp(&mut env, java, &open.track, stamp).filter(|&(_, ns)| ns > open.since_ns && ns <= mono_ns()) {
                    if open.stamp.is_none_or(|last| !last.fresh || ns > last.ns) {
                        open.stamp = Some(Stamp::given(open.stamps.read(frames), ns));
                    }
                }
            }
        }
        open.stamped_now()
    }

    fn timestamp_anchor(&self) -> Option<u64> {
        Some(self.open.as_ref()?.stamp?.frames)
    }

    fn data_requested(&mut self) -> bool {
        self.events.wants.swap(false, Ordering::AcqRel)
    }

    fn restarts_at_joins(&self) -> bool {
        true
    }

    fn presented(&mut self) -> bool {
        self.events.ended.load(Ordering::Acquire)
    }

    fn torn_down(&mut self) -> bool {
        self.events.torn.load(Ordering::Acquire)
    }

    /// Logged, and an "offload" event on the perf timeline.
    fn note(&mut self, what: &str) {
        log(&format!("offload: {what}"));
        let wall_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        nori_perf::perf_log::perf_note(wall_ms, nori_perf::perf_log::PerfNote::Offload { detail: what.to_string() });
    }

    fn close(&mut self) {
        if self.open.is_some() {
            self.void(|j| j.track.release);
            log("offloaded track released");
        }
        self.open = None;
    }
}

impl Drop for JavaOffload {
    fn drop(&mut self) {
        self.close();
    }
}

/// Opens AudioTracks through `RustBridge.openTrack`.
struct JavaOpener {
    bridge: Bridge,
    quiet: Arc<Quiet>,
    /// API level: before 31 a track has no start threshold and starts only once full.
    sdk: i32,
    shared: Arc<Shared>,
    /// A 24-bit track was refused.
    narrow: bool,
}

/// `adb shell setprop debug.nori.track_bits 16` keeps music in 16 bits from the next track on, to compare the
/// battery with.
#[cfg(target_os = "android")]
fn asked_narrow() -> bool {
    let mut value = [0 as libc::c_char; libc::PROP_VALUE_MAX as usize];
    // SAFETY: a name ending in NUL, and room for the longest value.
    let n = unsafe { libc::__system_property_get(c"debug.nori.track_bits".as_ptr(), value.as_mut_ptr()) };
    n == 2 && [value[0], value[1]] == [b'1' as libc::c_char, b'6' as libc::c_char]
}

#[cfg(not(target_os = "android"))]
fn asked_narrow() -> bool {
    false
}

impl Opener for JavaOpener {
    fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
        let (java, mut env) = env().ok_or("no JVM")?;
        let encoding = match samples {
            Samples::Float => ENCODING_PCM_FLOAT,
            Samples::Bits24 => ENCODING_PCM_24BIT_PACKED,
            Samples::Bits16 => ENCODING_PCM_16BIT,
        };
        let opened = env.with_local_frame(8, |env| -> jni::errors::Result<Result<Opened, String>> {
            let args = [
                JValue::Int(format.rate as i32).as_jni(),
                JValue::Int(format.channels as i32).as_jni(),
                JValue::Int(encoding).as_jni(),
                JValue::Int(frames.min(i32::MAX as u64) as i32).as_jni(),
                JValue::Bool((samples == Samples::Bits24 && format.bits == 0) as jboolean).as_jni(),
            ];
            let track = call(env, self.bridge.obj(), java.open_track, ReturnType::Object, &args).and_then(|v| v.l().ok());
            let Some(track) = track.filter(|t| !t.is_null()) else { return Ok(Err("the AudioTrack would not open".into())) };
            self.quiet.opened(env, java, &track);
            let frames = call_int(env, &track, java.track.buffer_frames, &[]).unwrap_or(0).max(0) as u64;
            const POWER_SAVING: i32 = 2;
            let deep = call_int(env, &track, java.track.performance_mode, &[]) == Some(POWER_SAVING);
            let mut staging = vec![0f32; CHUNK_BYTES / 4];
            // SAFETY: `staging` moves into the sink with the buffer, never resized, for as long as the buffer lives.
            let buffer = unsafe { env.new_direct_byte_buffer(staging.as_mut_ptr() as *mut u8, CHUNK_BYTES) }?;
            // SAFETY: AudioTimestamp's no-argument constructor.
            let timestamp = unsafe { env.new_object_unchecked(<&JClass>::from(java.timestamp.as_obj()), java.timestamp_new, &[]) }?;
            let sink = JavaTrack {
                track: env.new_global_ref(&track)?,
                quiet: self.quiet.clone(),
                buffer: env.new_global_ref(&buffer)?,
                staging,
                timestamp: env.new_global_ref(&timestamp)?,
                head: HeadCount::default(),
                stamps: HeadCount::default(),
                since_ns: mono_ns(),
                released: false,
                rate: format.rate,
                channels: format.channels,
                encoding,
            };
            Ok(Ok(Opened { sink: Box::new(sink), frames, starts_full: self.sdk < 31, samples, deep }))
        });
        cleared(&mut env);
        opened.map_err(|e| e.to_string())?
    }

    /// From Android 12, but for USB.
    fn wide(&mut self) -> bool {
        self.sdk >= 31 && !self.narrow && !self.shared.usb.load(Ordering::Relaxed) && !asked_narrow()
    }

    fn not_wide(&mut self) {
        self.narrow = true;
    }

    /// `getNativeOutputSampleRate`: of the output `STREAM_MUSIC` goes to now.
    fn mixer_rate(&mut self) -> u32 {
        const STREAM_MUSIC: i32 = 3;
        let Some((java, mut env)) = env() else { return 0 };
        let class = <&JClass>::from(java.track.class.as_obj());
        let rate = call_static(&mut env, class, java.track.native_rate, ReturnType::Primitive(Primitive::Int), &[JValue::Int(STREAM_MUSIC).as_jni()]);
        let rate = rate.and_then(|v| v.i().ok()).unwrap_or(0).max(0) as u32;
        log(&format!("the output mixes at {rate} Hz"));
        rate
    }
}

// ---- song bytes ----

/// A song's bytes through Kotlin's data sources under the core's cache key. Takes the song over from the
/// fetch-ahead first ([`Ahead::take_over`]) so it crosses the network once.
struct JavaBytes {
    bridge: Bridge,
    /// Empty for radio.
    key: String,
    ahead: Arc<Ahead>,
}

impl ByteSource for JavaBytes {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        self.open_cancellable(url, None, from, &Cancel::new())
    }

    fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        if !self.key.is_empty() {
            self.ahead.take_over(&self.key);
        }
        open_java(&self.bridge, url, &self.key, from, None, cancel)
    }

    fn open_part(&self, url: &str, _key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        if !self.key.is_empty() {
            self.ahead.take_over(&self.key);
        }
        open_java(&self.bridge, url, &self.key, from, Some(end), cancel)
    }

    /// Under no key: Kotlin's network alone.
    fn open_plain(&self, url: &str, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        open_java(&self.bridge, url, "", from, None, cancel)
    }

    /// A radio stream through `RustBridge.openLive` (uncached, ICY metadata on); also returns `icy-metaint`.
    fn open_live(&self, url: &str, cancel: &Cancel) -> Result<(Body, Option<usize>), String> {
        let ticket = self.bridge.ticket(cancel);
        let (java, mut env) = env().ok_or("no JVM")?;
        let body = env.with_local_frame(4, |env| -> jni::errors::Result<Option<(JavaBody, i32)>> {
            let url = env.new_string(url)?;
            let args = [JValue::Object(&url).as_jni(), JValue::Long(ticket).as_jni()];
            // SAFETY: RustBridge.openLive(String, long), looked up with this signature.
            let body = unsafe { env.call_method_unchecked(self.bridge.obj(), java.open_live, ReturnType::Object, &args) }?.l()?;
            if body.is_null() {
                return Ok(None);
            }
            let icy = env.get_field_unchecked(&body, java.body_icy, ReturnType::Primitive(Primitive::Int))?.i()?;
            Ok(Some((JavaBody::new(env, java, &body)?, icy)))
        });
        cleared(&mut env);
        match body {
            Ok(Some((body, icy))) => {
                log(&format!("a station's stream opens, announcements every {icy} bytes"));
                Ok((Body { start: 0, len: None, reader: Box::new(body) }, (icy > 0).then_some(icy as usize)))
            }
            _ => Err("the station's stream would not come".into()),
        }
    }

    /// Drops an unusable copy from media3's stream cache.
    fn forget(&self, _url: &str) -> bool {
        if self.key.is_empty() {
            return false;
        }
        let said = cache_words(&self.bridge, &self.key, |j| j.forget).unwrap_or_else(|| "Kotlin could not be asked".into());
        log(&format!("{}: the stream cache copy is fetched anew ({said})", self.key));
        true
    }

    fn files(&self, _url: &str) -> Option<Vec<PathBuf>> {
        if self.key.is_empty() {
            return None;
        }
        cache_files(&self.bridge, &self.key, |j| j.streamed)
    }

    fn written(&self, _url: &str, _key: Option<&str>) -> Option<Written> {
        written_file(&self.bridge, &self.key)
    }
}

/// The file media3 is writing `key`'s bytes to (`RustBridge.written(key)`), if any.
fn written_file(bridge: &Bridge, key: &str) -> Option<Written> {
    /// media3 holds up to this many bytes back (`WrittenFiles.LATE`).
    const LATE: u64 = 20 << 10;
    if key.is_empty() {
        return None;
    }
    let said = cache_files(bridge, key, |j| j.written)?;
    let [path, from] = said.try_into().ok()?;
    Some(Written { path, from: from.to_str()?.parse().ok()?, late: LATE })
}

/// `RustBridge.open` from byte `from` (download, then stream cache, then network; what is read is cached
/// under `key`). `cancel` calls `RustBridge.cancel`, which fails a pending open or read at once.
/// `url`'s bytes `from` on, up to `end` (exclusive) when given, through `RustBridge.open`.
fn open_java(bridge: &Bridge, url: &str, key: &str, from: u64, end: Option<u64>, cancel: &Cancel) -> Result<Body, OpenError> {
    let ticket = bridge.ticket(cancel);
    let (java, mut env) = env().ok_or("no JVM")?;
    let body = env.with_local_frame(6, |env| -> jni::errors::Result<Option<Result<(JavaBody, i64), OpenError>>> {
        let (url, key) = (env.new_string(url)?, env.new_string(key)?);
        let end = end.map_or(-1, |e| e as i64);
        let args = [JValue::Object(&url).as_jni(), JValue::Object(&key).as_jni(), JValue::Long(from as i64).as_jni(), JValue::Long(end).as_jni(), JValue::Long(ticket).as_jni()];
        // SAFETY: RustBridge.open(String, String, long, long, long), looked up with this signature.
        let body = unsafe { env.call_method_unchecked(bridge.obj(), java.open, ReturnType::Object, &args) }?.l()?;
        if body.is_null() {
            return Ok(None);
        }
        let length = env.get_field_unchecked(&body, java.body_length, ReturnType::Primitive(Primitive::Long))?.j()?;
        // Range past the end: no body; `length` is the song's when the server said it.
        if env.get_field_unchecked(&body, java.body_past, ReturnType::Primitive(Primitive::Boolean))?.z()? {
            return Ok(Some(Err(OpenError::PastEnd { len: (length >= 0).then_some(length as u64) })));
        }
        let status = env.get_field_unchecked(&body, java.body_status, ReturnType::Primitive(Primitive::Int))?.i()?;
        if status > 0 {
            return Ok(Some(Err(OpenError::Status(status.min(u16::MAX as i32) as u16))));
        }
        if env.get_field_unchecked(&body, java.body_refused, ReturnType::Primitive(Primitive::Boolean))?.z()? {
            return Ok(Some(Err(OpenError::stream_response())));
        }
        Ok(Some(Ok((JavaBody::new(env, java, &body)?, length))))
    });
    cleared(&mut env);
    match body {
        Ok(Some(Err(e))) => {
            log(&format!("{key} from byte {from}: {e}"));
            Err(e)
        }
        Ok(Some(Ok((body, length)))) => {
            log(&format!("{key} from byte {from}: {} bytes come", if length >= 0 { length.to_string() } else { "unknown".into() }));
            Ok(Body { start: from, len: (length >= 0).then(|| from + length as u64), reader: Box::new(body) })
        }
        _ => Err("the song's bytes would not come".into()),
    }
}

// ---- fetching ahead ----

/// The fetch-ahead's byte source: `RustBridge.open` under the key it is given.
struct AheadBytes(Bridge);

impl ByteSource for AheadBytes {
    fn open(&self, _url: &str, _from: u64) -> Result<Body, OpenError> {
        Err("asked without its cache key".into())
    }

    fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        match key {
            Some(key) => open_java(&self.0, url, key, from, None, cancel),
            None => Err("asked without its cache key".into()),
        }
    }

    fn open_part(&self, url: &str, key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        match key {
            Some(key) => open_java(&self.0, url, key, from, Some(end), cancel),
            None => Err("asked without its cache key".into()),
        }
    }

    fn open_plain(&self, url: &str, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        open_java(&self.0, url, "", from, None, cancel)
    }

    fn written(&self, _url: &str, key: Option<&str>) -> Option<Written> {
        written_file(&self.0, key?)
    }
}

/// media3's stream cache, which stores what [`AheadBytes`] reads by itself; `kept`/`busy` ask Kotlin.
struct Media3Cache(Bridge);

impl Media3Cache {
    fn ask(&self, key: &str, method: fn(&Java) -> JMethodID) -> Option<bool> {
        let (java, mut env) = env()?;
        let answer = env.with_local_frame(2, |env| -> jni::errors::Result<Option<bool>> {
            let key = env.new_string(key)?;
            Ok(call(env, self.0.obj(), method(java), ReturnType::Primitive(Primitive::Boolean), &[JValue::Object(&key).as_jni()]).and_then(|v| v.z().ok()))
        });
        cleared(&mut env);
        answer.ok().flatten()
    }
}

impl Keeping for Media3Cache {
    /// Unknown counts as kept: nothing is fetched on a guess.
    fn kept(&self, key: &str) -> bool {
        self.ask(key, |j| j.kept).unwrap_or(true)
    }

    fn busy(&self, key: &str) -> bool {
        self.ask(key, |j| j.busy).unwrap_or(true)
    }

    fn entry(&self, _key: &str) -> Option<Box<dyn Entry>> {
        Some(Box::new(Counted(0)))
    }
}

/// An entry media3 writes itself: only counted here.
struct Counted(u64);

impl Entry for Counted {
    fn write(&mut self, from: u64, bytes: &[u8]) -> bool {
        if from != self.0 {
            return false;
        }
        self.0 += bytes.len() as u64;
        true
    }

    fn written(&self) -> u64 {
        self.0
    }

    fn finish(self: Box<Self>, len: u64) -> bool {
        self.0 == len
    }
}

/// `RustBridge.downloaded(key)` / `streamed(key)` / `cached(key)` / `written(key)`: the files that hold all of `key` in the download or
/// stream cache, in order; None while any of it is missing.
fn cache_files(bridge: &Bridge, key: &str, method: fn(&Java) -> JMethodID) -> Option<Vec<PathBuf>> {
    let (java, mut env) = env()?;
    let files = env.with_local_frame(4, |env| -> jni::errors::Result<Option<Vec<PathBuf>>> {
        let key = env.new_string(key)?;
        // SAFETY: RustBridge.downloaded(String) / streamed(String) / cached(String): String[], looked up with this signature.
        let files = unsafe { env.call_method_unchecked(bridge.obj(), method(java), ReturnType::Array, &[JValue::Object(&key).as_jni()]) }?.l()?;
        if files.is_null() {
            return Ok(None);
        }
        let files = JObjectArray::from(files);
        let mut out = Vec::new();
        for k in 0..env.get_array_length(&files)? {
            let file = JString::from(env.get_object_array_element(&files, k)?);
            out.push(PathBuf::from(String::from(env.get_string(&file)?)));
            env.delete_local_ref(file)?;
        }
        Ok(Some(out))
    });
    cleared(&mut env);
    files.ok().flatten()
}

/// MediaStore can provide a direct descriptor, avoiding shared-storage path
/// mediation on every read. Kotlin transfers ownership exactly once via detachFd.
#[cfg(unix)]
fn public_download(bridge: &Bridge, key: &str) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    let (java, mut env) = env()?;
    let result = env.with_local_frame(2, |env| -> jni::errors::Result<Option<std::fs::File>> {
        let key = env.new_string(key)?;
        let fd = call_int(env, bridge.obj(), java.open_public, &[JValue::Object(&key).as_jni()]);
        // SAFETY: openPublic returns an owned descriptor or -1 on failure.
        Ok(fd.filter(|&fd| fd >= 0).map(|fd| unsafe { std::fs::File::from_raw_fd(fd) }))
    });
    cleared(&mut env);
    result.ok().flatten()
}

#[cfg(not(unix))]
fn public_download(_: &Bridge, _: &str) -> Option<std::fs::File> {
    None
}

/// `RustBridge.disk(key)` / `forget(key)`: Kotlin's description of the stream cache entry (and, for
/// `forget`, removes it). None when Kotlin could not be asked.
fn cache_words(bridge: &Bridge, key: &str, method: fn(&Java) -> JMethodID) -> Option<String> {
    let (java, mut env) = env()?;
    let words = env.with_local_frame(4, |env| -> jni::errors::Result<String> {
        let key = env.new_string(key)?;
        // SAFETY: RustBridge.disk(String) / forget(String): String, looked up with this signature.
        let said = unsafe { env.call_method_unchecked(bridge.obj(), method(java), ReturnType::Object, &[JValue::Object(&key).as_jni()]) }?.l()?;
        if said.is_null() {
            return Ok(String::new());
        }
        Ok(env.get_string(&JString::from(said))?.into())
    });
    cleared(&mut env);
    words.ok()
}

/// Forwards each engine wake's observations to the perf build's invariant checks, only while they run;
/// songs resolve through the client in use for what the stream cache holds of them.
struct PerfWatch {
    current: Arc<CurrentClient>,
    bridge: Bridge,
}

impl PerfWatch {
    /// What the stream cache holds of song `id`, for the perf build's silent-break report.
    fn disk_words(&self, id: &str) -> String {
        let key = ItemKey::from_text(id);
        let Some(target) = self.current.get().and_then(|c| c.resolve_now(&key)) else { return format!("{id}: no server to resolve it") };
        if self.current.get().is_some_and(|c| target.key == c.core().download_key(&key)) {
            return format!("{id}: downloaded");
        }
        cache_words(&self.bridge, &target.key, |j| j.disk).unwrap_or_else(|| format!("{}: Kotlin could not be asked", target.key))
    }
}

impl nori_engine::watch::Watch for PerfWatch {
    fn wanted(&self) -> bool {
        nori_perf::invariants::on()
    }

    fn seen(&self, s: &nori_engine::watch::Seen) {
        nori_perf::invariants::engine_seen(&nori_perf::invariants::EngineLook {
            now_ms: s.now_ms,
            playing: s.playing,
            offloaded: s.offloaded,
            index: s.index,
            id: s.id.as_ref().map(|k| k.text()).as_deref(),
            position_ms: s.position_ms,
            in_output_ms: s.in_output_ms,
            quiet_ms: s.quiet_ms,
            output_open: s.output_open,
            state: &s.state,
        }, &|id| self.disk_words(id))
    }
}

/// A `RustBody`: reads through `read(int)` and its `buffer` field; closed on drop.
/// A Kotlin `RustBody` and the array its reads fill, fixed for its life.
struct JavaBody {
    body: GlobalRef,
    buffer: GlobalRef,
}

impl JavaBody {
    fn new(env: &mut JNIEnv, java: &Java, body: &JObject) -> jni::errors::Result<JavaBody> {
        let buffer = env.get_field_unchecked(body, java.body_buffer, ReturnType::Array)?.l()?;
        Ok(JavaBody { body: env.new_global_ref(body)?, buffer: env.new_global_ref(&buffer)? })
    }
}

impl Read for JavaBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (java, mut env) = env().ok_or_else(|| io::Error::other("no JVM"))?;
        let max = buf.len().min(i32::MAX as usize) as i32;
        let n = match call_int(&mut env, &self.body, java.body_read, &[JValue::Int(max).as_jni()]) {
            Some(-1) => return Ok(0),
            Some(n) if n > 0 => (n as usize).min(buf.len()),
            _ => return Err(io::Error::other("the song's bytes stopped coming")),
        };
        let array = <&JByteArray>::from(self.buffer.as_obj());
        // SAFETY: i8 and u8 have the same size and alignment, and the slice is the caller's.
        let into = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut i8, n) };
        let copied = env.get_byte_array_region(array, 0, into);
        cleared(&mut env);
        copied.map(|_| n).map_err(|e| io::Error::other(e.to_string()))
    }
}

impl Drop for JavaBody {
    fn drop(&mut self) {
        if let Some((java, mut env)) = env() {
            call_void(&mut env, &self.body, java.body_close, &[]);
        }
    }
}

// ---- library ----

/// Songs open at the URL and cache key the client in use resolves, radio stations at the address the
/// queue holds for them.
struct AndroidLibrary {
    bridge: Bridge,
    queue: Arc<nori_core::queue::Session>,
    current: Arc<CurrentClient>,
    analyses: Arc<Analyses>,
    ahead: Arc<Ahead>,
}

impl AndroidLibrary {
    fn locate_song(&self, id: &ItemKey, client: Arc<nori_core::client::Client>, try_file: bool) -> Result<Located, String> {
        let song = self.queue.song(id);
        let duration_ms = song.as_ref().map(|s| s.duration as i64 * 1000).filter(|&d| d > 0);
        // Format hint from a transcoded stream's key; a download (`dl:<name>`) may be transcoded too, so its
        // file is sniffed instead.
        if let Some(file) = try_file.then(|| client.file_of(id)).flatten() {
            log(&format!("{id} opens from its file"));
            return Ok(Located { hint: Some(file.extension()), source: Source::Opened(Arc::new(move || file.open())), duration_ms, estimated: false, from_second: None });
        }
        let (target, check) = client.resolve_playback(id).ok_or("a song of a source the profile does not have")?;
        let download = target.key == client.core().download_key(id);
        // A finished download is read from its files, not copied into memory.
        if let Some(files) = download.then(|| cache_files(&self.bridge, &target.key, |j| j.downloaded)).flatten() {
            log(&format!("{id} opens from its download's {} files", files.len()));
            // Private Media3 spans always end in .exo. Public tracks have the audio extension.
            let hint = (files.len() == 1).then(|| files[0].extension()).flatten()
                .filter(|ext| *ext != "exo").map(|ext| ext.to_string_lossy().into_owned());
            let source = if hint.is_some() {
                let bridge = self.bridge.clone();
                let key = target.key;
                Source::Download {
                    path: files[0].clone(),
                    open: Arc::new(move || {
                        let file = public_download(&bridge, &key).ok_or(std::io::ErrorKind::NotFound)?;
                        let len = file.metadata()?.len();
                        Ok(Box::new(nori_engine::pieces::Pieces::new(vec![(file, len)])))
                    }),
                }
            } else {
                Source::File(files)
            };
            return Ok(Located { source, hint, duration_ms, estimated: false, from_second: None });
        }
        let downloaded = client.core().transfers().held().state(id) == nori_core::transfers::HeldState::Done;
        let hint = if download {
            None
        } else {
            key_format(&target.key)
                .or_else(|| (!downloaded).then(|| song.map(|s| s.suffix)).flatten())
                .filter(|s| !s.is_empty())
        };
        let files = (!download).then(|| cache_files(&self.bridge, &target.key, |j| j.streamed)).flatten();
        let bytes = resolving(&client, Arc::new(JavaBytes { bridge: self.bridge.clone(), key: target.key.clone(), ahead: self.ahead.clone() }));
        let bytes = checked_stream(&client, bytes, check);
        // So is a song already whole in the stream cache (fetched ahead): streamed again, it was read back
        // through JNI into memory.
        let source = if let Some(files) = files {
            log(&format!("{id} opens from the {} files it was fetched into", files.len()));
            Source::CachedFiles { url: target.url, bytes, files }
        } else {
            log(&format!("{id} opens from {} as {}", target.key, hint.as_deref().unwrap_or("whatever it is")));
            Source::Url { url: target.url, bytes }
        };
        Ok(Located { source, hint, duration_ms, estimated: false, from_second: None })
    }
}

impl Library for AndroidLibrary {
    fn progress_writer(&self, id: &ItemKey) -> Option<nori_engine::library::ProgressWriter> {
        nori_engine::core::progress_writer(&self.current.get()?, id)
    }

    fn request_resume(&self, id: &ItemKey, request: impl FnOnce() -> nori_player::pipeline::Resume) {
        if let Some(client) = self.current.get() {
            client.request_resume(id, request);
        }
    }

    fn locate(&mut self, id: &ItemKey) -> Result<Located, String> {
        if is_radio(&id.id) {
            let bytes: Arc<dyn ByteSource> = Arc::new(JavaBytes { bridge: self.bridge.clone(), key: String::new(), ahead: self.ahead.clone() });
            let client = self.current.get().ok_or("a station with no address")?;
            let target = client.resolve_now(id).ok_or("a live stream of a source the profile does not have")?;
            log(&format!("{id} is a live stream"));
            return Ok(Located { source: Source::Live { url: target.url, bytes: resolving(&client, bytes) }, hint: None, duration_ms: None, estimated: false, from_second: None });
        }
        self.locate_song(id, self.current.get().ok_or("no server to play from")?, true)
    }

    fn playback_copy(&mut self, id: &ItemKey) -> Option<Located> {
        let client = self.current.get()?;
        match client.playback_source(id)? {
            nori_core::PlaybackSource::Indexed(copy) => self.locate_song(&copy, client, true).ok(),
            nori_core::PlaybackSource::Lookup { address, resolver } => {
                let bytes = Arc::new(JavaBytes { bridge: self.bridge.clone(), key: String::new(), ahead: self.ahead.clone() });
                Some(nori_engine::core::lookup_stream(bytes, address, resolver))
            }
        }
    }

    fn recording_opened(&self, id: &ItemKey, alternate: bool) {
        if let Some(client) = self.current.get() { client.recording_opened(id, alternate); }
    }

    fn after_file_error(&mut self, id: &ItemKey) -> Option<Located> {
        let client = self.current.get()?;
        if !client.can_stream_copy(id) { return None; }
        self.locate_song(id, client, false).ok()
    }

    fn about(&self, id: &ItemKey) -> WindowSong {
        nori_engine::core::about(&self.queue, id)
    }

    /// Fetches the core's precache targets except `next` (the engine loads that) into media3's cache.
    fn ahead(&mut self, next: &ItemKey) {
        let client = self.current.get();
        let fetch = client.as_ref().map(|c| c.precache_now()).unwrap_or_default();
        let bytes: Arc<dyn ByteSource> = Arc::new(AheadBytes(self.bridge.clone()));
        let bytes = client.map_or(bytes.clone(), |c| resolving(&c, bytes));
        self.ahead.ask(Arc::new(Media3Cache(self.bridge.clone())), bytes, ahead_songs(fetch, next), Some(measuring_ahead(&self.analyses, self.queue.clone())));
    }

    fn cancel_ahead(&mut self) {
        self.ahead.ask(Arc::new(Media3Cache(self.bridge.clone())), Arc::new(AheadBytes(self.bridge.clone())), Vec::new(), None);
    }

    fn taker(&self, id: &ItemKey, hint: Option<&str>) -> Option<Listening> {
        self.analyses.measure_as_it_comes(id, hint, false)
    }

    fn is_provider(&self, id: &ItemKey) -> bool {
        self.current.get().is_some_and(|client| client.is_provider(id))
    }

    /// The song played nothing and will be refetched: drops its stream cache entry (never a download).
    fn forget(&mut self, id: &ItemKey) {
        if is_radio(&id.id) {
            return;
        }
        let Some(client) = self.current.get() else { return };
        let Some((target, _)) = client.resolve_playback(id) else { return };
        if target.key == client.core().download_key(id) {
            return;
        }
        let said = cache_words(&self.bridge, &target.key, |j| j.forget).unwrap_or_else(|| "Kotlin could not be asked".into());
        log(&format!("{id} is fetched anew: its stream cache entry goes ({said})"));
    }

    fn target_kbps(&self, id: &ItemKey) -> Option<u32> {
        if is_radio(&id.id) {
            return None;
        }
        let client = self.current.get()?;
        let (target, _) = client.resolve_playback(id)?;
        key_bit_rate(&target.key)
    }

    fn source_key(&self, id: &ItemKey) -> Option<String> {
        self.current.get()?.download_choice_key(id)
    }

    fn fallback(&self, id: &ItemKey) -> Option<Vec<PathBuf>> {
        if is_radio(&id.id) {
            return None;
        }
        let client = self.current.get()?;
        let key = {
            let held = client.core().transfers().held();
            (held.state(id) == nori_core::transfers::HeldState::Done).then(|| nori_core::stream::download_key(&held.name(id)))
        };
        // Cached at another quality, it plays too when the stream fails.
        key.and_then(|key| cache_files(&self.bridge, &key, |j| j.downloaded)).or_else(|| cache_files(&self.bridge, &client.core().cached_copy(id)?, |j| j.cached))
    }
}

// ---- player ----

/// (kind, index, entry, text, jumps): jumps is `Song`/`Looped`/`Position`'s `jumps`, or `Stopped`/`Bridge`'s `plays`.
type QueuedEvent = (i32, i32, Option<u64>, String, u64);

/// Engine events queued for Kotlin, which is signalled once per batch.
struct Events {
    bridge: Bridge,
    queue: Mutex<VecDeque<QueuedEvent>>,
    signalled: AtomicBool,
    /// Text and jumps of the event [`event`] last returned.
    text: Mutex<String>,
    jumps: AtomicI64,
}

/// Event kinds as Kotlin reads them.
const EVENT_STATE: i32 = 0;
const EVENT_SONG: i32 = 1;
const EVENT_ERROR: i32 = 2;
const EVENT_STOPPED: i32 = 4;
const EVENT_BUFFERING: i32 = 5;
const EVENT_LOOPED: i32 = 6;
const EVENT_TITLE: i32 = 7;
const EVENT_BRIDGE: i32 = 8;
const EVENT_MIXING: i32 = 9;
const EVENT_PLACED: i32 = 10;
const EVENT_LANDED: i32 = 11;
const EVENT_FOLLOWING: i32 = 12;
const EVENT_WAITING: i32 = 13;
const EVENT_LONG_PAUSE: i32 = 14;
const EVENT_FOCUS: i32 = 15;
const EVENT_MIXES: i32 = 16;
const EVENT_OUTPUT_PLAYING: i32 = 17;

impl Events {
    fn push(&self, e: Event) {
        if let Event::Awake(awake) = e {
            self.cpu(awake);
            return;
        }
        match &e {
            Event::State(s) => log(&format!("{s:?}")),
            Event::Song { index, id, jumps, .. } => log(&format!("song {index} ({id}) is heard, after jump {jumps}")),
            Event::Output { name } => log(&format!("playing to {name}")),
            Event::Stopped { plays } => log(&format!("stopped by itself, after play {plays}")),
            Event::Buffering(on) => log(if *on { "waits for the song's bytes" } else { "the song's bytes came" }),
            Event::Looped { index, .. } => log(&format!("song {index} again (repeat one)")),
            Event::Bridge { plays } => log(&format!("the network would not bring the song: the offline bridge takes over, after play {plays}")),
            Event::Placed { index, ms } => log(&format!("song {index} is at {ms} ms: the place shown is put right")),
            Event::Following(f) => log(&format!("following: {f:?}")),
            Event::Waiting(on) => log(if *on { "the network would not bring the song: waits for it" } else { "no longer waits for the network" }),
            Event::LongPause => log("paused a long while: output released"),
            Event::Focus { hold, .. } => log(&format!("audio focus: {hold:?}")),
            _ => {}
        }
        let jumps = match &e {
            Event::Song { jumps, .. } | Event::Looped { jumps, .. } | Event::Position { jumps, .. } | Event::OutputPlaying { jumps, .. } => *jumps,
            Event::Stopped { plays } | Event::Bridge { plays } | Event::Focus { plays, .. } => *plays,
            _ => 0,
        };
        let seq = match &e {
            Event::Song { seq, .. } | Event::Looped { seq, .. } => *seq,
            _ => None,
        };
        let (kind, index, text) = match e {
            Event::State(s) => (EVENT_STATE, state_code(s), String::new()),
            Event::Song { index, id, .. } => (EVENT_SONG, index as i32, id.text().into_owned()),
            Event::Looped { index, id, .. } => (EVENT_LOOPED, index as i32, id.text().into_owned()),
            // The title, and on a second line the address of its picture, where it has one.
            Event::Title(t) => (EVENT_TITLE, -1, t.picture.map_or(t.title.clone(), |p| format!("{}\n{p}", t.title))),
            Event::Bridge { .. } => (EVENT_BRIDGE, -1, String::new()),
            Event::Mixing(on) => (EVENT_MIXING, on as i32, String::new()),
            // Kotlin reads the position from the status.
            Event::Placed { index, .. } => (EVENT_PLACED, index as i32, String::new()),
            Event::Error { id, message, .. } => (EVENT_ERROR, -1, match id { None => message, Some(id) => format!("{id}: {message}") }),
            // Kotlin follows the route itself (the track's routing listener).
            Event::Left { .. } | Event::Output { .. } => return,
            Event::Stopped { .. } => (EVENT_STOPPED, -1, String::new()),
            Event::Buffering(on) => (EVENT_BUFFERING, on as i32, String::new()),
            Event::OutputPlaying { playing, credit_ms, .. } => (EVENT_OUTPUT_PLAYING, if playing { credit_ms.clamp(0, i32::MAX as i64) as i32 } else { -1 }, String::new()),
            // A seek or jump landed (Android asks for no periodic positions).
            Event::Position { index, .. } => (EVENT_LANDED, index as i32, String::new()),
            Event::Awake(_) => return,
            // Kotlin reads them from the status (`mix_marks`).
            Event::Mixes { .. } => (EVENT_MIXES, -1, String::new()),
            Event::Waiting(on) => (EVENT_WAITING, on as i32, String::new()),
            // -1: not following; else bit 0 the music plays there, bit 1 held here.
            Event::Following(f) => (EVENT_FOLLOWING, f.map_or(-1, |f| f.playing as i32 | (f.held as i32) << 1), String::new()),
            Event::LongPause => (EVENT_LONG_PAUSE, -1, String::new()),
            Event::Focus { hold, .. } => (EVENT_FOCUS, hold_code(hold), String::new()),
        };
        let first = {
            let mut q = self.queue.lock();
            q.push_back((kind, index, seq, text, jumps));
            !self.signalled.swap(true, Ordering::AcqRel)
        };
        if first {
            self.signal();
        }
    }

    /// `RustBridge.signal()`: the player drains the queue on its main thread.
    fn signal(&self) {
        if let Some((java, mut env)) = env() {
            call_void(&mut env, self.bridge.obj(), java.signal, &[]);
        }
    }

    /// `RustBridge.cpu`: take (true) or release the wake lock. Called on the engine thread before the work
    /// it is for.
    fn cpu(&self, awake: bool) {
        if let Some((java, mut env)) = env() {
            call_void(&mut env, self.bridge.obj(), java.cpu, &[JValue::Bool(awake as jboolean).as_jni()]);
        }
    }
}

/// A focus hold as Kotlin's `Want.held` reads it: 0 nothing holds it (or a duck, which the system does
/// itself), 1 held by a call, 2 paused for good.
fn hold_code(hold: Hold) -> i32 {
    match hold {
        Hold::Free | Hold::Ducked => 0,
        Hold::Held => 1,
        Hold::Lost => 2,
    }
}

fn hold_of(code: i32) -> Hold {
    match code {
        1 => Hold::Held,
        2 => Hold::Lost,
        _ => Hold::Free,
    }
}

fn state_code(s: State) -> i32 {
    match s {
        State::Idle => 0,
        State::Playing => 1,
        State::Paused => 2,
        State::Ended => 3,
    }
}

struct Player {
    plugins: OnceLock<Arc<nori_plugins::Plugins>>,
    receiver: Mutex<Option<nori_host::receiver::Receiver>>,
    engine: Engine,
    bridge: Bridge,
    shared: Arc<Shared>,
    events: Arc<Events>,
    offload: Arc<OffloadEvents>,
    /// The last seek target and when it was asked: shown as the position until the engine has taken it,
    /// since media3 reads the position right after a seek returns.
    jumped: Mutex<Option<(i64, nori_engine::Moment)>>,
    /// Last [`look_now`], monotonic ms.
    looked_ms: AtomicI64,
    /// Its outputs' volume factor ([`set_quiet`]).
    quiet: Arc<Quiet>,
    ahead: Arc<Ahead>,
    analyses: Arc<Analyses>,
    /// The app's queue session, whose settings the engine plays by.
    queue: Arc<nori_core::queue::Session>,
    /// The client of the profile in use.
    current: Arc<CurrentClient>,
    /// The API level and high quality output, for a track made again after a cast.
    sdk: jint,
    float: bool,
}

impl Player {
    /// The position to show: the pending jump's target, or the engine's `now`.
    fn shown_place(&self, at: nori_engine::Moment, switching: bool, now: i64) -> i64 {
        let jumped = *self.jumped.lock();
        let jump = jumped.map(|(ms, when)| (ms, when.elapsed().as_millis() as i64));
        nori_player::transport::shown_place(jump, jumped.is_none_or(|(_, when)| at >= when), switching, now)
    }
}

/// Live players by Kotlin handle: a native called with a destroyed one (a late callback) finds nothing.
static PLAYERS: Handles<Player> = Handles::new();

fn player(h: jlong) -> Option<Arc<Player>> {
    PLAYERS.get(h)
}

/// Starts an engine over the core's queue and settings, playing through `current`'s client (a
/// `CurrentClient.uniffiCloneHandle()`, taken over) and measuring with `analyses` (`MeasureJni.analyses`).
/// Everything the engine asks of the platform goes to `bridge`, the player's own. `sdk`: API level;
/// `float`: high quality output; `memory_mb`: the app's memory class. 0 when the Java side is missing.
extern "system" fn create(env: JNIEnv, _: JClass, bridge: JObject, current: jlong, analyses: jlong, sdk: jint, float: jboolean, memory_mb: jint) -> jlong {
    nori_core::door::door_or(0, || {
        // SAFETY: Kotlin passes `CurrentClient.uniffiCloneHandle()`, once.
        let current: Arc<CurrentClient> = unsafe { crate::uniffi_object(current) };
        let Some(measuring) = crate::measure::measuring(analyses) else { return 0 };
        let (analyses, queue) = (measuring.analyses.clone(), measuring.session.clone());
        if JAVA.get().is_none() {
            return 0;
        }
        let Ok(bridge) = env.new_global_ref(&bridge).map(Bridge::new) else { return 0 };
        let shared = Arc::new(Shared::default());
        let quiet = Arc::new(Quiet::new());
        let output = TrackOutput::new(Box::new(JavaOpener { bridge: bridge.clone(), quiet: quiet.clone(), sdk, shared: shared.clone(), narrow: false }), float != 0, shared.clone());
        let ahead = Ahead::new();
        let library = AndroidLibrary { bridge: bridge.clone(), queue: queue.clone(), current: current.clone(), analyses: analyses.clone(), ahead: ahead.clone() };
        let sound = queue.settings.current().map(|p| settings(&p, queue.settings.layer())).unwrap_or_default();
        let watch = Some(nori_engine::watch::Watcher(Arc::new(PerfWatch { current: current.clone(), bridge: bridge.clone() })));
        let config = Config { memory_mb: memory_mb.max(16) as u32, settings: sound, watch, platform: nori_player::decode::Platform { aac: crate::mediacodec::platform_aac(), later: None }, ..Config::default() };
        let events = Arc::new(Events { bridge: bridge.clone(), queue: Mutex::default(), signalled: AtomicBool::new(false), text: Mutex::default(), jumps: AtomicI64::new(0) });
        let tell = events.clone();
        let offload = Arc::new(OffloadEvents::default());
        let can_offload = JAVA.get().is_some_and(|j| j.offload.is_some()) && sdk >= 29;
        let offloaded: Option<Box<dyn OffloadOutput>> = can_offload.then(|| Box::new(JavaOffload::new(bridge.clone(), offload.clone(), quiet.clone())) as Box<dyn OffloadOutput>);
        log(&format!("the engine starts: API {sdk}, {} output, {} MB of memory, offload {}", if float != 0 { "float" } else { "16-bit" }, config.memory_mb, if can_offload { "possible" } else { "not on this Android" }));
        let app = CoreApp::new(queue.clone(), analyses.clone()).bridging();
        let engine = Engine::start(library, app, CoreQueue(queue.clone()), Box::new(output), offloaded, config, move |e| tell.push(e));
        engine.ask_focus_of(Box::new(PlatformFocus(bridge.clone())));
        PLAYERS.add(Arc::new(Player { plugins: OnceLock::new(), receiver: Mutex::default(), engine, bridge, shared, events, offload, jumped: Mutex::new(None), looked_ms: AtomicI64::new(i64::MIN / 2), quiet, ahead, analyses, queue, current, sdk, float: float != 0 }))
    })
}

/// Unregisters the player and stops it on a thread of its own (stopping joins engine threads, and media3
/// calls this on the main thread).
extern "system" fn destroy(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = PLAYERS.remove(h) {
            p.receiver.lock().take();
            // Stop this player's own fetch-ahead (a newer player keeps its own).
            p.ahead.ask(Arc::new(Media3Cache(p.bridge.clone())), Arc::new(AheadBytes(p.bridge.clone())), Vec::new(), None);
            // If the thread fails to start, the closure drops `p` here instead.
            let _ = std::thread::Builder::new().name("nori-release".into()).spawn(move || drop(p));
        }
    })
}

/// A paused replacement waits for play even when the previous queue ended.
extern "system" fn park_at(h: jlong, index: jint, ms: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        let (Some(p), Ok(i)) = (player(h), usize::try_from(index)) else { return 0 };
        *p.jumped.lock() = Some((ms.max(0), nori_engine::Moment::now()));
        p.engine.park_at(i, ms.max(0)) as jlong
    })
}

/// A seek, skip or tap (`Engine::go_to`). Returns the jump number song events carry ([`event_jumps`]);
/// 0 when nothing was sent.
extern "system" fn go_to(h: jlong, index: jint, ms: jlong, skip: jboolean) -> jlong {
    nori_core::door::door_or(0, || {
        let (Some(p), Ok(i)) = (player(h), usize::try_from(index)) else { return 0 };
        log(&format!("to song {i} at {} ms, playing or not as it was", ms.max(0)));
        *p.jumped.lock() = Some((ms.max(0), nori_engine::Moment::now()));
        let jump = if skip != 0 { p.engine.skip_to(i, ms.max(0)) } else { p.engine.go_to(i, ms.max(0)) };
        jump as jlong
    })
}

/// Sleep timer's "end of song".
extern "system" fn pause_at_end(h: jlong, on: jboolean) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.pause_at_end(on != 0);
        }
    })
}

extern "system" fn play(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.play();
        }
    })
}

extern "system" fn pause(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.pause();
        }
    })
}

/// Audio becoming noisy (headphones unplugged): pause without a fade.
extern "system" fn pause_now(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            log("headphones gone: pause at once");
            p.engine.pause_now();
        }
    })
}

/// The system's audio focus changed: 0 lost, 1 lost for a while, 2 another sound over it, 3 gained.
extern "system" fn focus(h: jlong, change: jint) {
    nori_core::door::door(|| {
        let change = match change {
            0 => Focus::Lost,
            1 => Focus::LostTransient,
            2 => Focus::Duck,
            3 => Focus::Gained,
            _ => return,
        };
        if let Some(p) = player(h) {
            p.engine.focus(change);
        }
    })
}

/// `RustBridge.focus`: the player's AudioManager focus, asked for (true; whether granted) or given back.
struct PlatformFocus(Bridge);

impl PlatformFocus {
    fn call(&self, take: bool) -> bool {
        let Some((java, mut env)) = env() else { return false };
        call_bool(&mut env, self.0.obj(), java.focus, &[JValue::Bool(take as jboolean).as_jni()]).unwrap_or(false)
    }
}

impl nori_engine::FocusRequest for PlatformFocus {
    fn request(&mut self) -> bool {
        self.call(true)
    }

    fn abandon(&mut self) {
        self.call(false);
    }
}

/// The music moved to another device: the output goes now.
extern "system" fn release_now(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.release_now();
        }
    })
}

extern "system" fn queue_changed(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.queue_changed();
        }
    })
}

extern "system" fn resume_after_refill(h: jlong, entry: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.resume_after_refill(entry as u64);
        }
    })
}

extern "system" fn set_repeat(h: jlong, mode: jint) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.set_repeat(mode.clamp(0, 2) as u8);
        }
    })
}

extern "system" fn replan(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.replan();
            p.queue.needs_changed();
        }
    })
}

extern "system" fn measured(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.measured();
        }
    })
}

extern "system" fn gain_changed(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.gain_changed();
            p.queue.needs_changed();
        }
    })
}

/// A sound page is being tuned (`rules::sound_tuning`) or no longer: the track is kept shallow while it is.
extern "system" fn set_shallow(h: jlong, on: jboolean) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.set_shallow(on != 0);
        }
    })
}

/// Whether a plugin's sound stage reads the volume now: the platform tells it then ([`set_volume`]).
extern "system" fn apply_settings(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        let Some(p) = player(h) else { return 0 };
        let Some(prefs) = p.queue.settings.current() else { return 0 };
        let s = settings(&prefs, p.queue.settings.layer());
        let reads = !s.stages.is_empty();
        p.engine.set_settings(s);
        reads as jboolean
    })
}

/// The media volume, 0 to 1, for plugins' sound stages.
extern "system" fn set_volume(h: jlong, level: jfloat) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.set_volume(level);
        }
    })
}

/// The sequence of the queue entry [`position_ms`] is in, which trails the player's current one as a song's
/// ending is held for a mix; -1 when nothing plays yet or a jump is on its way.
extern "system" fn heard_entry(h: jlong) -> jlong {
    nori_core::door::door_or(-1, || {
        player(h).and_then(|p| p.engine.status_with(|s| s.seq.filter(|_| !s.switching))).map_or(-1, |s| s as jlong)
    })
}

/// Current playback position: the engine's reading extrapolated, or a pending jump's target.
extern "system" fn position_ms(h: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        let Some(p) = player(h) else { return 0 };
        // Read in place: called every frame, and a status copy clones the song id.
        let (at, switching, now) = p.engine.status_with(|s| (s.at, s.switching, s.position_now()));
        p.shown_place(at, switching, now)
    })
}

/// [`position_ms`] for the seek bar of queue index `index`; -1 when the engine is on another song. Asks
/// the engine to re-read its output when the reading is stale (`Status::screen_now`).
pub(crate) extern "system" fn shown_ms(h: jlong, index: jint) -> jlong {
    nori_core::door::door_or(-1, || {
        let Some(p) = player(h) else { return -1 };
        let (song, at, switching, (now, stale)) = p.engine.status_with(|s| (s.index, s.at, s.switching, s.screen_now()));
        if song.is_none_or(|i| i as jint != index) {
            return -1;
        }
        if stale {
            look_now(&p);
        }
        p.shown_place(at, switching, now)
    })
}

/// Screen coming back: re-read the output once.
extern "system" fn look(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            look_now(&p);
        }
    })
}

/// [`Engine::look`], at most once per `nori_player::heard::LOOK_AFTER_MS`.
fn look_now(p: &Player) {
    let now = mono_ns() / 1_000_000;
    let last = p.looked_ms.load(Ordering::Relaxed);
    if now - last >= nori_player::heard::LOOK_AFTER_MS && p.looked_ms.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        p.engine.look();
    }
}

extern "system" fn waiting(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.waiting)) as jboolean
    })
}

/// The device is on a network again: a song waiting for it is tried now.
extern "system" fn network_back(h: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.engine.network_back();
        }
    })
}

extern "system" fn mixing(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.mixing)) as jboolean
    })
}

/// Outgoing queue index and song position in ms. A single status read across takeover.
extern "system" fn mix_clock(h: jlong) -> jlong {
    nori_core::door::door_or(-1, || {
        let clock = player(h).and_then(|p| p.engine.status_with(nori_engine::Status::mix_clock));
        clock.map_or(-1, |(index, ms)| ((index as jlong) << 32) | (ms.max(0) as u32 as jlong))
    })
}

/// The mixes on song `index`'s seek bar over its `duration_ms` ([`MixMarks::packed`]); none while the engine still
/// shows another song (a switch's fade still heard).
extern "system" fn mix_marks(h: jlong, index: jlong, duration_ms: jlong) -> jlong {
    nori_core::door::door_or(MixMarks::NONE.packed(), || {
        let shown = |s: &nori_engine::Status| s.index.is_some_and(|i| i as jlong == index).then_some((s.mix_in_ms, s.mix_out));
        let (mix_in, mix_out) = player(h).and_then(|p| p.engine.status_with(shown)).unwrap_or_default();
        MixMarks::of(mix_in, mix_out, duration_ms).packed()
    })
}

/// [`mix_marks`] of another device's song: mixed in until `in_ms` and out from `out_ms`, each -1 for none.
extern "system" fn mix_marks_of(in_ms: jlong, out_ms: jlong, duration_ms: jlong) -> jlong {
    nori_core::door::door_or(MixMarks::NONE.packed(), || {
        let ms = |ms: jlong| (ms >= 0).then_some(ms);
        MixMarks::of(ms(in_ms), ms(out_ms).map(|start_ms| nori_engine::MixSpan { start_ms, length_ms: 0 }), duration_ms).packed()
    })
}

/// The place still moves: playing and heard, or paused while the fade is still heard.
extern "system" fn place_runs(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.runs_now())) as jboolean
    })
}

/// Tells `remote` (a `Remote.uniffiCloneHandle()`, taken over) where the engine is now, at the media
/// volume `volume` (0 to 100; -1 where it cannot be set). A plain JNI call, not `@CriticalNative`: the
/// remote calls back into Kotlin (its `RemoteShown`), which a critical native must never do.
extern "system" fn remote_played(_: JNIEnv, _: JClass, h: jlong, remote: jlong, volume: jint) {
    nori_core::door::door(|| {
        // SAFETY: Kotlin passes `Remote.uniffiCloneHandle()`, once.
        let remote: Arc<nori_core::remote::Remote> = unsafe { crate::uniffi_object(remote) };
        let Some(p) = player(h) else { return };
        remote.played_read(|| p.engine.status_with(|s| nori_engine::core::playing(s, u8::try_from(volume).ok())));
    })
}
/// Whether the sound chain processes the samples.
extern "system" fn chain_in(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.chain())) as jboolean
    })
}

/// `Status::pace`: song ms per real ms.
extern "system" fn pace(h: jlong) -> f32 {
    nori_core::door::door_or(1.0, || {
        player(h).map_or(1.0, |p| p.engine.status_with(|s| s.pace))
    })
}

/// Plays along with the jam whose guest `remote` is (a `Remote.uniffiCloneHandle()`, taken over) while
/// it listens along.
extern "system" fn follow(h: jlong, remote: jlong) {
    nori_core::door::door(|| {
        // SAFETY: Kotlin passes `Remote.uniffiCloneHandle()`, once.
        let remote: Arc<nori_core::remote::Remote> = unsafe { crate::uniffi_object(remote) };
        let Some(p) = player(h) else { return };
        remote.follow_with(Some(Arc::new(Along(Arc::downgrade(&p)))));
    })
}

/// Sync's keep-alive rides on the engine's wakes from now on (`sync`, a `Syncing.uniffiCloneHandle()`,
/// taken over), or no more (0): nothing of sync's wakes the phone by itself while music plays.
extern "system" fn sync_wakes(h: jlong, sync: jlong) {
    nori_core::door::door(|| {
        let woken: Option<nori_engine::Woken> = (sync != 0).then(|| {
            // SAFETY: Kotlin passes `Syncing.uniffiCloneHandle()`, once.
            let sync: Arc<nori_core::sync::Syncing> = unsafe { crate::uniffi_object(sync) };
            Box::new(move || sync.woke()) as nori_engine::Woken
        });
        if let Some(p) = player(h) {
            p.engine.on_wake(woken);
        }
    })
}

/// A plugin's cast takes the engine's audio while it runs (`plugins`, a `Plugins.uniffiCloneHandle()`,
/// taken over): its sink while one runs, then a track of this phone's again; nothing here while its
/// device plays the songs itself. A deep sink's covers come from the app's loader (`covers`, its
/// handle, open for as long as the app runs).
extern "system" fn cast_to(h: jlong, plugins: jlong, covers: jlong) {
    nori_core::door::door(|| {
        // SAFETY: Kotlin passes `Plugins.uniffiCloneHandle()`, once.
        let plugins: Arc<nori_plugins::Plugins> = unsafe { crate::uniffi_object(plugins) };
        let Some(p) = player(h) else { return };
        let _ = p.plugins.set(plugins.clone());
        let player = Arc::downgrade(&p);
        plugins.set_cards(Box::new(move |to| {
            let Some(p) = player.upgrade() else { return };
            match to {
                nori_plugins::Card::Sink(sink) => {
                    let current = p.current.clone();
                    let cover: nori_engine::core::CoverFile = Box::new(move |art, size| {
                        let address = current.get()?.core().cover_address(art.to_string(), nori_core::covers::cover_rendition(size))?;
                        let mut file = Vec::new();
                        crate::covers::kept(covers, &address, &mut file).then_some(file)
                    });
                    let shows = Arc::new(nori_engine::core::QueueShows { queue: p.queue.clone(), cover: Some(cover) });
                    let (out, offload) = nori_engine::cast::card(sink, Some(shows));
                    p.engine.set_card(out, offload, true)
                }
                nori_plugins::Card::Here => p.engine.set_card(Box::new(TrackOutput::new(Box::new(JavaOpener { bridge: p.bridge.clone(), quiet: p.quiet.clone(), sdk: p.sdk, shared: p.shared.clone(), narrow: false }), p.float, p.shared.clone())), None, false),
                nori_plugins::Card::Elsewhere { playing, position_ms } => p.engine.play_elsewhere(playing, position_ms.map(|ms| ms as i64)),
                nori_plugins::Card::Back => p.engine.come_back(),
            }
        }));
    })
}

/// A player playing along with a jam's host, while it is there.
struct Along(std::sync::Weak<Player>);

impl nori_core::remote::Follower for Along {
    fn lead(&self, lead: Option<nori_core::remote::Lead>) {
        if let Some(p) = self.0.upgrade() {
            nori_engine::core::follow(&p.engine, &p.queue, lead);
        }
    }
}

/// `Status::on_cpu`.
extern "system" fn on_cpu(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.on_cpu())) as jboolean
    })
}

/// Limiter gain reduction on the last buffer, dB.
extern "system" fn gain_reduction_db(h: jlong) -> jfloat {
    nori_core::door::door_or(0.0, || {
        player(h).map_or(0.0, |p| p.engine.status_with(|s| s.gain_reduction_db))
    })
}

/// Compressor gain reduction on the last buffer, dB.
extern "system" fn compression_db(h: jlong) -> jfloat {
    nori_core::door::door_or(0.0, || {
        player(h).map_or(0.0, |p| p.engine.status_with(|s| s.compression_db))
    })
}

/// The outputs play at `level` (0 to 1) of their own volume from their next volume or open on.
extern "system" fn set_quiet(h: jlong, level: jfloat) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.quiet.0.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    })
}

extern "system" fn bytes_written(h: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        player(h).map_or(0, |p| p.shared.bytes.load(Ordering::Relaxed) as jlong)
    })
}

/// Next event as `kind << 32 | index` (state events: the state code), its text kept for [`event_text`];
/// -1 when empty, after which the next event signals Kotlin again.
extern "system" fn event(h: jlong) -> jlong {
    nori_core::door::door_or(-1, || {
        let Some(p) = player(h) else { return -1 };
        let mut q = p.events.queue.lock();
        // Drop stops and focus holds from before a play Kotlin has since asked for (`Engine::superseded`):
        // Kotlin would show paused over music playing.
        while let Some(&(kind, code, _, _, plays)) = q.front() {
            let stop = match kind {
                EVENT_STOPPED => Event::Stopped { plays },
                EVENT_BRIDGE => Event::Bridge { plays },
                EVENT_FOCUS => Event::Focus { hold: hold_of(code), plays },
                _ => break,
            };
            if !p.engine.superseded(&stop) {
                break;
            }
            log(&format!("{stop:?} is from before the last play asked for: passed over"));
            q.pop_front();
        }
        match q.pop_front() {
            Some((kind, index, seq, text, jumps)) => {
                // Kotlin's queue is the core's as it is now: a song is where its entry is now (-1: gone).
                let index = match seq {
                    Some(s) => p.queue.playlist(|q| q.index_of(s)).map_or(-1, |i| i as i32),
                    None => index,
                };
                *p.events.text.lock() = text;
                p.events.jumps.store(jumps as i64, Ordering::Relaxed);
                ((kind as i64) << 32) | (index as u32 as i64)
            }
            None => {
                p.events.signalled.store(false, Ordering::Release);
                -1
            }
        }
    })
}

/// Text of the last [`event`] (song id, error, output name). `@FastNative`: only the main thread takes
/// this lock, and no Java is called.
extern "system" fn event_text(env: JNIEnv, _: JClass, h: jlong) -> jstring {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        let Some(p) = player(h) else { return std::ptr::null_mut() };
        let text = std::mem::take(&mut *p.events.text.lock());
        java_string(&env, &text)
    })
}

/// Jump count of the last [`event`], so Kotlin can drop song events from before its latest jump.
extern "system" fn event_jumps(h: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        player(h).map_or(0, |p| p.events.jumps.load(Ordering::Relaxed))
    })
}

/// USB device attached (no offload) and bit-perfect DAC output.
extern "system" fn set_output(h: jlong, usb: jboolean, bit_perfect: jboolean) {
    nori_core::door::door(|| {
        if let Some(p) = player(h) {
            p.shared.usb.store(usb != 0 || bit_perfect != 0, Ordering::Relaxed);
            p.engine.set_output(OutputFacts { usb: usb != 0, bit_perfect: bit_perfect != 0 });
        }
    })
}

/// The offloaded track's `StreamEventCallback`: `kind` 0 `onDataRequest`, 1 `onPresentationEnded`,
/// 2 `onTearDown`. Wakes the engine thread.
extern "system" fn offload_event(h: jlong, kind: jint) {
    nori_core::door::door(|| {
        let Some(p) = player(h) else { return };
        match kind {
            0 => {
                p.offload.wants.store(true, Ordering::Release);
                nori_perf::perf_log::count_data_request();
            }
            1 => p.offload.ended.store(true, Ordering::Release),
            2 => {
                log("the offloaded track was torn down");
                p.offload.torn.store(true, Ordering::Release);
            }
            _ => {}
        }
        p.offload.wake();
    })
}

extern "system" fn offloaded(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.offloaded())) as jboolean
    })
}

/// Whether settings and output allow offload.
extern "system" fn offload_wanted(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        player(h).is_some_and(|p| p.engine.status_with(|s| s.offload_wanted)) as jboolean
    })
}

/// `Status::pcm_why`: why playback is not offloaded; null while offloaded.
extern "system" fn pcm_why(env: JNIEnv, _: JClass, h: jlong) -> jstring {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        match player(h).and_then(|p| p.engine.status_with(|s| s.pcm_why.clone())) {
            Some(why) => java_string(&env, &why),
            None => std::ptr::null_mut(),
        }
    })
}

/// Route changed: `kind` is `AudioDeviceInfo.TYPE_*`, `name` the product name.
extern "system" fn device(env: JNIEnv, _: JClass, h: jlong, kind: jint, name: JString) {
    nori_core::door::door(|| {
        let Some(p) = player(h) else { return };
        let name = crate::string(&env, &name).unwrap_or_default();
        p.shared.rerouted();
        let watch = p.shared.watch.lock();
        if let Some(watch) = &*watch {
            watch(Device { kind: nori_core::outputs::kind(kind), name });
        }
    })
}

/// What the engine holds in memory, for the perf report: `out` gets `[song loaders, their KB, those read
/// from the disk, the beat model's KB]`.
extern "system" fn memory(env: JNIEnv, _: JClass, h: jlong, out: JLongArray) {
    nori_core::door::door(|| {
        let Some(p) = player(h) else { return };
        let songs = p.engine.held();
        let _ = env.set_long_array_region(&out, 0, &[songs.songs as jlong, (songs.bytes / 1024) as jlong, songs.on_disk as jlong, (p.analyses.model_bytes() / 1024) as jlong]);
    })
}

/// Actual file facts of the audible song when it is `(source, id)` and has opened: writes
/// `[bit_rate, size, sampling_rate, bit_depth, channel_count]` into `nums` and returns
/// `[suffix, content_type]`; null otherwise.
extern "system" fn file_quality(mut env: JNIEnv, _: JClass, h: jlong, source: JString, id: JString, nums: JLongArray) -> jni::sys::jobjectArray {
    nori_core::door::door_or(std::ptr::null_mut(), || {
        let Some(p) = player(h) else { return std::ptr::null_mut() };
        let Some(id) = crate::string(&env, &id) else { return std::ptr::null_mut() };
        let source = (!source.is_null()).then(|| crate::string(&env, &source)).flatten();
        let key = ItemKey { source, id };
        let Some(fq) = p.engine.file_quality_of(&key) else { return std::ptr::null_mut() };
        if env.set_long_array_region(&nums, 0, &[fq.bit_rate as jlong, fq.size as jlong, fq.sampling_rate as jlong, fq.bit_depth as jlong, fq.channel_count as jlong]).is_err() {
            cleared(&mut env);
            return std::ptr::null_mut();
        }
        let Ok(string_class) = env.find_class("java/lang/String") else {
            cleared(&mut env);
            return std::ptr::null_mut();
        };
        let Ok(out) = env.new_object_array(2, string_class, JObject::null()) else {
            cleared(&mut env);
            return std::ptr::null_mut();
        };
        for (i, text) in [&fq.suffix, &fq.content_type].into_iter().enumerate() {
            let Ok(s) = env.new_string(text) else {
                cleared(&mut env);
                return std::ptr::null_mut();
            };
            if env.set_object_array_element(&out, i as i32, s).is_err() {
                cleared(&mut env);
                return std::ptr::null_mut();
            }
        }
        out.into_raw()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offload_support_decodes_like_media3() {
        let cases = [
            (3 << 8, Support::No, "getDirectPlaybackSupport: NOT_SUPPORTED"),
            ((3 << 8) | 1, Support::Plain, "getDirectPlaybackSupport: OFFLOAD_SUPPORTED"),
            ((3 << 8) | 3, Support::Gapless, "getDirectPlaybackSupport: OFFLOAD_GAPLESS_SUPPORTED"),
            ((3 << 8) | 7, Support::Gapless, "getDirectPlaybackSupport: OFFLOAD_GAPLESS_SUPPORTED | BITSTREAM_SUPPORTED"),
            ((3 << 8) | 4, Support::No, "getDirectPlaybackSupport: NOT_SUPPORTED | BITSTREAM_SUPPORTED"),
            // Android 12: gapless not trusted.
            (2 << 8, Support::No, "getPlaybackOffloadSupport: NOT_SUPPORTED"),
            ((2 << 8) | 1, Support::Plain, "getPlaybackOffloadSupport: SUPPORTED"),
            ((2 << 8) | 2, Support::Plain, "getPlaybackOffloadSupport: GAPLESS_SUPPORTED, taken as without gaps before Android 13"),
            (1 << 8, Support::No, "isOffloadedPlaybackSupported: false"),
            ((1 << 8) | 1, Support::Plain, "isOffloadedPlaybackSupported: true, which says nothing of gaps"),
            (-1, Support::No, "the platform could not be asked"),
        ];
        for (answer, support, words) in cases {
            assert_eq!(offload_support(answer), (support, words.to_string()), "{answer:#x}");
        }
    }
}


#[cfg(test)]
mod route_tests {
    #[test]
    fn only_the_delay_beyond_the_music_buffer_counts_on_start() {
        use super::route_delay_us;
        assert_eq!(route_delay_us(11_109, 485_100, 44_100), Some(109_000));
        assert_eq!(route_delay_us(99, 4_800, 48_000), Some(0));
        assert_eq!(route_delay_us(-1, 4_800, 48_000), None);
        assert_eq!(route_delay_us(108, 0, 48_000), None);
    }
}
