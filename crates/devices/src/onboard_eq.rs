//! A device's own equalizer: the one stored in a DAC or headphones, heard whatever plays through them. nori
//! has one equalizer, and for such an output the listener chooses where it runs. What is the device's own
//! (which outputs it is, what it can hold, how its curve is read and stored) comes from [`Equalizers`],
//! which the plugin host implements over the plugins extending `onboard-eq`. Everything else is here: the
//! choice kept per output, fitting nori's curve (fit.rs), the order and the checks of a read and a save
//! (session.rs), and what every client shows (controller.rs).

pub mod controller;
pub mod fit;
pub mod session;

use nori_model::EqKind;
use nori_settings::settings::{eq_bypass, SoundBand, EQ_RANGES};
use nori_settings::settings_store::Settings;

/// A curve as a device holds it. Its bands are for both channels.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct OnboardCurve {
    pub bands: Vec<SoundBand>,
    pub preamp_db: f32,
}

impl OnboardCurve {
    /// Whether it changes what is heard.
    pub fn active(&self) -> bool {
        let shapes = |b: &SoundBand| match b.kind {
            EqKind::Peaking | EqKind::LowShelf | EqKind::HighShelf | EqKind::LowShelfSlope | EqKind::HighShelfSlope => b.gain_db != 0.0,
            _ => true,
        };
        self.preamp_db != 0.0 || self.bands.iter().any(shapes)
    }

    /// Whether nori's own equalizer holds it without changing a value.
    pub fn can_copy(&self) -> bool {
        let r = EQ_RANGES;
        let within = |min: f32, max: f32, v: f32| (min..=max).contains(&v);
        !self.bands.is_empty()
            && within(r.preamp.min, r.preamp.max, self.preamp_db)
            && self.bands.iter().all(|b| within(r.q.min, r.q.max, b.q) && within(r.gain.min, r.gain.max, b.gain_db) && within(r.freq.min, r.freq.max, b.freq))
    }
}

/// The least and the most of a value.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct EqSpan {
    pub min: f32,
    pub max: f32,
}

impl EqSpan {
    fn holds(&self, v: f32) -> bool {
        (self.min..=self.max).contains(&v)
    }
}

/// What a device can hold.
#[derive(Debug, Clone, PartialEq)]
pub struct EqLimits {
    pub bands: usize,
    pub kinds: Vec<EqKind>,
    pub freq_hz: EqSpan,
    pub gain_db: EqSpan,
    pub q: EqSpan,
    /// A shelf's, where the device keeps it on a scale of its own.
    pub shelf_q: EqSpan,
    pub preamp_db: EqSpan,
}

/// How a device is saved to.
#[derive(Debug, Clone, PartialEq)]
pub struct Saving {
    pub limits: EqLimits,
    /// How long it is busy after storing.
    pub settle_ms: u32,
    /// It leaves the bus as it stores, and comes back by itself.
    pub restarts: bool,
}

/// What a device answered when read.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub curve: OnboardCurve,
    /// The preset or bank it plays, in its maker's words.
    pub slot: Option<String>,
    /// None while nori may only read it.
    pub saving: Option<Saving>,
}

/// A device whose equalizer a plugin speaks for, by what the plugin's manifest says: nothing was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EqDevice {
    pub plugin: String,
    /// The plugin's version: another reads the device again.
    pub version: String,
    /// The plugin's own key for the device.
    pub id: String,
    pub name: String,
}

/// What a session with a device is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    Read,
    /// A save the listener confirmed, to `unit`: the one read before, by its [`EqSession::unit`].
    Save { unit: Option<String> },
}

/// Whether a session is still wanted, asked before each report.
pub type Wanted = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// The devices with an equalizer of their own, and how each is reached.
pub trait Equalizers: Send + Sync {
    /// The device playing on `output` (its key), if one is spoken for. Quick: opens and starts nothing.
    fn find(&self, output: &str) -> Option<EqDevice>;
    /// A session with `device`; None while it is in use.
    fn open(&self, device: &EqDevice, purpose: Purpose, wanted: Wanted) -> Option<Box<dyn EqSession + '_>>;
    /// Whether the system waits for the listener to allow `device`.
    fn waits(&self, device: &EqDevice) -> bool;
    /// Has the system ask the listener about `device`, and waits for the answer.
    fn ask(&self, device: &EqDevice);
    /// `curve` exactly as `device` would be read after storing it; None when it can't hold it.
    fn rounded(&self, device: &EqDevice, curve: &OnboardCurve) -> Option<OnboardCurve>;
}

/// A device held for one read or one save.
pub trait EqSession {
    fn read(&self) -> Option<Reading>;
    /// Has the device play `curve`, storing nothing; whether it took every value.
    fn write(&self, curve: &OnboardCurve) -> bool;
    /// Has the device store `curve`, which it plays now; whether it said so.
    fn store(&self, curve: &OnboardCurve) -> bool;
    /// Whether anything that changes the device was sent.
    fn wrote(&self) -> bool;
    /// The very device this session reached: another one of the same model, or this one plugged in again, has
    /// another. None where the transport can't tell.
    fn unit(&self) -> Option<String>;
    /// The device leaves and comes back: the next read looks for it again.
    fn relink(&self);
    /// Waits `ms`, holding the device.
    fn rest(&self, ms: u32) {
        std::thread::sleep(std::time::Duration::from_millis(ms.into()));
    }
}

/// Where the equalizer runs for an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum EqPlace {
    Nori,
    Device,
}

fn place_key(output: &str) -> String {
    format!("onboardEq:{output}")
}

/// Where the listener has the equalizer run on `output`: on the device only by the plugin it was chosen
/// with, so another plugin claiming the output never turns nori's off.
fn place(settings: &Settings, output: &str, device: &EqDevice) -> EqPlace {
    match settings.app_value(&place_key(output)) {
        Some(plugin) if plugin == device.plugin => EqPlace::Device,
        _ => EqPlace::Nori,
    }
}

/// Keeps `place` for `output`; whether it could.
fn keep_place(settings: &Settings, output: &str, device: &EqDevice, place: EqPlace) -> bool {
    let Some(db) = settings.app_db() else { return false };
    let db = db.lock();
    match place {
        EqPlace::Device => db.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [&place_key(output), &device.plugin]),
        EqPlace::Nori => db.execute("DELETE FROM app_kv WHERE key = ?1", [&place_key(output)]),
    }
    .is_ok()
}

/// How a device's equalizer adds to nori's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum OnboardStatus {
    Flat,
    Active,
    /// Its and nori's are both heard.
    Both,
}

/// [`OnboardStatus`] of a device whose curve is `active`, beside nori's equalizer switched on or off
/// (`enabled`) and left out by bit-perfect playback or the output's `bypass`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn onboard_eq_status(active: bool, enabled: bool, bit_perfect: bool, bypass: bool) -> OnboardStatus {
    match active {
        false => OnboardStatus::Flat,
        true if enabled && eq_bypass(bit_perfect, bypass).is_none() => OnboardStatus::Both,
        true => OnboardStatus::Active,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_settings::settings::BandChannel;

    fn band(kind: EqKind, gain_db: f32, q: f32) -> SoundBand {
        SoundBand { kind, freq: 100.0, gain_db, q, channel: BandChannel::Both }
    }

    #[test]
    fn a_pass_filter_or_a_preamp_is_heard_without_gain() {
        let curve = |bands, preamp_db| OnboardCurve { bands, preamp_db };
        assert!(!curve(vec![band(EqKind::Peaking, 0.0, 1.0)], 0.0).active());
        assert!(curve(vec![band(EqKind::Peaking, 0.0, 1.0)], -3.0).active());
        assert!(curve(vec![band(EqKind::LowPass, 0.0, 1.0)], 0.0).active());
        assert!(curve(vec![band(EqKind::HighShelf, 1.0, 1.0)], 0.0).active());
    }

    #[test]
    fn a_curve_copies_only_when_no_value_changes() {
        let curve = |bands, preamp_db| OnboardCurve { bands, preamp_db };
        assert!(curve(vec![band(EqKind::Peaking, 3.0, 1.0)], -3.0).can_copy());
        assert!(!curve(Vec::new(), 0.0).can_copy());
        assert!(!curve(vec![band(EqKind::Peaking, 3.0, 1.0)], EQ_RANGES.preamp.min - 1.0).can_copy());
        assert!(!curve(vec![band(EqKind::Peaking, 3.0, EQ_RANGES.q.max + 1.0)], 0.0).can_copy());
    }

    #[test]
    fn both_are_heard_only_while_noris_is_in_the_path() {
        use OnboardStatus::*;
        for (said, status) in [((false, true, false, false), Flat), ((true, true, false, false), Both), ((true, false, false, false), Active), ((true, true, true, false), Active), ((true, true, false, true), Active)] {
            assert_eq!(onboard_eq_status(said.0, said.1, said.2, said.3), status, "{said:?}");
        }
    }
}
