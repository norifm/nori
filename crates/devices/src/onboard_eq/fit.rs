//! nori's curve as a device can hold it. Only the fit the listener previews rounds anything, and nothing is
//! ever held to a limit in silence: a curve out of reach is refused, with the limit it breaks.

use super::{EqLimits, OnboardCurve};
use nori_model::EqKind;
use nori_player::{dsp::Band, eqfit, graphic};
use nori_settings::settings::{mode_preamp_db, BandChannel, EqMode, SoundBand, SoundSettings};

/// A curve to preview.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct OnboardFit {
    /// What the device would hold.
    pub curve: OnboardCurve,
    /// How far that is from nori's, over the audible range.
    pub rms_db: f32,
}

/// The first of a device's limits a curve breaks. Clients put it in words.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum EqLimit {
    /// The device plays one curve on both channels.
    Channels,
    PreampDb { min: f32, max: f32 },
    GainDb { min: f32, max: f32 },
    Q { min: f32, max: f32 },
    FreqHz { min: f32, max: f32 },
    /// It takes more bands, or other kinds of them, than the device has.
    Shape,
}

fn shelf(kind: EqKind) -> bool {
    matches!(kind, EqKind::LowShelf | EqKind::HighShelf | EqKind::LowShelfSlope | EqKind::HighShelfSlope)
}

/// The limit `b` breaks.
fn broken(l: &EqLimits, b: &SoundBand) -> Option<EqLimit> {
    let q = if shelf(b.kind) { l.shelf_q } else { l.q };
    if b.channel != BandChannel::Both {
        Some(EqLimit::Channels)
    } else if !l.kinds.contains(&b.kind) {
        Some(EqLimit::Shape)
    } else if !l.freq_hz.holds(b.freq) {
        Some(EqLimit::FreqHz { min: l.freq_hz.min, max: l.freq_hz.max })
    } else if !l.gain_db.holds(b.gain_db) {
        Some(EqLimit::GainDb { min: l.gain_db.min, max: l.gain_db.max })
    } else if !q.holds(b.q) {
        Some(EqLimit::Q { min: q.min, max: q.max })
    } else {
        None
    }
}

/// The limit `curve` breaks.
pub(super) fn outside(l: &EqLimits, curve: &OnboardCurve) -> Option<EqLimit> {
    if !l.preamp_db.holds(curve.preamp_db) {
        return Some(EqLimit::PreampDb { min: l.preamp_db.min, max: l.preamp_db.max });
    }
    curve.bands.iter().find_map(|b| broken(l, b)).or((curve.bands.len() > l.bands).then_some(EqLimit::Shape))
}

/// `sound`'s equalizer fitted to a device of limits `l`, which holds a curve as `rounded` answers. Off the
/// UI thread: a graphic curve takes many steps.
pub fn fit(l: &EqLimits, sound: &SoundSettings, mut rounded: impl FnMut(&OnboardCurve) -> Option<OnboardCurve>) -> Result<OnboardFit, EqLimit> {
    let parametric = sound.eq_mode == EqMode::Parametric;
    if parametric && sound.eq_bands.iter().any(|b| b.channel != BandChannel::Both) {
        return Err(EqLimit::Channels);
    }
    let source: Vec<Band> = match sound.eq_mode {
        EqMode::Graphic => graphic::design(48000., &sound.eq_graphic.iter().map(|&g| g as f64).collect::<Vec<_>>()),
        EqMode::Parametric => sound.eq_bands.iter().map(Band::from).collect(),
    };
    let preamp_db = mode_preamp_db(true, sound.eq_preamp_db, sound.eq_mode, &sound.eq_graphic, &sound.eq_bands);
    let fixed = l.preamp_db.min == 0. && l.preamp_db.max == 0.;
    let fold_preamp = fixed && sound.eq_preamp_db.is_none() && preamp_db < 0.;
    if !fold_preamp && !l.preamp_db.holds(preamp_db) {
        return Err(EqLimit::PreampDb { min: l.preamp_db.min, max: l.preamp_db.max });
    }
    let target = graphic::target_from_bands(&source);
    if target.iter().any(|v| !v.is_finite()) {
        return Err(EqLimit::GainDb { min: l.gain_db.min, max: l.gain_db.max });
    }
    let mut preview = |wanted: OnboardCurve| {
        if let Some(limit) = outside(l, &wanted) {
            return Err(limit);
        }
        rounded(&wanted).ok_or(EqLimit::Shape)
    };
    // Bands the device can play are kept one for one, including manual preamp choices.
    let curve = if !fold_preamp && parametric && sound.eq_bands.len() <= l.bands && sound.eq_bands.iter().all(|b| l.kinds.contains(&b.kind)) {
        preview(OnboardCurve { bands: sound.eq_bands.clone(), preamp_db })?
    } else {
        if !l.kinds.contains(&EqKind::Peaking) {
            return Err(EqLimit::Shape);
        }
        // Without a preamp, fit the attenuated response as cuts. Dropping the
        // automatic preamp and keeping the boosts would risk clipping.
        let offset = if fold_preamp { preamp_db as f64 } else { 0. };
        let points: Vec<_> = graphic::target_grid().into_iter().zip(target.iter().map(|v| v + offset)).collect();
        let mut candidate = |shelves| {
            let bank =
                eqfit::DeviceBank { bands: l.bands, shelves, freq_hz: (l.freq_hz.min as f64, l.freq_hz.max as f64), gain_db: (l.gain_db.min as f64, if fixed { 0. } else { l.gain_db.max as f64 }), q: (l.q.min as f64, l.q.max as f64) };
            let made = eqfit::fit_device(&points, bank).ok_or(EqLimit::Shape)?;
            let bands = made.bands.into_iter().map(|b| SoundBand { kind: b.kind, freq: b.freq, gain_db: b.gain_db, q: b.q, channel: BandChannel::Both }).collect();
            let preamp_db = if fixed {
                0.
            } else if sound.eq_preamp_db.is_none() {
                preamp_db.min(made.preamp_db)
            } else {
                preamp_db
            };
            preview(OnboardCurve { bands, preamp_db })
        };
        // A shelf can have a narrower gain range than the shared limits describe.
        let shelves = l.bands > 2 && l.kinds.contains(&EqKind::LowShelf) && l.kinds.contains(&EqKind::HighShelf) && l.shelf_q.holds(0.7);
        match candidate(shelves) {
            Err(EqLimit::Shape) if shelves => candidate(false)?,
            result => result?,
        }
    };
    if let Some(limit) = outside(l, &curve) {
        return Err(limit);
    }
    let fitted = graphic::target_from_bands(&curve.bands.iter().map(Band::from).collect::<Vec<_>>());
    let off = (curve.preamp_db - preamp_db) as f64;
    let squared: f64 = fitted.iter().zip(&target).map(|(f, t)| (f - t + off).powi(2)).sum();
    let rms_db = (squared / target.len() as f64).sqrt() as f32;
    // A device's answer that is no number would read as a perfect fit nowhere: it is refused.
    if rms_db.is_finite() { Ok(OnboardFit { curve, rms_db }) } else { Err(EqLimit::Shape) }
}
