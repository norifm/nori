//! The playing device's own equalizer in the terminal's Equalizer view: a few lines under the title (where
//! the EQ runs, how the save went, what the device holds) and one key, U, for a picker of what can be done
//! now. A save is confirmed first, as the terminal confirms anything (Enter saves, Esc doesn't). Every
//! decision is the core's (`nori_core::onboard_eq::controller`).
use crate::app::{Overlay, Sel, Target};
use crate::i18n_gen::tr;
use nori_core::onboard_eq::controller::{OnboardRead, OnboardSave, OnboardView};
use nori_core::onboard_eq::fit::{EqLimit, OnboardFit};
use nori_core::onboard_eq::{onboard_eq_status, EqPlace, OnboardStatus};
use nori_core::settings::StoredPrefs;

/// What the terminal asks of the session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OnboardCmd {
    /// The Equalizer opened, Retry, or Load from the device: read it again.
    Read,
    Allow,
    Choose(EqPlace),
    Fit,
    /// Confirmed in the sheet.
    Save,
}

pub fn run(s: &nori_host::session::Handle, cmd: OnboardCmd) {
    let Some(eq) = s.onboard() else { return };
    match cmd {
        OnboardCmd::Read => eq.refresh(),
        OnboardCmd::Allow => eq.allow(),
        OnboardCmd::Choose(place) => eq.choose(place),
        OnboardCmd::Fit => s.onboard_preview(),
        OnboardCmd::Save => eq.save(),
    }
}

/// "0.7", "3.01": a value as the device holds it, without float noise.
pub(crate) fn number(v: f32) -> String {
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

fn preview(view: &OnboardView) -> Option<&OnboardFit> {
    match &view.save {
        OnboardSave::Preview { fit } if view.on_device => Some(fit),
        _ => None,
    }
}

/// `view` with its device's name, when there is something to show.
fn shown(view: Option<&OnboardView>) -> Option<(&OnboardView, &str)> {
    let view = view.filter(|v| v.read != OnboardRead::Hidden)?;
    Some((view, view.name.as_deref()?))
}

/// The lines under the title, most important first; empty when there is nothing to show. The caller
/// draws as many as fit. `prefs` decide the "you hear both" warning.
pub fn lines(view: Option<&OnboardView>, prefs: &StoredPrefs) -> Vec<String> {
    let Some((view, name)) = shown(view) else { return Vec::new() };
    let mut out = Vec::new();
    let key = tr("U: more");
    if view.choice {
        let place = if view.on_device { named(tr("On %1$s"), name) } else { tr("In nori").into() };
        out.push(format!("{place} · {key}"));
    }
    match &view.read {
        OnboardRead::Hidden => {}
        OnboardRead::Reading => out.push(named(tr("Reading EQ from %1$s…"), name)),
        OnboardRead::Permission => out.push(format!("{} · {key}", tr("Allow USB access"))),
        OnboardRead::Failed => out.push(format!("{} · {key}", named(tr("Could not read the EQ on %1$s."), name))),
        OnboardRead::Ready { curve, slot, active, writable, .. } => {
            if !view.on_device && onboard_eq_status(*active, prefs.eq_enabled, false, prefs.sound_bypass) == OnboardStatus::Both {
                out.push(named(tr("%1$s is also applying its own EQ, so you hear both."), name));
            }
            if let Some(fit) = preview(view) {
                out.push(tr("Not saved yet · RMS error %1$.2f dB").replace("%1$.2f", &format!("{:.2}", fit.rms_db)));
            }
            if view.on_device && !writable {
                out.push(named(tr("nori’s EQ is off for this output. %1$s is read-only."), name));
            }
            let held = preview(view).map_or(curve, |fit| &fit.curve);
            let mut said: Vec<String> = slot.iter().map(|s| named(tr("Active slot %1$s"), s)).collect();
            said.push(named(tr("Pre-amp %1$s"), &format!("{} dB", number(held.preamp_db))));
            said.extend(held.bands.iter().map(|b| format!("{} {} Hz {}{} dB Q {}", crate::text::band_kind(b.kind), b.freq.round() as i64, if b.gain_db > 0. { "+" } else { "" }, number(b.gain_db), number(b.q))));
            out.push(said.join(" · "));
        }
    }
    // After the first line, whatever the read came to: a failed save is never hidden.
    let save = saved(name, view);
    if !save.is_empty() {
        out.insert(usize::from(view.choice), save);
    }
    out
}

/// The picker of what can be done now (U); None when no device has an equalizer of its own.
pub fn menu(view: Option<&OnboardView>) -> Option<Overlay> {
    let (view, name) = shown(view)?;
    let mut options: Vec<(String, String)> = Vec::new();
    if view.choice {
        options.push((tr("In nori").into(), "nori".into()));
        options.push((named(tr("On %1$s"), name), "device".into()));
    }
    let writable = matches!(view.read, OnboardRead::Ready { writable: true, .. });
    if view.on_device && writable && !matches!(view.save, OnboardSave::Saving | OnboardSave::Restarting) {
        if preview(view).is_some() {
            options.push((named(tr("Save to %1$s"), name), "save".into()));
            options.push((named(tr("Load from %1$s"), name), "read".into()));
        } else {
            options.push((named(tr("Fit nori’s curve to %1$s"), name), "fit".into()));
        }
    }
    match view.read {
        OnboardRead::Failed => options.push((tr("Retry").into(), "read".into())),
        OnboardRead::Permission => options.push((tr("Allow USB access").into(), "allow".into())),
        _ => {}
    }
    (!options.is_empty()).then(|| Overlay::Picker { title: name.to_string(), options, sel: Sel::default(), target: Target::OnboardEq })
}

/// A line of the picker chosen: the command to send, or the confirmation a save asks first.
pub fn picked(value: &str, view: Option<&OnboardView>) -> (Option<crate::app::Cmd>, Option<Overlay>) {
    use crate::app::Cmd;
    let cmd = |c| (Some(Cmd::OnboardEq(c)), None);
    match value {
        "nori" => cmd(OnboardCmd::Choose(EqPlace::Nori)),
        "device" => cmd(OnboardCmd::Choose(EqPlace::Device)),
        "fit" => cmd(OnboardCmd::Fit),
        "read" => cmd(OnboardCmd::Read),
        "allow" => cmd(OnboardCmd::Allow),
        "save" => {
            let Some((view, name)) = shown(view) else { return (None, None) };
            let OnboardRead::Ready { slot, .. } = &view.read else { return (None, None) };
            let ask = Overlay::Confirm { other: None, title: named(tr("Save to %1$s"), name), lines: vec![replace(name, slot.as_deref())], yes: tr("Save").into(), cmd: Box::new(Cmd::OnboardEq(OnboardCmd::Save)), link: None, scroll: 0 };
            (None, Some(ask))
        }
        _ => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::onboard_eq::OnboardCurve;

    #[test]
    fn the_picker_offers_what_the_core_allows_and_a_save_asks_first() {
        let curve = OnboardCurve { bands: vec![], preamp_db: -5. };
        let view = |writable, save, on_device| OnboardView {
            output: "USB: Test DAC".into(),
            name: Some("Test DAC".into()),
            read: OnboardRead::Ready { curve: curve.clone(), slot: Some("Bank 1".into()), active: true, can_copy: false, writable },
            choice: true,
            on_device,
            choice_failed: false,
            save,
        };
        let values = |v: &OnboardView| match menu(Some(v)) {
            Some(Overlay::Picker { options, .. }) => options.into_iter().map(|(_, v)| v).collect(),
            _ => Vec::new(),
        };
        let previewing = view(true, OnboardSave::Preview { fit: OnboardFit { curve: curve.clone(), rms_db: 0.27 } }, true);
        assert_eq!(values(&view(true, OnboardSave::Idle, false)), ["nori", "device"]);
        assert_eq!(values(&view(true, OnboardSave::Idle, true)), ["nori", "device", "fit"]);
        assert_eq!(values(&view(false, OnboardSave::Idle, true)), ["nori", "device"]);
        assert_eq!(values(&previewing), ["nori", "device", "save", "read"]);
        assert!(lines(Some(&previewing), &StoredPrefs::default()).iter().any(|l| l.contains("0.27")));
        let (cmd, confirm) = picked("save", Some(&previewing));
        assert!(cmd.is_none());
        assert!(matches!(confirm, Some(Overlay::Confirm { cmd, lines, .. }) if *cmd == crate::app::Cmd::OnboardEq(OnboardCmd::Save) && lines[0].starts_with("Replace Bank 1 on Test DAC?")));
        assert!(menu(None).is_none() && lines(Some(&OnboardView::hidden()), &StoredPrefs::default()).is_empty());
        assert_eq!((number(-0.0), number(0.700_035_75), number(3.01)), ("0".into(), "0.7".into(), "3.01".into()));
        assert_eq!(limit("Test DAC", EqLimit::GainDb { min: -12., max: 12. }), "Can’t fit: Test DAC plays band gains from -12 to 12 dB.");
    }
}
