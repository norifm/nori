//! Android's device types and PCM encodings mapped onto `nori_player::outputs` and `nori_player::dac`,
//! and the calls Kotlin makes on device and format changes.

use nori_model::DacMode;
#[cfg(feature = "ffi")]
#[allow(unused_imports)]
use nori_model::DacBlock;
use nori_player::dac;
use crate::profiles::OutputPort;
use nori_player::outputs::{self, OutputKind};
use nori_settings::settings_store::Settings;
use std::collections::HashMap;
use std::sync::Arc;

// Public: the uniffi scaffolding in crates/android names them by path.
pub use nori_player::dac::DacDecision;
#[cfg(any(feature = "ffi", test))]
pub use nori_player::dac::DacStep;
pub use nori_player::outputs::Seen;

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct Seen {
    pub current: String,
    pub known: Option<Vec<String>>,
    pub usb: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum DacStep {
    Release,
    Keep,
    Prefer { index: u32 },
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct DacDecision {
    pub step: DacStep,
    pub device: Option<String>,
    pub supported: bool,
    pub modes: Vec<DacMode>,
    pub playing: Option<DacMode>,
    pub bits: u32,
    pub blocked_by: Option<DacBlock>,
}

/// `AudioDeviceInfo.TYPE_*`.
pub fn kind(t: i32) -> OutputKind {
    match t {
        11 | 22 => OutputKind::Usb,          // USB_DEVICE, USB_HEADSET
        12 => OutputKind::UsbAccessory,      // USB_ACCESSORY
        3 | 4 => OutputKind::Wired,          // WIRED_HEADSET, WIRED_HEADPHONES
        8 | 26 | 27 => OutputKind::Bluetooth, // BLUETOOTH_A2DP, BLE_HEADSET, BLE_SPEAKER
        13 | 9 | 19 => OutputKind::Line,     // DOCK, HDMI, AUX_LINE
        2 => OutputKind::Speaker,            // BUILTIN_SPEAKER
        _ => OutputKind::Other,
    }
}

/// The player's output button icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum OutputGlyph {
    /// The phone's own speaker.
    Phone,
    Headphones,
    Bluetooth,
    /// Anything else (HDMI, a dock, a cast target).
    Cast,
}

/// The output button's state.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct OutputLook {
    pub glyph: OutputGlyph,
    pub port: OutputPort,
    /// The device's own name, if it gave one.
    pub name: Option<String>,
}

/// The output button for an output key ("USB: …", "Bluetooth: …", "Wired headphones", the speaker, ...).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn output_look(output: String) -> OutputLook {
    let (port, name) = outputs::parts(&output);
    let glyph = match port {
        OutputPort::Usb | OutputPort::Wired => OutputGlyph::Headphones,
        OutputPort::Bluetooth => OutputGlyph::Bluetooth,
        OutputPort::Speaker => OutputGlyph::Phone,
        OutputPort::Other => OutputGlyph::Cast,
    };
    OutputLook { glyph, port, name: name.map(str::to_string) }
}

/// `AudioFormat.ENCODING_*` in bits per sample; float counts as 32.
fn bits(encoding: i32) -> u32 {
    match encoding {
        2 => 16,       // PCM_16BIT
        21 => 24,      // PCM_24BIT_PACKED
        22 | 4 => 32,  // PCM_32BIT, PCM_FLOAT
        _ => 0,
    }
}

const PCM_FLOAT: i32 = 4;

fn mode(rate: u32, encoding: i32) -> DacMode {
    DacMode { rate, bits: bits(encoding), float: encoding == PCM_FLOAT }
}

fn modes(rates: &[u32], encodings: &[i32]) -> Vec<DacMode> {
    rates.iter().zip(encodings).map(|(r, e)| mode(*r, *e)).collect()
}

/// `app_kv` key: every output seen, so unplugged devices can still get a sound.
const KNOWN: &str = "knownOutputs";

fn keep(settings: &Settings, known: &[String]) {
    settings.keep_app_record(KNOWN, known);
}

/// The attached devices (parallel `AudioDeviceInfo` types and product names) against the known list; a
/// changed list is stored in the app's `settings`. `routed_type` and `routed_name` are the device the open
/// track is routed to, when there is one.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_refresh(
    settings: Arc<Settings>, types: Vec<i32>, names: Vec<String>, routed_type: Option<i32>, routed_name: String, known: Vec<String>,
    fake_usb: Option<String>,
) -> Seen {
    let attached: Vec<(OutputKind, &str)> = types.iter().zip(&names).map(|(t, n)| (kind(*t), n.as_str())).collect();
    let routed = routed_type.map(|t| (kind(t), routed_name.as_str()));
    let seen = outputs::refresh(&attached, routed, &known, fake_usb.as_deref());
    if let Some(k) = &seen.known {
        keep(&settings, k);
    }
    seen
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_speaker() -> String {
    nori_player::outputs::SPEAKER.into()
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn device_flat() -> String {
    nori_player::device::FLAT.into()
}

/// Every output seen, as stored in the app's `settings`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_known(settings: Arc<Settings>) -> Vec<String> {
    let stored: Vec<String> = settings.app_record(KNOWN).ok().flatten().unwrap_or_default();
    outputs::initial_known(&stored)
}

/// The known list without `output`, stored in the app's `settings`; None when unchanged.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_forget(settings: Arc<Settings>, known: Vec<String>, current: String, output: String) -> Option<Vec<String>> {
    let next = outputs::forget(&known, &current, &output);
    if let Some(k) = &next {
        keep(&settings, k);
    }
    next
}

/// `app_kv` key: what the user renamed Bluetooth outputs to, by output key.
const LABELS: &str = "outputLabels";

/// A paired Bluetooth device as the system has it now.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PairedDevice {
    /// The name its output is keyed by.
    pub name: String,
    /// The name the system shows for it: the user's, or its own when it was never renamed.
    pub alias: String,
    /// Its output is attached.
    pub attached: bool,
    /// The open track is routed to this output.
    pub routed: bool,
}

/// The names the user gave Bluetooth outputs, by output key, as stored in the app's `settings`. Only for
/// showing: sound profiles, AutoEQ and plugins go by the key, which a rename doesn't change.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_labels(settings: Arc<Settings>) -> HashMap<String, String> {
    settings.app_record(LABELS).ok().flatten().unwrap_or_default()
}

/// `labels` brought up to date with the `paired` devices and stored in the app's `settings`; None when
/// unchanged. A known output that isn't among them keeps its label, a forgotten one loses it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn outputs_relabel(settings: Arc<Settings>, labels: HashMap<String, String>, known: Vec<String>, paired: Vec<PairedDevice>) -> Option<HashMap<String, String>> {
    let mut next = HashMap::new();
    for output in known {
        let mut same: Vec<&PairedDevice> = paired.iter().filter(|d| outputs::key(OutputKind::Bluetooth, &d.name) == output).collect();
        let stored = labels.get(&output);
        // Same-model headsets share a key. Prefer the actual route, then a single attached
        // device. With no way to tell them apart, keep the last label (including no alias).
        if same.iter().any(|d| d.attached) {
            same.retain(|d| d.attached);
        }
        let device = match same.as_slice() {
            [only] => Some(only),
            _ => same.iter().find(|d| d.routed).or_else(|| same.iter().find(|d| Some(d.alias.trim()) == stored.map(String::as_str))),
        };
        let label = match device {
            Some(d) => Some(d.alias.trim()).filter(|a| !a.is_empty() && *a != d.name.trim()),
            None if same.is_empty() => stored.map(String::as_str),
            None => None,
        };
        if let Some(label) = label {
            next.insert(output, label.to_string());
        }
    }
    if next == labels {
        return None;
    }
    settings.keep_app_record(LABELS, &next);
    Some(next)
}

/// Android advertises parallel lists of rates and encodings. Only the mode accepted on this port is applied.
#[cfg_attr(feature = "ffi", uniffi::export)]
#[allow(clippy::too_many_arguments)]
pub fn dac_decide(
    enabled: bool, platform_ok: bool, name: String, rates: Vec<u32>, encodings: Vec<i32>, playing_rate: u32, playing_encoding: i32,
    applied: Option<DacMode>,
) -> DacDecision {
    dac::decide(enabled, platform_ok, &name, &modes(&rates, &encodings), mode(playing_rate, playing_encoding), applied)
}

/// A fake DAC for the test bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MockDac {
    pub name: String,
    pub rates: Vec<u32>,
    /// `AudioFormat` encodings, one per rate.
    pub encodings: Vec<i32>,
}

/// Parses `name@44100/16,96000/24` (depth "16", "24", "32" or "float", default 16); unreadable modes are
/// skipped. Without `@` or a name, the name is "Mock DAC".
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn dac_mock(spec: String) -> MockDac {
    let name = match spec.split_once('@') {
        Some((n, _)) if !n.is_empty() => n.to_string(),
        _ => "Mock DAC".to_string(),
    };
    let (mut rates, mut encodings) = (Vec::new(), Vec::new());
    for m in spec.split_once('@').map_or("", |(_, m)| m).split(',') {
        let (rate, depth) = m.split_once('/').unwrap_or((m, "16"));
        let Ok(rate) = rate.trim().parse::<u32>() else { continue };
        let encoding = match depth.trim() {
            "16" => 2,
            "24" => 21,
            "32" => 22,
            "float" => PCM_FLOAT,
            _ => continue,
        };
        rates.push(rate);
        encodings.push(encoding);
    }
    MockDac { name, rates, encodings }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dac_switches_format_on_the_same_port() {
        let port = dac_mock("K3@44100/16,48000/16,48000/float,48000/32".into());
        let next = |rate, encoding, applied| {
            dac_decide(true, true, port.name.clone(), port.rates.clone(), port.encodings.clone(), rate, encoding, applied)
        };
        let first = next(44_100, 2, None);
        assert_eq!(first.step, DacStep::Prefer { index: 0 });
        let second = next(48_000, 2, Some(first.modes[0]));
        assert_eq!(second.step, DacStep::Prefer { index: 1 });
        assert_eq!(next(48_000, 2, Some(second.modes[1])).step, DacStep::Keep);
        let float = next(48_000, 4, Some(second.modes[1]));
        assert_eq!(float.step, DacStep::Prefer { index: 2 });
        assert_eq!(next(48_000, 22, Some(float.modes[2])).step, DacStep::Prefer { index: 3 }, "32-bit integer after float");
        assert_eq!(next(48_000, 2, None).step, DacStep::Prefer { index: 1 }, "no preference after refusal or disconnect");
    }

    #[test]
    fn android_codes() {
        let seen = outputs_refresh(Settings::new(), vec![18, 2, 8, 22], vec!["".into(), "".into(), "Buds".into(), " K3 ".into()], None, String::new(), vec![], None);
        assert_eq!(seen.current, "USB: K3");
        assert!(seen.usb);
        assert_eq!(seen.known.unwrap(), ["Bluetooth: Buds", "Phone speaker", "USB: K3"]);
        assert!(outputs_refresh(Settings::new(), vec![12, 2], vec!["".into(), "".into()], None, String::new(), vec![], None).usb, "a USB accessory");
        assert_eq!(outputs_refresh(Settings::new(), vec![4], vec!["".into()], None, String::new(), vec![], None).current, "Wired headphones");

        // Dac encodings to bits.
        let d = dac_decide(true, true, "K3".into(), vec![44_100, 96_000], vec![2, 4], 96_000, 4, None);
        assert_eq!(d.step, DacStep::Prefer { index: 1 });
        let d = dac_decide(true, true, "K3".into(), vec![96_000], vec![22], 96_000, 4, None);
        assert_eq!(d.step, DacStep::Release, "float is not 32-bit integer");
        let pcm32 = DacMode { rate: 96_000, bits: 32, float: false };
        assert_eq!(d.modes, [pcm32]);
        assert_eq!(d.playing, Some(DacMode { float: true, ..pcm32 }));
        let d = dac_decide(true, true, "K3".into(), vec![96_000], vec![22], 96_000, 22, Some(pcm32));
        assert_eq!(d.step, DacStep::Keep);

        // Dac mock parses.
        assert_eq!(dac_mock("K3@44100/16,96000/24, 48000/float".into()), MockDac { name: "K3".into(), rates: vec![44_100, 96_000, 48_000], encodings: vec![2, 21, 4] });
        assert_eq!(dac_mock("@44100".into()), MockDac { name: "Mock DAC".into(), rates: vec![44_100], encodings: vec![2] });
        assert_eq!(dac_mock("K3".into()), MockDac { name: "Mock DAC".into(), rates: vec![], encodings: vec![] });
        assert_eq!(dac_mock("K3@x/16,44100/8".into()).rates, Vec::<u32>::new());

        // Output look by port.
        let l = |o: &str| output_look(o.into()).glyph;
        assert_eq!(l("USB: K3"), OutputGlyph::Headphones);
        assert_eq!(l("Wired headphones"), OutputGlyph::Headphones);
        assert_eq!(l("Bluetooth: buds"), OutputGlyph::Bluetooth);
        assert_eq!(l(outputs::SPEAKER), OutputGlyph::Phone);
        assert_eq!(l("HDMI"), OutputGlyph::Cast);
        let buds = output_look("Bluetooth: buds".into());
        assert_eq!((buds.port, buds.name.as_deref()), (OutputPort::Bluetooth, Some("buds")));
    }

    fn paired(name: &str, alias: &str, attached: bool) -> PairedDevice {
        PairedDevice { name: name.into(), alias: alias.into(), attached, routed: false }
    }

    #[test]
    fn a_renamed_device_keeps_its_key() {
        let known = || vec!["Bluetooth: Buds".to_string(), "Phone speaker".into(), "USB: K3".into()];
        let relabel = |labels: &HashMap<String, String>, paired| outputs_relabel(Settings::new(), labels.clone(), known(), paired);
        let none = HashMap::new();
        let named = |name: &str| HashMap::from([("Bluetooth: Buds".to_string(), name.to_string())]);

        assert_eq!(relabel(&none, vec![paired("Buds", "Buds", true), paired("K3", "Desk", false), paired("Mouse", "My mouse", false)]), None);
        assert_eq!(relabel(&none, vec![paired(" Buds ", " Gym ", true)]), Some(named("Gym")));
        assert_eq!(relabel(&named("Gym"), vec![paired("Buds", "Office", false)]), Some(named("Office")), "renamed while away");
        assert_eq!(relabel(&named("Gym"), vec![]), None, "kept with Bluetooth off");
        assert_eq!(relabel(&named("Gym"), vec![paired("Buds", "Buds", true)]), Some(none.clone()), "the rename undone");
        assert_eq!(outputs_relabel(Settings::new(), named("Gym"), vec!["Phone speaker".into()], vec![paired("Buds", "Gym", false)]), Some(none), "forgotten");

        let two = |first, second| vec![paired("Buds", "Gym", first), paired("Buds", "Office", second)];
        assert_eq!(relabel(&named("Gym"), two(false, true)), Some(named("Office")), "the attached one names it");
        assert_eq!(relabel(&named("Office"), two(false, false)), None, "and still does once it left");
    }

    #[test]
    fn same_model_headsets_follow_the_route_and_disconnect() {
        let key = "Bluetooth: Buds".to_string();
        let update = |labels, devices| outputs_relabel(Settings::new(), labels, vec![key.clone()], devices);
        let gym = paired("Buds", "Gym", true);
        let office = paired("Buds", "Office", true);
        let routed = PairedDevice { routed: true, ..office.clone() };
        let labels = update(HashMap::new(), vec![gym.clone(), routed]).unwrap();
        assert_eq!(labels[&key], "Office");
        assert_eq!(update(labels.clone(), vec![gym.clone(), office]), None, "between tracks");
        let labels = update(labels, vec![gym, paired("Buds", "Office", false)]).unwrap();
        assert_eq!(labels[&key], "Gym", "only Gym remains attached");
        let labels = update(labels, vec![paired("Buds", "Office", false), paired("Buds", "Buds", true)]).unwrap();
        assert!(labels.is_empty(), "rename undone");
        assert_eq!(update(labels, vec![paired("Buds", "Office", false), paired("Buds", "Buds", false)]), None, "still unnamed after disconnect");
    }

    #[test]
    fn labels_persist() {
        let dir = nori_testdir::TempDir::new("output-labels");
        let path = dir.join("nori.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        assert_eq!(outputs_labels(settings.clone()), HashMap::new());
        let labels = outputs_relabel(settings.clone(), HashMap::new(), vec!["Bluetooth: Buds".into()], vec![paired("Buds", "Gym", true)]).unwrap();
        settings.writer.flush();
        let again = Settings::new();
        again.open(&path).unwrap();
        assert_eq!(outputs_labels(again), labels);
        settings.keep_app_value(LABELS, r#"{"Bluetooth: Buds":"Gym"}"#.into());
        settings.writer.flush();
        assert_eq!(outputs_labels(settings.clone()), labels, "kept as JSON by an older nori");
        assert!(settings.app_blob(LABELS).is_some());
        settings.keep_app_value(LABELS, "{broken".into());
        settings.writer.flush();
        assert_eq!(outputs_labels(settings), HashMap::new());
    }

    #[test]
    fn known_outputs_persist() {

        let dir = nori_testdir::TempDir::new("outputs");
        let path = dir.join("nori.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let speaker = outputs_speaker();
        assert_eq!(outputs_known(settings.clone()), std::slice::from_ref(&speaker), "the speaker the first time");
        let seen = outputs_refresh(settings.clone(), vec![8], vec!["Buds".into()], None, String::new(), vec![speaker.clone()], None);
        assert_eq!(seen.known.unwrap(), ["Bluetooth: Buds", speaker.as_str()]);
        settings.writer.flush();
        let again = Settings::new();
        again.open(&path).unwrap();
        assert_eq!(outputs_known(again.clone()), ["Bluetooth: Buds", speaker.as_str()]);
        again.keep_app_value(KNOWN, r#"["USB: K3"]"#.into());
        again.writer.flush();
        assert!(outputs_known(again.clone()).iter().any(|name| name == "USB: K3"));
        assert!(again.app_blob(KNOWN).is_some());
    }
}
