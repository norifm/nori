//! What the player's page is drawn with: the shared stage (timings, curves, gradient stops), a page's whole
//! table of colors, the records either side of the one playing, and the seek bar's pace.

use std::ffi::c_char;

use base64::Engine as _;
use nori_look::cover::{CoverColours, WASH_OUT};
use nori_look::dress::{self, Scheme};
use nori_look::motion::{step_px, SeekPace};
use nori_look::theme::{roles, Dye, Palette};
use serde_json::{json, Value};

use crate::session::{c_text, with_session};
use crate::theme::NoriPalette;

/// The shared stage (`nori_core::stage::stage`) as JSON to free. Read once.
#[no_mangle]
pub extern "C" fn nori_ios_stage() -> *mut c_char {
    nori_core::door::door(|| {
        let s = nori_core::stage::stage();
        let stops = |v: &[nori_look::sleeve::Stop]| v.iter().map(|s| [s.at, s.alpha]).collect::<Vec<_>>();
        // The sleeve's fade into its page as a gradient's stops: close enough together that no step shows.
        let keep: Vec<[f32; 2]> = (0..=24).map(|i| i as f32 / 24.0).map(|t| [t, nori_look::sleeve::sleeve_keep(t)]).collect();
        crate::pages::owned(&json!({
            "moveMs": s.move_ms, "moveEase": s.move_ease, "fadeMs": s.fade_ms, "fadeOutMs": s.fade_out_ms,
            "settle": s.settle_stiffness, "pageMs": s.page_ms, "pageEase": s.page_ease, "pageShift": s.page_shift,
            "zoom": { "stiffness": s.zoom.stiffness, "shrink": s.zoom.shrink, "under": s.zoom.under, "corner": s.zoom.corner, "meltFrom": s.zoom.melt_from, "meltTo": s.zoom.melt_to },
            "holdMs": s.sleeve_hold_ms, "colorWaitMs": s.colour_wait_ms, "colorFadeMs": s.colour_fade_ms, "sheenMs": s.sheen_ms,
            "fadeMelt": s.fade_melt, "keep": keep, "soft": stops(&s.soft), "softFrom": s.soft_from, "softTo": s.soft_to,
            "acrossMelt": s.across_melt, "acrossRubOut": stops(&s.across_rub_out), "acrossSoft": stops(&s.across_soft),
            "shade": s.status_shade, "shadeTo": s.status_shade_to, "floor": s.floor_stops, "lyricsMask": stops(&s.lyrics_mask),
            "readingMs": s.lyrics_reading_ms, "riseMinMs": s.lyrics_rise_min_ms, "settleMs": s.lyrics_settle_ms,
            "heldMs": s.lyrics_held_ms, "glowFadeMs": s.lyrics_glow_fade_ms, "unsung": s.lyrics_unsung, "spinnerMs": s.spinner_after_ms, "quickMs": s.quick_load_ms,
        }))
    })
}

/// How many colors a page's table has (`dress::LEN`).
#[no_mangle]
pub extern "C" fn nori_ios_dress_len() -> u32 {
    nori_core::door::door(|| dress::LEN as u32)
}

/// The table of a page without a cover: `palette` laid out as every client's (`dress::plain`).
///
/// # Safety
/// `palette` is readable and `out` has room for [`nori_ios_dress_len`] numbers.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_dress(palette: *const NoriPalette, out: *mut u32) {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        let table = dress::plain(&Scheme::from(roles(Palette::from(unsafe { &*palette }))));
        // SAFETY: the caller's.
        unsafe { std::ptr::copy_nonoverlapping(table.as_ptr(), out, table.len()) };
    })
}

/// The matrix that gives the sleeve's blurred foot the tint of a white, cream or black page
/// (`nori_look::sleeve::band_matrix`): 20 numbers, rows of a 4x5 color matrix. 0 when `table`'s page takes none.
///
/// # Safety
/// `table` has [`nori_ios_dress_len`] numbers and `out` room for 20.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_band_matrix(table: *const u32, out: *mut f32) -> i32 {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        let at = |i: usize| f32::from_bits(unsafe { *table.add(i) });
        let strength = at(dress::BAND_TINT);
        if strength <= 0.0 {
            return 0;
        }
        let m = nori_look::sleeve::band_matrix(strength, at(dress::BAND_KR), at(dress::BAND_KG), at(dress::BAND_KB));
        // SAFETY: the caller's.
        unsafe { std::ptr::copy_nonoverlapping(m.as_ptr(), out, m.len()) };
        1
    })
}

/// What a cover's page has besides its table: the wash, the cover blurred and dyed as the page is, a square of
/// `side` pixels as RGBA in base64. None on Midnight's black.
pub(crate) fn wash(c: CoverColours, light: Palette, dark: Palette, dark_theme: bool) -> Value {
    let Some(mut wash) = c.wash else { return Value::Null };
    Dye::new(c.edge, light, dark, dark_theme).dye_wash(&mut wash);
    let rgba: Vec<u8> = wash.iter().flat_map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8, 0xFF]).collect();
    json!({ "side": WASH_OUT, "rgba": base64::engine::general_purpose::STANDARD.encode(rgba) })
}

/// The songs a skip either way goes to, as JSON to free: `{before, after}`, each the song or null, and
/// `restarts`: whether Previous starts this song again instead.
#[no_mangle]
pub extern "C" fn nori_ios_beside() -> *mut c_char {
    nori_core::door::door(|| with_session(|s| crate::pages::owned(&beside(s))).unwrap_or(std::ptr::null_mut()))
}

/// The next songs to play, `n` at most: another device's queue goes on in its own order.
pub(super) fn up_next(s: &nori_host::session::Session, n: usize) -> Value {
    let q = s.queue_shown(None);
    let next: Vec<usize> = if q.mirrored || q.jam {
        let after = usize::try_from(q.rows.now).map_or(0, |at| at + 1);
        q.rows.order.iter().skip(after).take(n).map(|&i| i as usize).collect()
    } else {
        s.core.session.playlist(|p| p.upcoming().take(n).collect())
    };
    next.into_iter().filter_map(|i| q.songs.get(i).map(|s| crate::pages::song_json(s, i))).collect()
}

fn beside(s: &nori_host::session::Session) -> Value {
    let q = s.queue_shown(None);
    let (before, after) = if q.mirrored || q.jam {
        // Another device's queue: its rows either side of the song it plays.
        let at = usize::try_from(q.rows.now).ok();
        let row = |n: Option<usize>| n.and_then(|n| q.rows.order.get(n)).map(|&i| i as usize);
        (row(at.and_then(|n| n.checked_sub(1))), row(at.map(|n| n + 1)))
    } else {
        s.core.session.playlist(|p| (p.previous(), p.next()))
    };
    let song = |at: Option<usize>| at.and_then(|i| q.songs.get(i).map(|s| crate::pages::song_json(s, i)));
    json!({
        "before": song(before), "after": song(after),
        "restarts": s.core.session.queue_previous_restarts(s.now().position_now(), before.is_some()),
    })
}

/// A seek bar's pace (`nori_look::motion::SeekPace`) on a screen of `density` pixels to the point; free it
/// with [`nori_ios_pace_free`].
#[no_mangle]
pub extern "C" fn nori_ios_pace(reduced: i32, density: f32) -> *mut SeekPace {
    nori_core::door::door(|| Box::into_raw(Box::new(SeekPace::new(step_px(reduced != 0, density)))))
}

/// What a seek bar draws after a step.
#[repr(C)]
pub struct PaceStep {
    /// The played share, 0..1.
    bar: f32,
    /// How far the times shown have faded in over the ones before, 0..1.
    fade: f32,
    at_s: i64,
    left_s: i64,
    /// The times fading out; -1 while none do.
    was_at_s: i64,
    was_left_s: i64,
    /// Next step: 0 on the next frame, else in ms; -1 not until something changes.
    wait_ms: i32,
}

/// Steps `pace` by `dt_s` seconds with the song at `position_ms` of `duration_ms`, playing at `rate` (0:
/// paused), on a bar `width_px` wide. `how`: 0 a step, 1 straight there (the bar came into view), 2 held at
/// `bar` where a finger left it.
///
/// # Safety
/// `pace` is a live handle of [`nori_ios_pace`]; `out` is writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn nori_ios_pace_step(pace: *mut SeekPace, how: i32, position_ms: i64, duration_ms: i64, dt_s: f32, width_px: f32, rate: f32, bar: f32, out: *mut PaceStep) {
    nori_core::door::door(|| {
        // SAFETY: the caller's.
        let (Some(p), Some(out)) = (unsafe { pace.as_mut() }, unsafe { out.as_mut() }) else { return };
        match how {
            1 => p.sync(position_ms, duration_ms),
            2 => p.hold(bar, position_ms, duration_ms),
            _ => {}
        }
        let wait_ms = p.step(position_ms, duration_ms, dt_s, width_px, rate);
        let (at_s, left_s) = p.times();
        let ((was_at_s, was_left_s), fade) = p.fading().unwrap_or(((-1, -1), 1.0));
        *out = PaceStep { bar: p.bar(), fade, at_s, left_s, was_at_s, was_left_s, wait_ms };
    })
}

/// # Safety
/// `pace` is NULL or a live handle, not used again.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_pace_free(pace: *mut SeekPace) {
    nori_core::door::door(|| {
        if !pace.is_null() {
            // SAFETY: made by `Box::into_raw` in `nori_ios_pace`, freed once (the caller's promise).
            drop(unsafe { Box::from_raw(pace) });
        }
    })
}

/// A size as every client writes it, "489 KB", "9.2 MB", with `point` between its digits. To free.
///
/// # Safety
/// `point` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_size(bytes: i64, point: *const c_char) -> *mut c_char {
    nori_core::door::door(|| std::ffi::CString::new(nori_core::numbers::bytes(bytes, &c_text(point))).map_or(std::ptr::null_mut(), std::ffi::CString::into_raw))
}

/// What the limiter (0) or the compressor (1) takes off now, in dB, read while a page shows it.
#[no_mangle]
pub extern "C" fn nori_ios_meter(compressor: i32) -> f32 {
    nori_core::door::door(|| with_session(|s| s.engine.status_with(|e| if compressor != 0 { e.compression_db } else { e.gain_reduction_db })).unwrap_or(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(p: *mut SeekPace, how: i32, ms: i64, bar: f32) -> PaceStep {
        let mut out = PaceStep { bar: 0.0, fade: 0.0, at_s: 0, left_s: 0, was_at_s: 0, was_left_s: 0, wait_ms: 0 };
        unsafe { nori_ios_pace_step(p, how, ms, 100_000, 0.016, 300.0, 1.0, bar, &mut out) };
        out
    }

    #[test]
    fn a_jump_glides_and_a_held_bar_stays() {
        let p = nori_ios_pace(0, 3.0);
        let there = step(p, 1, 10_000, 0.0);
        assert_eq!((there.at_s, there.left_s, there.was_at_s), (10, 90, -1));
        assert!((there.bar - 0.1).abs() < 0.001 && there.wait_ms > 0, "waits while the song plays on");
        let jumped = step(p, 0, 60_000, 0.0);
        assert!(jumped.bar < 0.2 && jumped.wait_ms == 0, "on its way: {}", jumped.bar);
        assert_eq!((jumped.at_s, jumped.was_at_s), (60, 10), "the old times fade out");
        assert!((step(p, 2, 50_000, 0.5).bar - 0.5).abs() < 0.001);
        unsafe { nori_ios_pace_free(p) };
    }

    #[test]
    fn the_stage_says_how_the_sleeve_fades() {
        let raw = nori_ios_stage();
        let v: Value = serde_json::from_str(unsafe { std::ffi::CStr::from_ptr(raw) }.to_str().unwrap()).unwrap();
        unsafe { crate::nori_ios_free(raw) };
        let keep = v["keep"].as_array().unwrap();
        assert_eq!((keep[0][1].as_f64(), keep.last().unwrap()[1].as_f64()), (Some(1.0), Some(0.0)));
        assert!(v["moveMs"].as_i64().unwrap() > 0 && v["moveEase"].as_array().unwrap().len() == 4);
    }

    #[test]
    fn midnights_black_page_tints_the_sleeves_foot() {
        let palette = |page| Palette { page, surface: page, ink: 0xFF80_8080, accent: 0xFF80_8080, on: page };
        let mut table = vec![0u32; dress::LEN];
        let mut m = [0f32; 20];
        unsafe { nori_ios_dress(&palette(0xFF00_0000).into(), table.as_mut_ptr()) };
        assert_eq!((unsafe { nori_ios_band_matrix(table.as_ptr(), m.as_mut_ptr()) }, m[18]), (1, 1.0));
        unsafe { nori_ios_dress(&palette(0xFF60_3030).into(), table.as_mut_ptr()) };
        assert_eq!(unsafe { nori_ios_band_matrix(table.as_ptr(), m.as_mut_ptr()) }, 0, "a colored page keeps the band's own colors");
    }
}
