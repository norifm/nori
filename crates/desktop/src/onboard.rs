//! The playing device's own equalizer on the Equalizer page (`OnboardPlate` in desktop-ui/ui/app.slint): the
//! session's view in words, and the listener's clicks back to it. Every decision is the core's
//! (`nori_core::onboard_eq::controller`).
use crate::i18n_gen::tr;
use crate::{AppWindow, OnboardBand, OnboardEq};
use nori_core::onboard_eq::controller::{OnboardRead, OnboardSave, OnboardView};
use nori_core::onboard_eq::fit::EqLimit;
use nori_core::onboard_eq::{onboard_eq_status, EqPlace, OnboardCurve, OnboardStatus};
use nori_core::settings::StoredPrefs;
use nori_host::session::Handle;
use slint::{ComponentHandle, ModelRc, VecModel};

/// What the page asks of the session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnboardAct {
    /// Retry or Load from the device, or, while the system waits for the listener, Allow.
    Read,
    Choose(EqPlace),
    Fit,
    /// Confirmed on the page.
    Save,
}

pub fn act(s: &Handle, act: OnboardAct) {
    let Some(eq) = s.onboard() else { return };
    match act {
        OnboardAct::Read if eq.view().read == OnboardRead::Permission => eq.allow(),
        OnboardAct::Read => eq.refresh(),
        OnboardAct::Choose(place) => eq.choose(place),
        OnboardAct::Fit => s.onboard_preview(),
        OnboardAct::Save => eq.save(),
    }
}

/// Hands the page's clicks to `run`.
pub fn wire(ui: &AppWindow, run: impl Fn(OnboardAct) + Clone + 'static) {
    let g = ui.global::<OnboardEq>();
    let on = |act: OnboardAct| {
        let run = run.clone();
        move || run(act)
    };
    g.on_offered(on(OnboardAct::Read));
    g.on_load(on(OnboardAct::Read));
    g.on_fit(on(OnboardAct::Fit));
    g.on_save(on(OnboardAct::Save));
    g.on_choose(move |device| run(OnboardAct::Choose(if device { EqPlace::Device } else { EqPlace::Nori })));
}

/// "0.7", "3.01": a value as the device holds it, without float noise.
fn number(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn named(template: &str, name: &str) -> String {
    template.replace("%1$s", name)
}

/// Why nori's curve doesn't fit device `name`.
fn limit(name: &str, l: EqLimit) -> String {
    let pair = |t: &str, min: f32, max: f32| named(t, name).replace("%2$s", &number(min)).replace("%3$s", &number(max));
    match l {
        EqLimit::Channels => named(tr("Can’t fit: %1$s plays one curve on both channels. Set every band to both channels."), name),
        EqLimit::Shape => named(tr("Can’t fit: %1$s doesn’t have the bands for this curve."), name),
        EqLimit::PreampDb { min, max } => pair(tr("Can’t fit: %1$s takes a pre-amp from %2$s to %3$s dB."), min, max),
        EqLimit::GainDb { min, max } => pair(tr("Can’t fit: %1$s plays band gains from %2$s to %3$s dB."), min, max),
        EqLimit::Q { min, max } => pair(tr("Can’t fit: %1$s plays Q from %2$s to %3$s."), min, max),
        EqLimit::FreqHz { min, max } => pair(tr("Can’t fit: %1$s plays %2$s to %3$s Hz."), min, max),
    }
}

/// Where a save stands; empty when there is nothing to say.
fn saved(name: &str, view: &OnboardView) -> String {
    match &view.save {
        OnboardSave::Saving => named(tr("Saving to %1$s…"), name),
        OnboardSave::Restarting => named(tr("%1$s is restarting to save. Leave it connected."), name),
        OnboardSave::Confirmed => named(tr("Saved on %1$s"), name),
        OnboardSave::Changed => named(tr("The EQ changed on %1$s. Showing its latest settings."), name),
        OnboardSave::NotSaved => named(tr("Could not reach %1$s. Nothing was saved."), name),
        OnboardSave::Unconfirmed => named(tr("Could not confirm the save. Read the EQ on %1$s again."), name),
        OnboardSave::Refused { limit: l } => limit(name, *l),
        OnboardSave::Idle | OnboardSave::Preview { .. } if view.choice_failed => tr("Could not remember where to run the EQ.").into(),
        OnboardSave::Idle | OnboardSave::Preview { .. } => String::new(),
    }
}

/// What a save asks first.
fn replace(name: &str, slot: Option<&str>) -> String {
    match slot {
        Some(slot) => named(tr("Replace %2$s on %1$s? This changes the sound in every app. Leave it connected and do not switch presets while saving."), name).replace("%2$s", slot),
        None => named(tr("Replace the EQ on %1$s? This changes the sound in every app. Leave it connected while saving."), name),
    }
}

fn bands(curve: &OnboardCurve) -> ModelRc<OnboardBand> {
    let line = |b: &nori_core::settings::SoundBand| OnboardBand {
        kind: crate::eq::kind_name(b.kind).into(),
        detail: format!("{} Hz · Q {}", b.freq.round() as i64, number(b.q)).into(),
        gain: format!("{} dB", crate::eq::signed(b.gain_db + 0.)).into(),
    };
    ModelRc::new(VecModel::from(curve.bands.iter().map(line).collect::<Vec<_>>()))
}

/// Draws `view`. `prefs` decide the "you hear both" warning.
pub fn shown(ui: &AppWindow, view: &OnboardView, prefs: Option<&StoredPrefs>) {
    let g = ui.global::<OnboardEq>();
    let name = view.name.as_deref().unwrap_or_default();
    let preview = match &view.save {
        OnboardSave::Preview { fit } => Some(fit),
        _ => None,
    };
    g.set_shown(view.read != OnboardRead::Hidden);
    g.set_choice(view.choice);
    g.set_on_device(view.on_device);
    g.set_on_device_label(named(tr("On %1$s"), name).into());
    g.set_fit_label(named(tr("Fit nori’s curve to %1$s"), name).into());
    g.set_save_label(named(tr("Save to %1$s"), name).into());
    g.set_load_label(named(tr("Load from %1$s"), name).into());
    let (state, offer) = match &view.read {
        OnboardRead::Reading => (named(tr("Reading EQ from %1$s…"), name), ""),
        OnboardRead::Failed => (named(tr("Could not read the EQ on %1$s."), name), tr("Retry")),
        OnboardRead::Permission => (name.to_string(), tr("Allow USB access")),
        OnboardRead::Hidden | OnboardRead::Ready { .. } => (String::new(), ""),
    };
    g.set_state(state.into());
    g.set_offer(offer.into());
    let mut status = saved(name, view);
    let ready = match &view.read {
        OnboardRead::Ready { curve, slot, active, writable, .. } => Some((curve, slot.as_deref(), *active, *writable)),
        _ => None,
    };
    let Some((curve, slot, active, writable)) = ready else {
        g.set_status(status.into());
        g.set_preamp(Default::default());
        g.set_bands(Default::default());
        g.set_can_fit(false);
        g.set_previewing(false);
        return;
    };
    let both = !view.on_device && prefs.is_some_and(|p| onboard_eq_status(active, p.eq_enabled, false, p.sound_bypass) == OnboardStatus::Both);
    if status.is_empty() && both {
        status = named(tr("%1$s is also applying its own EQ, so you hear both."), name);
    } else if status.is_empty() && view.on_device && !writable {
        status = named(tr("nori’s EQ is off for this output. %1$s is read-only."), name);
    }
    g.set_status(status.into());
    let held = preview.map_or(curve, |fit| &fit.curve);
    g.set_summary(if active { named(tr("%1$s is applying its own EQ."), name) } else { named(tr("%1$s has a flat EQ."), name) }.into());
    g.set_preamp(named(tr("Pre-amp %1$s"), &format!("{} dB", crate::eq::signed(held.preamp_db + 0.))).into());
    g.set_slot(slot.map(|s| named(tr("Active slot %1$s"), s)).unwrap_or_default().into());
    g.set_bands(bands(held));
    g.set_can_fit(view.on_device && writable && !matches!(view.save, OnboardSave::Saving | OnboardSave::Restarting));
    g.set_previewing(preview.is_some());
    g.set_preview_line(preview.map(|fit| tr("Not saved yet · RMS error %1$.2f dB").replace("%1$.2f", &format!("{:.2}", fit.rms_db))).unwrap_or_default().into());
    g.set_confirm_text(replace(name, slot).into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_read_with_the_devices_name_and_numbers() {
        assert_eq!((number(-0.0), number(0.700_035_75), number(3.01)), ("0".into(), "0.7".into(), "3.01".into()));
        assert_eq!(limit("Test DAC", EqLimit::PreampDb { min: -24., max: 0. }), "Can’t fit: Test DAC takes a pre-amp from -24 to 0 dB.");
        assert!(replace("Test DAC", Some("Bank 1")).starts_with("Replace Bank 1 on Test DAC?"));
    }
}
