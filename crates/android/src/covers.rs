//! Covers: nori-covers' loader over the core's `CoverNet` (the app's OkHttp), with a disk cache,
//! decoding straight into Bitmaps sized for their view. `CoverPixels.Waiter.done` is called back on a
//! loader thread, once with the cover, after a stand-in where one is kept on disk; cancelling drops the
//! ticket. Kotlin keeps the memory cache (Bitmaps are Java objects) and asks [`stand_in`] which of the
//! pictures it keeps stands in.
//!
//! Bitmaps are software ARGB_8888, or RGB_565 for opaque pictures when allowed. With `hardware`, the
//! picture is drawn into a reused software Bitmap and copied to the GPU here, off the UI thread. Reused
//! Bitmaps and buffers are released when the loader rests. A tile's pixels are taken for its copy
//! ([`Tile`]) before that, from the software Bitmap: a GPU one can't be read.
// Bitmaps exist only on Android; elsewhere the natives build and refuse every Bitmap.
#![cfg_attr(not(target_os = "android"), allow(dead_code, unused_variables))]

use std::cell::RefCell;
use std::io::Read;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use jni::objects::{GlobalRef, JClass, JIntArray, JLongArray, JMethodID, JObject, JObjectArray, JStaticMethodID, JString, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::{jboolean, jint, jlong};
use jni::{JNIEnv, JavaVM};
use nori_core::covers::CoverNet;
use nori_covers::{Alpha, Config, DecodeError, Decoder, Image, Loader, Paint, Shown, Target, Ticket, Tile};
use parking_lot::Mutex;

use crate::{cleared, native, with_str, Class};

pub(crate) static CLASS: Class = Class {
    name: c"dev/nori/music/look/CoverPixels",
    methods: &[
        native!(c"open", c"(JLjava/lang/String;Ljava/lang/String;JZZ)J", open),
        native!(c"close", c"(J)V", close),
        native!(c"request", c"(JLjava/lang/String;[Ljava/lang/String;IIZLdev/nori/music/look/CoverPixels$Waiter;)J", request),
        native!(c"standIn", c"([J)I", stand_in),
        native!(c"cancel", c"(J)V", cancel),
        native!(c"warm", c"(JLjava/lang/String;)V", warm),
        native!(c"keepOnly", c"(JLjava/lang/String;Ljava/lang/String;)V", keep_only),
        native!(c"clear", c"(J)V", clear),
        native!(c"rest", c"(J)V", rest),
        native!(c"show", c"(JZ)V", show),
        native!(c"colours", c"(JLjava/lang/String;IZ[ILandroid/graphics/Bitmap;[I)I", colours),
        native!(c"decodeFile", c"(Ljava/lang/String;Landroid/graphics/Bitmap;Z)I", decode_file),
        native!(c"isProvider", c"(Ljava/lang/String;)Z", is_provider),
        native!(c"key", c"(JLjava/lang/String;)J", key),
        native!(c"hardwareBitmaps", c"(Z)Z", hardware_bitmaps),
    ],
};

/// Status codes passed to Kotlin.
const OK: jint = 0;
/// Not a mutable software ARGB_8888/RGB_565 Bitmap, or none could be made.
const BAD_BITMAP: jint = 1;
const UNREADABLE: jint = 2;
/// Not JPEG, PNG, WebP or GIF.
const UNKNOWN: jint = 3;
/// Corrupt, or larger than any cover.
const BROKEN: jint = 4;
/// Cancelled, loader closed or no thread for it; asking again works.
const CLOSED: jint = 5;
/// Asked from what is kept only, and the file is not.
const NOT_KEPT: jint = 6;
/// A stand-in's picture: the cover's own comes after it.
const STAND_IN: jint = 7;
/// Plus the transport's `FailureKind` ordinal.
const NETWORK: jint = 100;
/// Plus the HTTP status.
const HTTP: jint = 1000;

/// Java classes and methods, looked up as the library loads. Global: loader threads call back
/// with no handle to it.
struct Java {
    vm: JavaVM,
    bitmap: GlobalRef,
    create: JStaticMethodID,
    copy: JMethodID,
    set_has_alpha: JMethodID,
    reconfigure: JMethodID,
    allocation: JMethodID,
    recycle: JMethodID,
    argb: GlobalRef,
    rgb565: GlobalRef,
    hardware: GlobalRef,
    done: JMethodID,
}

static JAVA: OnceLock<Java> = OnceLock::new();

/// Looks up [`JAVA`] as the library loads.
pub(crate) fn remember_java(env: &mut JNIEnv) {
    crate::remember(env, &JAVA, "covers", look_up);
}

fn look_up(env: &mut JNIEnv) -> jni::errors::Result<Java> {
    let bitmap = env.find_class("android/graphics/Bitmap")?;
    let config = env.find_class("android/graphics/Bitmap$Config")?;
    let waiter = env.find_class("dev/nori/music/look/CoverPixels$Waiter")?;
    let mut value = |name: &str| -> jni::errors::Result<GlobalRef> {
        let v = env.get_static_field(&config, name, "Landroid/graphics/Bitmap$Config;")?.l()?;
        env.new_global_ref(v)
    };
    let (argb, rgb565, hardware) = (value("ARGB_8888")?, value("RGB_565")?, value("HARDWARE")?);
    Ok(Java {
        vm: env.get_java_vm()?,
        create: env.get_static_method_id(&bitmap, "createBitmap", "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;")?,
        copy: env.get_method_id(&bitmap, "copy", "(Landroid/graphics/Bitmap$Config;Z)Landroid/graphics/Bitmap;")?,
        set_has_alpha: env.get_method_id(&bitmap, "setHasAlpha", "(Z)V")?,
        reconfigure: env.get_method_id(&bitmap, "reconfigure", "(IILandroid/graphics/Bitmap$Config;)V")?,
        allocation: env.get_method_id(&bitmap, "getAllocationByteCount", "()I")?,
        recycle: env.get_method_id(&bitmap, "recycle", "()V")?,
        done: env.get_method_id(&waiter, "done", "(Landroid/graphics/Bitmap;I)V")?,
        bitmap: env.new_global_ref(&bitmap)?,
        argb,
        rgb565,
        hardware,
    })
}

/// A decoded cover and its size in bytes.
#[derive(Clone)]
struct Drawn {
    bitmap: GlobalRef,
    bytes: usize,
}

/// Largest scratch buffer or Bitmap kept for reuse (a 512 x 512 cover; list and grid covers fit).
const KEEP_BYTES: usize = 512 * 512 * 4;

/// Reusable per-decode buffers: RGBA rows for RGB_565 packing, and the software Bitmap drawn into before
/// the GPU copy. One per concurrent decode.
#[derive(Default)]
struct Scratch {
    rgba: Vec<u8>,
    drawn: Option<GlobalRef>,
}

/// The loader's painter: covers into Bitmaps.
struct Bitmaps {
    hardware: bool,
    rgb565: bool,
    idle: Mutex<Vec<Scratch>>,
    /// Reusable buffers for [`colours`].
    colours: Mutex<Vec<Colours>>,
}

/// Why a Bitmap was not drawn.
enum Fail {
    Java,
    Decode(DecodeError),
}

impl From<jni::errors::Error> for Fail {
    fn from(_: jni::errors::Error) -> Fail {
        Fail::Java
    }
}

impl Paint for Bitmaps {
    type Picture = Drawn;

    fn paint(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<Drawn, DecodeError> {
        self.drawn(decoder, &Source::cover(bytes, width, height)?, None)
    }

    const COPIES: bool = true;

    fn paint_tile(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<(Drawn, Option<Tile>), DecodeError> {
        let source = Source::cover(bytes, width, height)?;
        let mut pixels = Vec::new();
        let drawn = self.drawn(decoder, &source, Some(&mut pixels))?;
        Ok((drawn, Some(source.tile(pixels))))
    }

    fn paint_copy(&self, decoder: &mut Decoder, copy: &[u8], width: u32, height: u32) -> Result<Drawn, DecodeError> {
        self.drawn(decoder, &Source::copy(copy, width, height)?, None)
    }

    fn bytes(picture: &Drawn) -> usize {
        picture.bytes
    }

    fn rest(&self) {
        let kept = std::mem::take(&mut *self.idle.lock());
        self.colours.lock().clear();
        let (Some(java), false) = (JAVA.get(), kept.is_empty()) else { return };
        let Some(mut env) = crate::attached(&java.vm) else { return };
        for mut scratch in kept {
            scratch.recycle(&mut env, java);
        }
        cleared(&mut env);
    }
}

/// A picture to draw into a Bitmap of `width` x `height`.
struct Source<'a> {
    bytes: &'a [u8],
    width: usize,
    height: usize,
    /// Drawn without blending, and in RGB_565 when allowed.
    opaque: bool,
    /// What makes the file's pixels a Bitmap's, which are premultiplied.
    alpha: Alpha,
}

impl<'a> Source<'a> {
    /// The cover `bytes` for a `width` x `height` view.
    fn cover(bytes: &'a [u8], width: u32, height: u32) -> Result<Source<'a>, DecodeError> {
        let head = nori_covers::header(bytes)?;
        let (width, height) = head.fill(width as usize, height as usize);
        Ok(Source { bytes, width, height, opaque: head.opaque(), alpha: Alpha::Premultiplied })
    }

    /// The file of a [`Source::tile`] drawn for a `width` x `height` view: a Bitmap's pixels already, at its size.
    fn copy(bytes: &'a [u8], width: u32, height: u32) -> Result<Source<'a>, DecodeError> {
        let head = nori_covers::header(bytes)?;
        if head.width > width as usize || head.height > height as usize {
            return Err(DecodeError::Corrupt("larger than its view".into()));
        }
        Ok(Source { bytes, width: head.width, height: head.height, opaque: Tile::opaque_in(bytes), alpha: Alpha::Straight })
    }

    fn tile(&self, pixels: Vec<u8>) -> Tile {
        Tile { image: Arc::new(Image { width: self.width as u32, height: self.height as u32, pixels: pixels.into() }), opaque: self.opaque }
    }
}

impl Bitmaps {
    /// `source` in a new Bitmap, its pixels as they are before RGB_565 also in `tile`.
    fn drawn(&self, decoder: &mut Decoder, source: &Source, mut tile: Option<&mut Vec<u8>>) -> Result<Drawn, DecodeError> {
        let Source { width: w, height: h, opaque, .. } = *source;
        let java = JAVA.get().ok_or(DecodeError::Target)?;
        let mut env = crate::attached(&java.vm).ok_or(DecodeError::Target)?;
        let small = opaque && self.rgb565;
        let (config, pixel) = if small { (&java.rgb565, 2) } else { (&java.argb, 4) };
        let mut scratch = self.idle.lock().pop().unwrap_or_default();
        let drawn = env.with_local_frame(4, |env| -> Result<GlobalRef, Fail> {
            let (w, h) = (w as jint, h as jint);
            if !self.hardware {
                let b = create(env, java, w, h, config)?;
                draw(env, decoder, &mut scratch.rgba, source, &b, false, tile.take())?;
                has_alpha(env, java, &b, !opaque)?;
                return Ok(env.new_global_ref(b)?);
            }
            let b = scratch.bitmap(env, java, w, h, config, pixel)?;
            draw(env, decoder, &mut scratch.rgba, source, b.as_obj(), false, tile.take())?;
            has_alpha(env, java, b.as_obj(), !opaque)?;
            let args = [JValue::Object(java.hardware.as_obj()).as_jni(), JValue::Bool(0).as_jni()];
            // SAFETY: `copy` is Bitmap's `(Bitmap.Config, boolean) -> Bitmap`, called on a Bitmap with those arguments.
            let gpu = unsafe { env.call_method_unchecked(b.as_obj(), java.copy, ReturnType::Object, &args) }.and_then(|v| v.l());
            match gpu {
                Ok(gpu) if !gpu.is_null() => Ok(env.new_global_ref(gpu)?),
                // No GPU copy (out of graphics memory): hand over the software Bitmap and stop reusing it.
                _ => {
                    cleared(env);
                    scratch.drawn = None;
                    Ok(b)
                }
            }
        });
        cleared(&mut env);
        scratch.drop_oversized(&mut env, java);
        self.idle.lock().push(scratch);
        let bytes = w * h * pixel;
        match drawn {
            Ok(bitmap) => Ok(Drawn { bitmap, bytes }),
            Err(Fail::Decode(e)) => Err(e),
            Err(Fail::Java) => Err(DecodeError::Target),
        }
    }
}

/// A new mutable software Bitmap.
fn create<'l>(env: &mut JNIEnv<'l>, java: &Java, w: jint, h: jint, config: &GlobalRef) -> Result<JObject<'l>, Fail> {
    let args = [JValue::Int(w).as_jni(), JValue::Int(h).as_jni(), JValue::Object(config.as_obj()).as_jni()];
    // SAFETY: `createBitmap` is the static `(int, int, Bitmap.Config) -> Bitmap`, called on Bitmap's class with those.
    let b = unsafe { env.call_static_method_unchecked(<&JClass>::from(java.bitmap.as_obj()), java.create, ReturnType::Object, &args) }?.l()?;
    if b.is_null() {
        return Err(Fail::Java);
    }
    Ok(b)
}

/// `setHasAlpha`: opaque Bitmaps skip blending when drawn.
fn has_alpha(env: &mut JNIEnv, java: &Java, b: &JObject, alpha: bool) -> Result<(), Fail> {
    // SAFETY: `setHasAlpha` is Bitmap's `(boolean) -> void`.
    unsafe { env.call_method_unchecked(b, java.set_has_alpha, ReturnType::Primitive(Primitive::Void), &[JValue::Bool(alpha.into()).as_jni()]) }?;
    Ok(())
}

impl Scratch {
    /// The kept Bitmap reconfigured to `w` x `h` in `config` if its allocation fits, else a new one.
    fn bitmap(&mut self, env: &mut JNIEnv, java: &Java, w: jint, h: jint, config: &GlobalRef, pixel: usize) -> Result<GlobalRef, Fail> {
        let need = w as usize * h as usize * pixel;
        if let Some(b) = &self.drawn {
            // SAFETY: `getAllocationByteCount` is Bitmap's `() -> int`.
            let has = unsafe { env.call_method_unchecked(b.as_obj(), java.allocation, ReturnType::Primitive(Primitive::Int), &[]) }?.i()?;
            if has as usize >= need {
                let args = [JValue::Int(w).as_jni(), JValue::Int(h).as_jni(), JValue::Object(config.as_obj()).as_jni()];
                // SAFETY: `reconfigure` is Bitmap's `(int, int, Bitmap.Config) -> void`, on a mutable Bitmap large enough.
                unsafe { env.call_method_unchecked(b.as_obj(), java.reconfigure, ReturnType::Primitive(Primitive::Void), &args) }?;
                return Ok(b.clone());
            }
        }
        self.recycle(env, java);
        let b = create(env, java, w, h, config)?;
        let b = env.new_global_ref(b)?;
        self.drawn = Some(b.clone());
        Ok(b)
    }

    /// Drops buffers and Bitmaps larger than [`KEEP_BYTES`].
    fn drop_oversized(&mut self, env: &mut JNIEnv, java: &Java) {
        if self.rgba.capacity() > KEEP_BYTES {
            self.rgba = Vec::new();
        }
        let Some(b) = &self.drawn else { return };
        // SAFETY: as in `bitmap`.
        let has = unsafe { env.call_method_unchecked(b.as_obj(), java.allocation, ReturnType::Primitive(Primitive::Int), &[]) }.and_then(|v| v.i());
        if has.map_or(true, |n| n as usize > KEEP_BYTES) {
            self.recycle(env, java);
        }
        cleared(env);
    }

    fn recycle(&mut self, env: &mut JNIEnv, java: &Java) {
        if let Some(b) = self.drawn.take() {
            // SAFETY: `recycle` is Bitmap's `() -> void`; nothing else holds this Bitmap.
            let _ = unsafe { env.call_method_unchecked(b.as_obj(), java.recycle, ReturnType::Primitive(Primitive::Void), &[]) };
        }
    }
}

/// Packs tight RGBA rows into RGB_565 rows `stride` bytes apart (each channel's top bits, as Android
/// does). Alpha is dropped: only opaque covers use RGB_565.
fn pack_565(rgba: &[u8], width: usize, height: usize, out: &mut [u8], stride: usize) {
    for y in 0..height {
        let from = &rgba[y * width * 4..(y + 1) * width * 4];
        let to = &mut out[y * stride..y * stride + width * 2];
        for (p, q) in from.as_chunks::<4>().0.iter().zip(to.as_chunks_mut::<2>().0) {
            let v = (u16::from(p[0]) >> 3) << 11 | (u16::from(p[1]) >> 2) << 5 | u16::from(p[2]) >> 3;
            *q = v.to_le_bytes();
        }
    }
}

/// Draws `source` into `bitmap`, whose size it has (`idct`: `Decoder::set_idct_scaling`).
#[allow(clippy::ptr_arg, reason = "the Android build resizes `rgba`")]
fn draw(env: &JNIEnv, decoder: &mut Decoder, rgba: &mut Vec<u8>, source: &Source, bitmap: &JObject, idct: bool, tile: Option<&mut Vec<u8>>) -> Result<(), Fail> {
    #[cfg(target_os = "android")]
    {
        let Some(mut b) = crate::look::bitmap::Locked::new_or_565(env, bitmap) else { return Err(Fail::Decode(DecodeError::Target)) };
        let (width, height, stride, rgb565) = (b.width, b.height, b.stride, b.rgb565);
        decoder.set_idct_scaling(idct);
        draw_rows(decoder, rgba, source, Target { px: b.pixels_mut(), width, height, stride }, rgb565, tile).map_err(Fail::Decode)
    }
    #[cfg(not(target_os = "android"))]
    Err(Fail::Decode(DecodeError::Target))
}

/// Draws `source` into a Bitmap's rows, those of an RGB_565 one packed through `rgba`; its RGBA pixels, in
/// tight rows, also into `tile`.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn draw_rows(decoder: &mut Decoder, rgba: &mut Vec<u8>, source: &Source, t: Target, rgb565: bool, tile: Option<&mut Vec<u8>>) -> Result<(), DecodeError> {
    let Target { px, width, height, stride } = t;
    if rgb565 {
        rgba.reserve_exact((width * height * 4).saturating_sub(rgba.len()));
        rgba.resize(width * height * 4, 0);
        decoder.decode_into(source.bytes, Target { px: rgba, width, height, stride: width * 4 }, source.alpha)?;
        pack_565(rgba, width, height, px, stride);
        if let Some(tile) = tile {
            tile.extend_from_slice(rgba);
        }
        return Ok(());
    }
    decoder.decode_into(source.bytes, Target { px: &mut *px, width, height, stride }, source.alpha)?;
    if let Some(tile) = tile {
        tile.reserve_exact(width * height * 4);
        (0..height).for_each(|y| tile.extend_from_slice(&px[y * stride..][..width * 4]));
    }
    Ok(())
}

fn code(e: &nori_covers::Error) -> jint {
    match e {
        nori_covers::Error::Decode(DecodeError::Unknown) => UNKNOWN,
        nori_covers::Error::Decode(DecodeError::Target) => BAD_BITMAP,
        nori_covers::Error::Decode(_) | nori_covers::Error::Panicked(_) => BROKEN,
        nori_covers::Error::Closed | nori_covers::Error::NoThread => CLOSED,
        nori_covers::Error::NotKept => NOT_KEPT,
        nori_covers::Error::Transport { kind, .. } => NETWORK + *kind as jint,
        nori_covers::Error::Status(s) => HTTP + jint::from(*s),
    }
}

/// Calls the waiter's `done`, on the loader thread.
fn deliver(waiter: &GlobalRef, r: Result<Drawn, nori_covers::Error>, shown: Shown) {
    let Some(java) = JAVA.get() else { return };
    let Some(mut env) = crate::attached(&java.vm) else { return };
    let null = JObject::null();
    let (bitmap, status) = match (&r, shown) {
        (Ok(d), Shown::StandIn) => (d.bitmap.as_obj(), STAND_IN),
        (Ok(d), Shown::Own) => (d.bitmap.as_obj(), OK),
        (Err(e), _) => (&null, code(e)),
    };
    let args = [JValue::Object(bitmap).as_jni(), JValue::Int(status).as_jni()];
    // SAFETY: `done` is `CoverPixels.Waiter`'s `(Bitmap, int) -> void`, and `waiter` implements it.
    let _ = unsafe { env.call_method_unchecked(waiter.as_obj(), java.done, ReturnType::Primitive(Primitive::Void), &args) };
    cleared(&mut env);
}

type Covers = Loader<Bitmaps>;

fn loader<'a>(h: jlong) -> Option<&'a Covers> {
    // SAFETY: a non-zero `h` came from `open`; Kotlin never passes it after `close`.
    unsafe { crate::handle(h) }
}

/// The cover file at `url` from the disk of loader `h` into `out`; a miss warms it for next time.
pub(crate) fn kept(h: jlong, url: &str, out: &mut Vec<u8>) -> bool {
    loader(h).is_some_and(|l| l.kept(url, out))
}

/// Imagination's Vulkan driver, there on a device whose GPU is PowerVR.
const POWERVR_VULKAN: &str = "/vendor/lib64/hw/vulkan.powervr.so";

/// `nori_covers::hardware_bitmaps` on this device's GPU; `platform`: Android 9 or later.
extern "system" fn hardware_bitmaps(platform: jboolean) -> jboolean {
    nori_core::door::door_or(0, || {
        let gpu = if std::path::Path::new(POWERVR_VULKAN).exists() { nori_covers::Gpu::PowerVr } else { nori_covers::Gpu::Other };
        nori_covers::hardware_bitmaps(platform != 0, gpu) as jboolean
    })
}

/// A loader fetching through `net` (a `CoverNet` handle from `uniffiCloneHandle()`, taken over) with a
/// disk cache in `dir` of at most `disk_bytes` and downloads' covers kept in `kept_dir`, its covers hardware Bitmaps with `hardware`
/// ([`hardware_bitmaps`]). Cheap: nothing is read until the first request. 0 when the Java side is missing.
extern "system" fn open(env: JNIEnv, _: JClass, net: jlong, dir: JString, kept_dir: JString, disk_bytes: jlong, hardware: jboolean, rgb565: jboolean) -> jlong {
    nori_core::door::door_or(0, || {
        // SAFETY: Kotlin passes `CoverNet.uniffiCloneHandle()`, once.
        let net = unsafe { crate::uniffi_object::<CoverNet>(net) };
        if JAVA.get().is_none() {
            return 0;
        }
        let (Some(dir), Some(kept_dir)) = (with_str(&env, &dir, |d| PathBuf::from(d)), with_str(&env, &kept_dir, |d| PathBuf::from(d))) else { return 0 };
        let config = Config { disk_bytes: disk_bytes.max(0) as u64, kept_dir: Some(kept_dir), memory_bytes: 0, ..Config::new(dir) };
        let paint = Bitmaps { hardware: hardware != 0, rgb565: rgb565 != 0, idle: Mutex::new(Vec::new()), colours: Mutex::new(Vec::new()) };
        Box::into_raw(Box::new(Loader::with_paint(config, net, paint))) as jlong
    })
}

/// Stops the loader after current work; pending waiters get `CLOSED`.
extern "system" fn close(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        if h != 0 {
            // SAFETY: `h` came from `open` and Kotlin closes it once.
            drop(unsafe { Box::from_raw(h as *mut Covers) });
        }
    })
}

/// Requests the cover at `url` filling `width` x `height` (0 x 0: natural size, at most 2048 a side), with
/// `kept` from what is kept only (`NOT_KEPT` rather than a fetch). `waiter.done` is called with the Bitmap
/// or null and a status, once; before it, with `STAND_IN`, the first of `stand_ins` (the same cover's other
/// addresses, best first) that is kept on disk, while the cover's own comes
/// ([`Loader::request_standing_in`]). Returns a ticket handle that [`cancel`] must take back exactly once;
/// 0 when there is no loader.
#[allow(clippy::too_many_arguments)]
extern "system" fn request(mut env: JNIEnv, _: JClass, h: jlong, url: JString, stand_ins: JObjectArray, width: jint, height: jint, kept: jboolean, waiter: JObject) -> jlong {
    nori_core::door::door_or(0, || {
        let Some(loader) = loader(h) else { return 0 };
        let Ok(waiter) = env.new_global_ref(&waiter) else { return 0 };
        let (w, h) = (width.max(0) as u32, height.max(0) as u32);
        let stand_ins = strings(&mut env, &stand_ins);
        let ticket = with_str(&env, &url, |url| {
            if kept != 0 {
                loader.request_kept(url, w, h, move |r| deliver(&waiter, r, Shown::Own))
            } else {
                loader.request_standing_in(url, &stand_ins, w, h, move |r, shown| deliver(&waiter, r, shown))
            }
        });
        ticket.map_or(0, |t| Box::into_raw(Box::new(t)) as jlong)
    })
}

/// The strings of `array`, none for null.
fn strings(env: &mut JNIEnv, array: &JObjectArray) -> Vec<String> {
    if array.is_null() {
        return Vec::new();
    }
    let n = env.get_array_length(array).unwrap_or(0);
    (0..n)
        .filter_map(|i| {
            let s = JString::from(env.get_object_array_element(array, i).ok()?);
            let out = with_str(env, &s, str::to_string);
            let _ = env.delete_local_ref(s);
            out
        })
        .collect()
}

/// Which of the pictures Kotlin keeps of a cover's addresses stands in while its own comes: `kept[i]` the
/// pixels kept of address `i` (the cover's own first), 0 for none ([`nori_covers::stand_in`]); -1 for
/// none. `@FastNative`: reads the array and returns.
extern "system" fn stand_in(env: JNIEnv, _: JClass, kept: JLongArray) -> jint {
    nori_core::door::door_or(-1, || {
        let n = env.get_array_length(&kept).unwrap_or(0).max(0) as usize;
        let mut areas = vec![0i64; n];
        if env.get_long_array_region(&kept, 0, &mut areas).is_err() {
            return -1;
        }
        let areas: Vec<u64> = areas.into_iter().map(|a| a.max(0) as u64).collect();
        nori_covers::stand_in(&areas).map_or(-1, |i| i as jint)
    })
}

/// Releases a request's ticket. A callback already in flight may still arrive; Kotlin ignores it
/// (`CoverLoader.Request`). `@FastNative`: never waits.
extern "system" fn cancel(_: JNIEnv, _: JClass, ticket: jlong) {
    nori_core::door::door(|| {
        if ticket != 0 {
            // SAFETY: `ticket` came from `request` and Kotlin hands each back once.
            drop(unsafe { Box::from_raw(ticket as *mut Ticket) });
        }
    })
}

/// `covers::is_provider_cover`, per list row: `@FastNative`, copies the string once.
extern "system" fn is_provider(env: JNIEnv, _: JClass, url: JString) -> jboolean {
    nori_core::door::door_or(0, || {
        with_str(&env, &url, nori_core::covers::is_provider_cover).unwrap_or(false) as jboolean
    })
}

/// Fetches `url` to disk without decoding (a download's covers).
extern "system" fn warm(env: JNIEnv, _: JClass, h: jlong, url: JString) {
    nori_core::door::door(|| {
        if let Some(loader) = loader(h) {
            with_str(&env, &url, |url| loader.warm(url));
        }
    })
}

/// `Loader::keep_only` for `owner`, `urls` one a line: blocks while it fetches the covers not on the device.
extern "system" fn keep_only(env: JNIEnv, _: JClass, h: jlong, owner: JString, urls: JString) {
    nori_core::door::door(|| {
        let Some(loader) = loader(h) else { return };
        let (Some(owner), Some(urls)) = (with_str(&env, &owner, str::to_owned), with_str(&env, &urls, |u| u.lines().map(str::to_owned).collect::<Vec<_>>())) else { return };
        loader.keep_only(&owner, &urls);
    })
}

/// The first eight bytes of `Loader::key`: one cover through any address or token, for the app's memory
/// caches; 0 for none (a null address, a failure), which Kotlin keeps nothing under. `@FastNative`;
/// without a loader, the key of the URL as it is.
extern "system" fn key(env: JNIEnv, _: JClass, h: jlong, url: JString) -> jlong {
    nori_core::door::door_or(0, || {
        let key = with_str(&env, &url, |url| match loader(h) {
            Some(loader) => loader.key(url),
            None => nori_covers::Key::of(&nori_core::covers::CoverNet::default(), url),
        });
        key.map_or(0, |k| i64::from_be_bytes(k.0[..8].try_into().expect("16 bytes")))
    })
}

/// `Loader::trim`: idle threads end, and reused Bitmaps, buffers and provider files are freed (low memory).
extern "system" fn rest(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        if let Some(loader) = loader(h) {
            loader.trim();
        }
    })
}

/// `Loader::show`: whether any app screen is visible; hidden, the loader rests.
extern "system" fn show(_: JNIEnv, _: JClass, h: jlong, shown: jboolean) {
    nori_core::door::door(|| {
        if let Some(loader) = loader(h) {
            loader.show(shown != 0);
        }
    })
}

/// Deletes the disk cache. Off the main thread.
extern "system" fn clear(_: JNIEnv, _: JClass, h: jlong) {
    nori_core::door::door(|| {
        if let Some(loader) = loader(h) {
            loader.clear_disk();
        }
    })
}

/// Reusable buffers for [`colours`].
#[derive(Default)]
struct Colours {
    decoder: Decoder,
    bytes: Vec<u8>,
    rgba: Vec<u8>,
    argb: Vec<u32>,
}

/// Bits of [`colours`]'s result.
const PLAIN: jint = 1;
const WASH: jint = 2;
const BLACK: jint = 4;

/// Page colours (`look::page`) for the cover at `url`, decoded to fit `side` x `side` without a Bitmap:
/// its page into `out` and `wash`, AMOLED black into `black`, each when not null (one decode for
/// both). With `kept`, from the file kept on disk only (a miss is 0, and the file is fetched for next time).
/// Returns the bits written; 0 for no cover. May hit the network without `kept`: off the main thread.
#[allow(clippy::too_many_arguments)]
extern "system" fn colours(env: JNIEnv, _: JClass, h: jlong, url: JString, side: jint, kept: jboolean, out: JIntArray, wash: JObject, black: JIntArray) -> jint {
    nori_core::door::door_or(0, || {
        let Some(loader) = loader(h) else { return 0 };
        let mut c = loader.paint().colours.lock().pop().unwrap_or_default();
        // Unwinding out of a JNI native aborts the app.
        let answer = panic::catch_unwind(AssertUnwindSafe(|| {
            let read = with_str(&env, &url, |url| if kept != 0 { loader.kept(url, &mut c.bytes) } else { loader.read(url, &mut c.bytes).is_ok() });
            if read != Some(true) {
                return 0;
            }
            let Ok(head) = nori_covers::header(&c.bytes) else { return 0 };
            let k = (side.max(1) as f64 / head.width.max(head.height) as f64).min(1.0);
            let (w, h) = (((head.width as f64 * k).round() as usize).max(1), ((head.height as f64 * k).round() as usize).max(1));
            c.rgba.reserve_exact((w * h * 4).saturating_sub(c.rgba.len()));
            c.rgba.resize(w * h * 4, 0);
            if c.decoder.decode_into(&c.bytes, Target { px: &mut c.rgba, width: w, height: h, stride: w * 4 }, Alpha::Straight).is_err() {
                return 0;
            }
            c.argb.clear();
            c.argb.reserve_exact(w * h);
            c.argb.extend(c.rgba.as_chunks::<4>().0.iter().map(|p| u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])));
            let mut answer = 0;
            if !out.is_null() {
                answer |= match crate::look::page(&env, &c.argb, w, h, false, &out, &wash) {
                    0 => 0,
                    1 => PLAIN,
                    _ => PLAIN | WASH,
                };
            }
            if !black.is_null() && crate::look::page(&env, &c.argb, w, h, true, &black, &JObject::null()) != 0 {
                answer |= BLACK;
            }
            answer
        }))
        .unwrap_or_else(|_| {
            c = Colours::default();
            0
        });
        if c.bytes.capacity() > KEEP_BYTES {
            c.bytes = Vec::new();
        }
        loader.paint().colours.lock().push(c);
        answer
    })
}

/// Decoder state reused by [`decode_file`].
struct Kept {
    decoder: Decoder,
    rgba: Vec<u8>,
    bytes: Vec<u8>,
}

thread_local! {
    /// Thread-local: `decode_file` takes no handle, and the benchmark should not time allocations.
    static KEPT: RefCell<Kept> = RefCell::new(Kept { decoder: Decoder::new(), rgba: Vec::new(), bytes: Vec::new() });
}

/// Decodes the file at `path` into `bitmap` (mutable software ARGB_8888/RGB_565), for the debug build's
/// `coverbench`. Not on the main thread.
extern "system" fn decode_file(mut env: JNIEnv, _: JClass, path: JString, bitmap: JObject, idct: jboolean) -> jint {
    nori_core::door::door_or(BROKEN, || {
        panic::catch_unwind(AssertUnwindSafe(|| decode_kept(&mut env, &path, &bitmap, idct))).unwrap_or_else(|_| {
            KEPT.replace(Kept { decoder: Decoder::new(), rgba: Vec::new(), bytes: Vec::new() });
            BROKEN
        })
    })
}

fn decode_kept(env: &mut JNIEnv, path: &JString, bitmap: &JObject, idct: jboolean) -> jint {
    KEPT.with_borrow_mut(|kept| {
        let read = with_str(env, path, |p| {
            kept.bytes.clear();
            std::fs::File::open(p).and_then(|mut f| f.read_to_end(&mut kept.bytes)).is_ok()
        });
        if read != Some(true) {
            return UNREADABLE;
        }
        // The Bitmap's own size counts, whatever the file's.
        let source = Source { bytes: &kept.bytes, width: 0, height: 0, opaque: false, alpha: Alpha::Premultiplied };
        match draw(env, &mut kept.decoder, &mut kept.rgba, &source, bitmap, idct != 0, None) {
            Ok(()) => OK,
            Err(Fail::Decode(DecodeError::Unknown)) => UNKNOWN,
            Err(Fail::Decode(DecodeError::Target)) | Err(Fail::Java) => BAD_BITMAP,
            Err(Fail::Decode(_)) => BROKEN,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kotlin_glue() {
        let rgba = [255, 255, 255, 255, 0, 0, 0, 255, 0xF8, 0x04, 0x08, 255, 0x07, 0xFC, 0xF7, 255];
        // 2x2 into rows padded to three pixels; padding untouched.
        let mut out = [0xAAu8; 12];
        pack_565(&rgba, 2, 2, &mut out, 6);
        let px = |i: usize| u16::from_le_bytes([out[i], out[i + 1]]);
        assert_eq!((px(0), px(2), px(4)), (0xFFFF, 0x0000, 0xAAAA));
        assert_eq!(px(6), 0b1111_1000_0010_0001, "red's top five, green's top six, blue's top five");
        assert_eq!(px(8), 0b0000_0111_1111_1110);
        assert_eq!(px(10), 0xAAAA);

        // Error codes for kotlin.
        assert_eq!(code(&nori_covers::Error::Decode(DecodeError::Unknown)), UNKNOWN);
        assert_eq!(code(&nori_covers::Error::Decode(DecodeError::Corrupt("x".into()))), BROKEN);
        assert_eq!(code(&nori_covers::Error::Status(404)), 1404);
        assert_eq!(code(&nori_covers::Error::Closed), CLOSED);
        assert_eq!(code(&nori_covers::Error::NotKept), NOT_KEPT);
        let timeout = nori_covers::Error::Transport { kind: nori_core::transport::FailureKind::Timeout, detail: None };
        assert_eq!(code(&timeout), NETWORK + 4, "FailureKind's own order, which Kotlin reads its name from");
    }

    /// [`Bitmaps`] with rows in memory for Bitmaps, padded as a Bitmap's may be.
    struct Rows {
        rgb565: bool,
    }

    /// Width, height, whether opaque, whether RGB_565, and the rows.
    type Bitmap = Arc<(usize, usize, bool, bool, Vec<u8>)>;

    impl Rows {
        fn drawn(&self, decoder: &mut Decoder, source: &Source, tile: Option<&mut Vec<u8>>) -> Result<Bitmap, DecodeError> {
            let Source { width, height, opaque, .. } = *source;
            let rgb565 = opaque && self.rgb565;
            let stride = width * if rgb565 { 2 } else { 4 } + 12;
            let mut px = vec![0; stride * height];
            decoder.set_idct_scaling(false);
            draw_rows(decoder, &mut Vec::new(), source, Target { px: &mut px, width, height, stride }, rgb565, tile)?;
            Ok(Arc::new((width, height, opaque, rgb565, px)))
        }
    }

    impl Paint for Rows {
        type Picture = Bitmap;
        const COPIES: bool = true;

        fn paint(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<Bitmap, DecodeError> {
            self.drawn(decoder, &Source::cover(bytes, width, height)?, None)
        }

        fn paint_tile(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<(Bitmap, Option<Tile>), DecodeError> {
            let source = Source::cover(bytes, width, height)?;
            let mut pixels = Vec::new();
            let drawn = self.drawn(decoder, &source, Some(&mut pixels))?;
            Ok((drawn, Some(source.tile(pixels))))
        }

        fn paint_copy(&self, decoder: &mut Decoder, copy: &[u8], width: u32, height: u32) -> Result<Bitmap, DecodeError> {
            self.drawn(decoder, &Source::copy(copy, width, height)?, None)
        }

        fn bytes(picture: &Bitmap) -> usize {
            picture.4.len()
        }
    }

    /// Smooth color with an alpha that runs from clear to solid, or solid throughout.
    fn png(width: u32, height: u32, solid: bool) -> Vec<u8> {
        let at = |x: u32, y: u32| [x * 255 / width, y * 255 / height, (x * 7 + y * 3) % 256, if solid { 255 } else { (x + y) * 255 / (width + height) }].map(|c| c as u8);
        let pixels: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |x| at(x, y))).collect();
        Tile { image: Arc::new(Image { width, height, pixels: pixels.into() }), opaque: false }.file().unwrap()
    }

    /// A tile's copy draws the Bitmap its cover did, to the byte and in the same form, whatever the
    /// cover's alpha and shape and in either pixel form; one cut short or too large draws nothing.
    #[test]
    fn a_copy_draws_the_same_bitmap() {
        let jpeg = include_bytes!("../../covers/testdata/photo.jpg").to_vec();
        let covers = [("jpeg", jpeg), ("alpha", png(700, 700, false)), ("solid png", png(700, 700, true)), ("wide", png(900, 100, false)), ("tall", png(90, 1300, true))];
        for (name, cover) in &covers {
            for rgb565 in [false, true] {
                for side in [1, 24, 132, 480] {
                    let (paint, mut d) = (Rows { rgb565 }, Decoder::new());
                    let today = paint.paint(&mut d, cover, side, side).unwrap();
                    let (drawn, tile) = paint.paint_tile(&mut d, cover, side, side).unwrap();
                    assert_eq!(today, drawn, "{name} {side}");
                    let copy = tile.unwrap().file().unwrap();
                    assert_eq!(today, paint.paint_copy(&mut d, &copy, side, side).unwrap(), "{name} {side} from its copy");
                    assert!(paint.paint_copy(&mut d, &copy[..copy.len() / 2], side, side).is_err());
                    // The other pixel form, a setting of the loader's, draws from the same copy.
                    let other = Rows { rgb565: !rgb565 };
                    assert_eq!(other.paint(&mut d, cover, side, side).unwrap(), other.paint_copy(&mut d, &copy, side, side).unwrap());
                }
            }
        }
        let copy = png(64, 64, true);
        assert!(Rows { rgb565: false }.paint_copy(&mut Decoder::new(), &copy, 63, 64).is_err());
    }
}
