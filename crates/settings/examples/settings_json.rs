//! Prints every offered setting as JSON (name, kind, options, range, default), for the website's
//! settings reference: `cargo run -q -p nori-settings --example settings_json`.

use nori_settings::settings::StoredPrefs;
use nori_settings::settings_model::{controls, value_of, SettingControl};
use serde_json::json;

fn main() {
    let prefs = StoredPrefs::default();
    let specs: Vec<_> = controls(&prefs).map(|(name, control)| {
        let (kind, options, min, max, default) = match control {
            SettingControl::Switch { value } => ("switch", vec!["false".into(), "true".into()], 0.0, 0.0, value.to_string()),
            SettingControl::Choice { options, value, .. } => ("choice", options, 0.0, 0.0, value),
            SettingControl::Flags { options, value } => ("flags", options, 0.0, 0.0, value),
            SettingControl::Level { min, max, .. } => ("level", Vec::new(), min, max, value_of(&prefs, name).unwrap()),
        };
        json!({ "name": name, "kind": kind, "options": options, "min": min, "max": max, "default": default })
    }).collect();
    println!("{}", serde_json::to_string_pretty(&specs).expect("plain values serialize"));
}
