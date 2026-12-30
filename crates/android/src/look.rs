//! `nori_look` for Kotlin: page colours from cover pixels (wash drawn straight into a Bitmap, look into an
//! int array), seek bar pacing, and per-frame lyric clock queries (primitives in, packed `long` out).

use jni::objects::{JClass, JIntArray, JLongArray, JObject};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::JNIEnv;
use nori_look::cover::derive;
#[cfg(target_os = "android")]
use nori_look::cover::WASH_OUT;
use nori_look::dress;
use nori_look::theme::{Dye, Palette};
use nori_look::lyrics::LyricClock;
use nori_look::motion::SeekPace;

use crate::{native, Class};

pub(crate) static COVER: Class = Class {
    name: c"dev/nori/music/look/CoverLook",
    methods: &[
        native!(c"mix", c"([I[IF[I)V", mix),
        native!(c"seekTimes", c"(ZFJJJ)J", seek_times),
        native!(c"einkSeek", c"(JJ)J", eink_seek),
        native!(c"seekStep", c"(FFFFF)J", seek_step),
        native!(c"seekPaceNew", c"(JZF)J", seek_pace_new),
        native!(c"seekPaceFree", c"(J)V", seek_pace_free),
        native!(c"seekPaceSync", c"(JJJ)V", seek_pace_sync),
        native!(c"seekPaceHold", c"(JFJJ)V", seek_pace_hold),
        native!(c"seekPaceStep", c"(JJJFFF)I", seek_pace_step),
        native!(c"transportGlyph", c"(ZZZ)I", transport_glyph),
        native!(c"heroButtons", c"(ZZZZZ)I", hero_buttons),
        native!(c"plain", c"([I[I)V", plain),
        native!(c"accented", c"([III[I)V", accented),
        native!(c"dyed", c"([I[IZ[ILandroid/graphics/Bitmap;)I", dyed),
    ],
};

pub(crate) static LYRICS: Class = Class {
    name: c"dev/nori/music/look/LyricsJni",
    methods: &[
        native!(c"destroy", c"(J)V", lyrics_destroy),
        native!(c"sweeps", c"(J)Z", lyrics_sweeps),
        native!(c"at", c"(JJZZZJ)J", lyrics_at),
        native!(c"shown", c"(J)J", lyrics_shown),
        native!(c"shownMs", c"(J)J", lyrics_shown_ms),
        native!(c"tap", c"(JI)J", lyrics_tap),
        native!(c"land", c"(JI)V", lyrics_land),
        native!(c"strength", c"(ZII)F", lyrics_strength),
        native!(c"matchingLine", c"([JI[JZ)I", lyrics_matching_line),
    ],
};

/// A software ARGB_8888 (or, if accepted, RGB_565) Bitmap's pixels, locked through libjnigraphics for the
/// value's lifetime. Other formats, hardware Bitmaps and inconsistent sizes are refused.
#[cfg(target_os = "android")]
pub(crate) mod bitmap {
    use jni::objects::JObject;
    use jni::JNIEnv;
    use std::ffi::c_void;

    #[repr(C)]
    struct Info {
        width: u32,
        height: u32,
        stride: u32,
        format: i32,
        flags: u32,
    }
    const RGBA_8888: i32 = 1;
    const RGB_565: i32 = 4;

    #[link(name = "jnigraphics")]
    extern "C" {
        fn AndroidBitmap_getInfo(env: *mut jni::sys::JNIEnv, bitmap: jni::sys::jobject, info: *mut Info) -> i32;
        fn AndroidBitmap_lockPixels(env: *mut jni::sys::JNIEnv, bitmap: jni::sys::jobject, addr: *mut *mut c_void) -> i32;
        fn AndroidBitmap_unlockPixels(env: *mut jni::sys::JNIEnv, bitmap: jni::sys::jobject) -> i32;
    }

    pub struct Locked {
        env: *mut jni::sys::JNIEnv,
        obj: jni::sys::jobject,
        pub px: *mut u8,
        pub width: usize,
        pub height: usize,
        pub stride: usize,
        /// RGB_565 (only from `new_or_565`).
        pub rgb565: bool,
    }

    impl Locked {
        pub fn new(env: &JNIEnv, bitmap: &JObject) -> Option<Locked> {
            Locked::lock(env, bitmap, false)
        }

        /// Also accepts RGB_565; `rgb565` says which it is.
        pub fn new_or_565(env: &JNIEnv, bitmap: &JObject) -> Option<Locked> {
            Locked::lock(env, bitmap, true)
        }

        fn lock(env: &JNIEnv, bitmap: &JObject, take_565: bool) -> Option<Locked> {
            let (e, o) = (env.get_raw(), bitmap.as_raw());
            if o.is_null() {
                return None;
            }
            let mut info = Info { width: 0, height: 0, stride: 0, format: 0, flags: 0 };
            // SAFETY: `e` is this call's live JNIEnv and `o` a non-null Bitmap reference it holds.
            if unsafe { AndroidBitmap_getInfo(e, o, &mut info) } != 0 {
                return None;
            }
            let rgb565 = match info.format {
                RGBA_8888 => false,
                RGB_565 if take_565 => true,
                _ => return None,
            };
            let (width, height, stride) = (info.width as usize, info.height as usize, info.stride as usize);
            if width == 0 || height == 0 || stride < width * if rgb565 { 2 } else { 4 } {
                return None;
            }
            let mut addr: *mut c_void = std::ptr::null_mut();
            // SAFETY: as above; the pixels stay locked until `drop` unlocks them.
            if unsafe { AndroidBitmap_lockPixels(e, o, &mut addr) } != 0 || addr.is_null() {
                return None;
            }
            Some(Locked { env: e, obj: o, px: addr as *mut u8, width, height, stride, rgb565 })
        }

        fn row_bytes(&self) -> usize {
            self.width * if self.rgb565 { 2 } else { 4 }
        }

        pub fn row_mut(&mut self, y: usize) -> &mut [u8] {
            assert!(y < self.height);
            // SAFETY: the locked pixels are `height` rows `stride` bytes apart, each at least `row_bytes`
            // long (checked in `lock`), `y` is one of them, and `&mut self` keeps the row to one writer.
            unsafe { std::slice::from_raw_parts_mut(self.px.add(y * self.stride), self.row_bytes()) }
        }

        /// All rows, `stride` bytes apart; the last one without padding.
        pub fn pixels_mut(&mut self) -> &mut [u8] {
            // SAFETY: as in `row_mut`: the last row starts `(height - 1) * stride` bytes in and holds
            // `row_bytes`, and `&mut self` keeps the pixels to one writer.
            unsafe { std::slice::from_raw_parts_mut(self.px, (self.height - 1) * self.stride + self.row_bytes()) }
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            // SAFETY: locked in `lock` through the same JNIEnv and reference, which outlive this value.
            unsafe { AndroidBitmap_unlockPixels(self.env, self.obj) };
        }
    }
}

/// ARGB to a Bitmap's premultiplied RGBA bytes, as `Bitmap.setPixels` stores it.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn premultiplied(argb: u32, out: &mut [u8]) {
    let a = argb >> 24;
    let c = |v: u32| if a == 255 { v } else { (v * a + 127) / 255 };
    out[0] = c((argb >> 16) & 0xFF) as u8;
    out[1] = c((argb >> 8) & 0xFF) as u8;
    out[2] = c(argb & 0xFF) as u8;
    out[3] = a as u8;
}

/// The page for a cover's ARGB `pixels`: its look into `out` (`dress::LEN` ints), its wash into `wash` (a
/// mutable `WASH_OUT`² ARGB_8888 Bitmap). Returns 0 no page, 1 page, 2 page and wash.
pub(crate) fn page(env: &JNIEnv, pixels: &[u32], w: usize, h: usize, amoled: bool, out: &JIntArray, wash: &JObject) -> jint {
    let c = derive(pixels, w, h, amoled);
    let look = dress::page(c.edge, c.background, c.on, c.accent, c.wash_edge).map(|v| v as i32);
    if env.set_int_array_region(out, 0, &look).is_err() {
        return 0;
    }
    let Some(pixels) = c.wash else { return 1 };
    #[cfg(target_os = "android")]
    {
        let Some(mut w) = bitmap::Locked::new(env, wash) else { return 1 };
        if w.width != WASH_OUT || w.height != WASH_OUT {
            return 1;
        }
        for y in 0..WASH_OUT {
            let row = w.row_mut(y);
            for (x, px) in row.chunks_exact_mut(4).enumerate() {
                premultiplied(pixels[y * WASH_OUT + x], px);
            }
        }
        2
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (wash, pixels);
        1
    }
}

/// `dress::mix` of two looks at `t`, per cross-fade frame; no allocation.
extern "system" fn mix(env: JNIEnv, _: JClass, from: JIntArray, to: JIntArray, t: jfloat, out: JIntArray) {
    nori_core::door::door(|| {
        let (mut a, mut b) = ([0i32; dress::LEN], [0i32; dress::LEN]);
        if env.get_int_array_region(&from, 0, &mut a).is_err() || env.get_int_array_region(&to, 0, &mut b).is_err() {
            return;
        }
        let mut mixed = [0u32; dress::LEN];
        dress::mix(&a.map(|v| v as u32), &b.map(|v| v as u32), t, &mut mixed);
        let _ = env.set_int_array_region(&out, 0, &mixed.map(|v| v as i32));
    })
}

/// `dress::plain`: `roles` is the 10 `dress::Scheme` colours in field order.
extern "system" fn plain(env: JNIEnv, _: JClass, roles: JIntArray, out: JIntArray) {
    nori_core::door::door(|| {
        let mut r = [0i32; 10];
        if env.get_int_array_region(&roles, 0, &mut r).is_err() {
            return;
        }
        let r = r.map(|v| v as u32);
        let s = dress::Scheme {
            background: r[0], on: r[1], on_variant: r[2], primary: r[3], on_primary: r[4], surface_variant: r[5],
            surface_container: r[6], surface_container_high: r[7], secondary_container: r[8], outline_variant: r[9],
        };
        let _ = env.set_int_array_region(&out, 0, &dress::plain(&s).map(|v| v as i32));
    })
}

/// `dress::accented`: `table`'s look with the theme's accent, `light` or `dark`, into `out`.
extern "system" fn accented(env: JNIEnv, _: JClass, table: JIntArray, light: jint, dark: jint, out: JIntArray) {
    nori_core::door::door(|| {
        let mut t = [0i32; dress::LEN];
        if env.get_int_array_region(&table, 0, &mut t).is_err() {
            return;
        }
        let _ = env.set_int_array_region(&out, 0, &dress::accented(&t.map(|v| v as u32), light as u32, dark as u32).map(|v| v as i32));
    })
}

/// `dress::dyed`: `table`'s cover page on the season's paper dyed with its edge, into `out`. `palettes`
/// holds the light then the dark `theme::Palette` the app wears, each page, surface, ink, accent, on.
/// `wash`, when not null, is a mutable ARGB_8888 copy of the cover's wash, dyed in place. Returns 0
/// nothing written, 1 the look, 2 the look and the wash.
extern "system" fn dyed(env: JNIEnv, _: JClass, table: JIntArray, palettes: JIntArray, dark: jboolean, out: JIntArray, wash: JObject) -> jint {
    nori_core::door::door_or(0, || {
        let (mut t, mut p) = ([0i32; dress::LEN], [0i32; 10]);
        if env.get_int_array_region(&table, 0, &mut t).is_err() || env.get_int_array_region(&palettes, 0, &mut p).is_err() {
            return 0;
        }
        let (t, p) = (t.map(|v| v as u32), p.map(|v| v as u32));
        let palette = |c: &[u32]| Palette { page: c[0], surface: c[1], ink: c[2], accent: c[3], on: c[4] };
        let dye = Dye::new(t[dress::EDGE], palette(&p[..5]), palette(&p[5..]), dark != 0);
        if env.set_int_array_region(&out, 0, &dress::dyed(&t, &dye).map(|v| v as i32)).is_err() {
            return 0;
        }
        #[cfg(target_os = "android")]
        {
            let Some(mut w) = bitmap::Locked::new(&env, &wash) else { return 1 };
            if (w.width, w.height) != (nori_look::cover::WASH_OUT, nori_look::cover::WASH_OUT) {
                return 1;
            }
            // The wash is opaque, so its premultiplied channels are its colour.
            let mut argb = Vec::with_capacity(w.width * w.height);
            for y in 0..w.height {
                argb.extend(w.row_mut(y).chunks_exact(4).map(|px| u32::from(px[3]) << 24 | u32::from(px[0]) << 16 | u32::from(px[1]) << 8 | u32::from(px[2])));
            }
            dye.dye_wash(&mut argb);
            for (y, row) in argb.chunks_exact(w.width).enumerate() {
                for (px, &c) in w.row_mut(y).chunks_exact_mut(4).zip(row) {
                    premultiplied(c, px);
                }
            }
            2
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = wash;
            1
        }
    })
}

/// [`nori_core::stage::seek_times`] per scrub frame, packed `at_s << 32 | left_s`.
extern "system" fn seek_times(dragging: jboolean, drag: jfloat, held_ms: jlong, position_ms: jlong, duration_ms: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        let t = nori_core::stage::seek_times(dragging != 0, drag, held_ms, position_ms, duration_ms);
        ((t.at_s.clamp(0, u32::MAX as i64)) << 32) | t.left_s.clamp(0, u32::MAX as i64)
    })
}

/// [`nori_look::eink::EinkSeek`], packed `blocks << 56 | filled << 48 | minutes << 32 | next_ms`.
extern "system" fn eink_seek(position_ms: jlong, duration_ms: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        let s = nori_look::eink::EinkSeek::at(position_ms, duration_ms);
        ((s.blocks as i64) << 56) | ((s.filled as i64) << 48) | ((s.minutes.min(0xFFFF) as i64) << 32) | s.next_ms.clamp(0, u32::MAX as i64)
    })
}

/// `stage::transport_glyph` as its `TransportGlyph` ordinal.
extern "system" fn transport_glyph(playing: jboolean, buffering: jboolean, waited: jboolean) -> jint {
    nori_core::door::door_or(0, || {
        use nori_core::stage::TransportGlyph;
        match nori_core::stage::transport_glyph(playing != 0, buffering != 0, waited != 0) {
            TransportGlyph::Play => 0,
            TransportGlyph::Pause => 1,
            TransportGlyph::Spinner => 2,
        }
    })
}

/// `pages::hero_buttons`, packed by `HeroButtons::pack`.
extern "system" fn hero_buttons(here: jboolean, playing: jboolean, buffering: jboolean, can_play: jboolean, can_shuffle: jboolean) -> jint {
    nori_core::door::door_or(0, || {
        nori_core::pages::hero_buttons(here != 0, playing != 0, buffering != 0, can_play != 0, can_shuffle != 0).pack()
    })
}

/// `nori_look::motion::seek_step`, packed `bar bits << 32 | wait`; failed, the bar settled at `target`.
extern "system" fn seek_step(bar: jfloat, target: jfloat, dt_s: jfloat, width_px: jfloat, speed: jfloat) -> jlong {
    nori_core::door::door_or(((target.to_bits() as i64) << 32) | (-1i32 as u32 as i64), || {
        let (b, wait) = nori_look::motion::seek_step(bar, target, dt_s, width_px, speed);
        ((b.to_bits() as i64) << 32) | (wait as u32 as i64)
    })
}

// ---- `nori_look::motion::SeekPace`, one per seek bar ----

/// What a seek bar shows, left in SeekPace.kt's view after every change: the bar (0..1), the current
/// times' opacity (0..1), the times (`at_s << 32 | left_s`) and those fading out (-1: none).
#[repr(C)]
struct PaceShown {
    bar: f32,
    fade: f32,
    times: i64,
    from: i64,
}

/// A seek pace and the view it shows into.
struct Pace {
    pace: SeekPace,
    view: jlong,
}

impl Pace {
    fn show(&self) {
        let p = &self.pace;
        let shown = PaceShown { bar: p.bar(), fade: p.fade(), times: pack_times(p.times()), from: p.fading().map_or(-1, |(t, _)| pack_times(t)) };
        // SAFETY: `view` is SeekPace.kt's buffer, kept with the pace and written only here, on its thread.
        unsafe { crate::view::put(self.view, shown) }
    }
}

fn pace<'a>(h: jlong) -> Option<&'a mut Pace> {
    // SAFETY: 0 or a live `seek_pace_new` handle, used only from the main thread (SeekPace.kt).
    (h != 0).then(|| unsafe { &mut *(h as *mut Pace) })
}

fn pack_times((at, left): (i64, i64)) -> jlong {
    (at << 32) | (left & 0xFFFF_FFFF)
}

/// A pace showing into `view` (a `NativeView` address of 24 bytes) on a screen of `density`; `reduced` for
/// reduced motion.
extern "system" fn seek_pace_new(view: jlong, reduced: jboolean, density: jfloat) -> jlong {
    nori_core::door::door_or(0, || {
        let p = Pace { pace: SeekPace::new(nori_look::motion::step_px(reduced != 0, density)), view };
        p.show();
        Box::into_raw(Box::new(p)) as jlong
    })
}

extern "system" fn seek_pace_free(h: jlong) {
    nori_core::door::door(|| {
        if h != 0 {
            // SAFETY: made by `seek_pace_new`, freed once (Kotlin zeroes its handle).
            drop(unsafe { Box::from_raw(h as *mut Pace) });
        }
    })
}

extern "system" fn seek_pace_sync(h: jlong, position_ms: jlong, duration_ms: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = pace(h) {
            p.pace.sync(position_ms, duration_ms);
            p.show();
        }
    })
}

extern "system" fn seek_pace_hold(h: jlong, bar: jfloat, position_ms: jlong, duration_ms: jlong) {
    nori_core::door::door(|| {
        if let Some(p) = pace(h) {
            p.pace.hold(bar, position_ms, duration_ms);
            p.show();
        }
    })
}

extern "system" fn seek_pace_step(h: jlong, position_ms: jlong, duration_ms: jlong, dt_s: jfloat, width_px: jfloat, rate: jfloat) -> jint {
    nori_core::door::door_or(-1, || {
        pace(h).map_or(-1, |p| {
            let wait = p.pace.step(position_ms, duration_ms, dt_s, width_px, rate);
            p.show();
            wait
        })
    })
}

// ---- lyrics ----

fn clock<'a>(h: jlong) -> Option<&'a LyricClock> {
    // SAFETY: 0 or a live handle from `lyrics_clock`.
    unsafe { nori_core::look::clock(h) }
}

/// `nori_look::lyrics::line_strength`.
extern "system" fn lyrics_strength(synced: jboolean, line: jint, active: jint) -> jfloat {
    nori_core::door::door_or(1.0, || {
        nori_look::lyrics::line_strength(synced != 0, line, active)
    })
}

/// `nori_look::lyrics::matching_line`; both lyrics as their line start times.
extern "system" fn lyrics_matching_line(env: JNIEnv, _: JClass, old: JLongArray, at: jint, next: JLongArray, timed: jboolean) -> jint {
    nori_core::door::door_or(0, || {
        let read = |a: &JLongArray| -> Vec<i64> {
            let n = env.get_array_length(a).unwrap_or(0).max(0) as usize;
            let mut v = vec![0i64; n];
            if env.get_long_array_region(a, 0, &mut v).is_err() {
                v.clear();
            }
            v
        };
        nori_look::lyrics::matching_line(&read(&old), at, &read(&next), timed != 0)
    })
}

extern "system" fn lyrics_destroy(h: jlong) {
    nori_core::door::door(|| {
        // SAFETY: `h` came from `lyrics_clock`; Kotlin destroys it once.
        unsafe { nori_core::look::free_clock(h) }
    })
}

/// Whether the lyrics have word timing.
extern "system" fn lyrics_sweeps(h: jlong) -> jboolean {
    nori_core::door::door_or(0, || {
        clock(h).is_some_and(|c| c.timing().sweeps()) as jboolean
    })
}

/// The moment on screen, how far the lit line's backing vocals are sung there, and the lines sung beside it
/// (`LyricClock::held`) with how far each and its backing vocals are, left in LyricsClock.kt's view by [`lyrics_at`].
#[repr(C)]
struct LyricsShown {
    ms: i64,
    backing_sung: f32,
    held: u32,
    fills: [[f32; 2]; nori_look::lyrics::MOST_HELD],
}

const _: () = assert!(size_of::<LyricsShown>() == 80);

/// `LyricClock::advance`, packed by `Step::pack`; 0 for a null handle. Leaves [`LyricsShown`] in `view` (a
/// `NativeView` address of 80 bytes).
extern "system" fn lyrics_at(h: jlong, position_ms: jlong, sweep: jboolean, lively: jboolean, force: jboolean, view: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        clock(h).map_or(0, |c| {
            let step = c.advance(position_ms, sweep != 0, lively != 0, force != 0).pack();
            let (held, lit) = (c.held(), c.shown().active);
            let mut fills = [[0.0; 2]; nori_look::lyrics::MOST_HELD];
            for (k, fill) in fills.iter_mut().enumerate().filter(|(k, _)| held >> k & 1 == 1) {
                let (sung, backing) = c.sung_of((lit - 1) as usize - k);
                *fill = [sung, backing];
            }
            // SAFETY: `view` is LyricsClock.kt's buffer, kept with the clock and written only here, on its thread.
            unsafe { crate::view::put(view, LyricsShown { ms: c.shown_ms(), backing_sung: c.backing_sung(), held, fills }) };
            step
        })
    })
}

/// The displayed time, for Kotlin's word animations.
extern "system" fn lyrics_shown_ms(h: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        clock(h).map_or(0, |c| c.shown_ms())
    })
}

/// The displayed frame, packed by `Frame::pack`.
extern "system" fn lyrics_shown(h: jlong) -> jlong {
    nori_core::door::door_or(0, || {
        clock(h).map_or(0, |c| c.shown().pack())
    })
}

/// A tap on `line`: shows it; returns the position to seek to, -1 for none.
extern "system" fn lyrics_tap(h: jlong, line: jint) -> jlong {
    nori_core::door::door_or(-1, || {
        clock(h).map_or(-1, |c| c.tap(line.max(0) as usize))
    })
}

/// `LyricClock::land`: replacement lyrics start on `line`.
extern "system" fn lyrics_land(h: jlong, line: jint) {
    nori_core::door::door(|| {
        if let (Some(c), Ok(line)) = (clock(h), usize::try_from(line)) {
            c.land(line);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packed answers as Kotlin unpacks them (CoverLook.kt): halves of a long, an enum's ordinal.
    #[test]
    fn doors_pack_as_kotlin_reads() {
        let halves = |v: jlong| (v >> 32, v & 0xFFFF_FFFF);
        assert_eq!(halves(seek_times(0, 0.0, -1, 61_500, 180_000)), (61, 118), "at the position");
        assert_eq!(halves(seek_times(0, 0.0, 30_000, 61_500, 180_000)), (30, 150), "at the held place");
        assert_eq!(halves(seek_times(1, 0.5, 30_000, 61_500, 180_000)), (90, 90), "at the drag");
        assert_eq!(halves(pack_times((5, 7))), (5, 7));
        let e = eink_seek(135_000, 240_000);
        assert_eq!((e >> 56, (e >> 48) & 0xFF, (e >> 32) & 0xFFFF, e & 0xFFFF_FFFF), (8, 4, 2, 15_100));

        let step = |bar, target, speed| {
            let packed = seek_step(bar, target, 0.016, 400.0, speed);
            (f32::from_bits((packed >> 32) as u32), packed as i32)
        };
        let (bar, wait) = step(0.2, 0.8, 1.0);
        assert!((bar - 0.264_798_16).abs() < 1e-6, "one frame toward the target: {bar}");
        assert_eq!(wait, 0, "another frame while moving");
        assert_eq!(step(0.5, 0.5, 0.01), (0.5, 250), "four pixels per second");
        assert_eq!(step(0.25, 0.25, 0.0), (0.25, -1), "the signed wait must not change the bar");

        use nori_core::stage::TransportGlyph::{Pause, Play, Spinner};
        let entries = [Play, Pause, Spinner];
        for (playing, buffering, waited, glyph) in [(0, 0, 0, Play), (1, 0, 0, Pause), (0, 1, 0, Pause), (1, 1, 0, Pause), (1, 1, 1, Spinner), (0, 1, 1, Spinner)] {
            assert_eq!(entries[transport_glyph(playing, buffering, waited) as usize], glyph, "{playing} {buffering} {waited}");
        }
    }

    #[test]
    fn premultiplied_matches_set_pixels() {
        let mut px = [0u8; 4];
        premultiplied(0xFF123456, &mut px);
        assert_eq!(px, [0x12, 0x34, 0x56, 0xFF]);
        premultiplied(0x80FFFFFF, &mut px);
        assert_eq!(px, [0x80, 0x80, 0x80, 0x80]);
    }
}
