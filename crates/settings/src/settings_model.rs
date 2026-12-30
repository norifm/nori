//! The settings as a model for a client's settings screen: each setting's spec by name, current values
//! in the options' form, and derived state. Layout and wording are the client's.

use std::collections::HashMap;

use nori_player::automix::beats;

use crate::lyrics_sources;
use crate::codec::K;
pub use nori_model::QueueModes;
use crate::settings_store::Settings;
use crate::settings::{row, value_of_special, SettingChange, StoredPrefs, ROWS, SPECIAL_SPECS};

/// What a setting holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SettingKind {
    /// "true" or "false".
    Switch,
    /// One of [`SettingSpec::options`] (for the music folder: the server's folder ids, "" for all).
    Choice,
    /// Any of [`SettingSpec::options`], independent of each other: the value names those on, comma
    /// separated in the options' order ("" for none).
    Flags,
    /// A number from [`SettingSpec::min`] to [`SettingSpec::max`].
    Level,
}

/// One setting: its name for [`setting_set`], kind, offered values, range and default. Values are in
/// the form [`SettingsState::values`] uses, so they compare as strings.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SettingSpec {
    pub name: String,
    pub kind: SettingKind,
    pub options: Vec<String>,
    pub min: f32,
    pub max: f32,
    pub default: String,
}

fn spec(name: &str, k: &K, defaults: &StoredPrefs) -> SettingSpec {
    let (kind, options, (min, max)): (SettingKind, Vec<String>, (f32, f32)) = match k {
        K::Switch => (SettingKind::Switch, vec!["false".into(), "true".into()], (0.0, 0.0)),
        K::Choice(o) => (SettingKind::Choice, o.iter().map(|s| s.to_string()).collect(), (0.0, 0.0)),
        K::Flags(o) => (SettingKind::Flags, o.iter().map(|s| s.to_string()).collect(), (0.0, 0.0)),
        K::Level(lo, hi) => (SettingKind::Level, Vec::new(), (*lo, *hi)),
    };
    let default = value_of(defaults, name).unwrap_or_default();
    SettingSpec { name: name.into(), kind, options, min, max, default }
}

/// Every offered setting, in a stable order: the table's, then [`SPECIAL_SPECS`].
pub fn specs() -> Vec<SettingSpec> {
    let defaults = StoredPrefs::default();
    let table = ROWS.iter().filter_map(|r| Some(spec(r.name?, r.spec.as_ref()?, &defaults)));
    table.chain(SPECIAL_SPECS.iter().map(|(n, k)| spec(n, k, &defaults))).collect()
}

/// A setting's value in its options' form ("1", "0.75"). Lookup switches read off while the master
/// lookups switch is off.
pub fn value_of(p: &StoredPrefs, name: &str) -> Option<String> {
    if let Some(v) = value_of_special(p, name) {
        return Some(v);
    }
    let r = row(name)?;
    Some(if r.lookups && !p.third_party_lookups { false.to_string() } else { (r.show)(p) })
}

const AUTO_MIX: &str = "autoMix";
const AUTO_FILL: &str = "autoFill";
const OFF: &str = "OFF";

/// A setting the queue offers beside its list: the choice Settings has for it, and whether it is on.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueSetting {
    pub spec: SettingSpec,
    /// One of `spec.options`.
    pub value: String,
    pub on: bool,
}

/// The settings a queue plays on by, of the device playing it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_modes(prefs: &StoredPrefs) -> QueueModes {
    let value = |name| value_of(prefs, name).unwrap_or_default();
    QueueModes { auto_mix: value(AUTO_MIX), auto_fill: value(AUTO_FILL) }
}

/// The settings the queue shown offers, AutoMix then autofill, as the device playing it has them (`modes`:
/// this one's, or those of the one it controls); none for a jam's guest, whose host's settings play it, and
/// for a device that doesn't tell them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_settings(modes: Option<QueueModes>) -> Vec<QueueSetting> {
    let Some(modes) = modes else { return Vec::new() };
    let specs = specs();
    // Older remotes can still advertise their retired setting.
    let mix = if modes.auto_mix == "SMOOTH" { "DJ".into() } else { modes.auto_mix };
    [(AUTO_MIX, mix), (AUTO_FILL, modes.auto_fill)]
        .into_iter()
        .filter_map(|(name, value)| Some(QueueSetting { spec: specs.iter().find(|s| s.name == name)?.clone(), on: value != OFF, value }))
        .collect()
}

/// Whether another of the user's devices may set `name` to `value` here ([`queue_settings`]).
pub fn is_queue_mode(name: &str, value: &str) -> bool {
    // Older controllers send this name. AutoMixPick maps it to DJ.
    (name == AUTO_MIX && value == "SMOOTH")
        || ([AUTO_MIX, AUTO_FILL].contains(&name) && specs().iter().any(|s| s.name == name && s.options.iter().any(|o| o == value)))
}

/// One lyrics service in rank order. Changed by name with `lyricsService:<id>`, `lyricsKey:<id>` (its
/// key, for one with a [`KeyAction`] or that asks for one), `lyricsPlace` (`<id>:<place>`) and
/// `lyricsMove` (`<id>:-1`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LyricsSource {
    pub id: String,
    pub on: bool,
    /// Never on without its key.
    pub needs_key: bool,
    /// Its key is given.
    pub key_set: bool,
    /// The key button beside its switch.
    pub key: KeyAction,
    /// Switching it on asks for its key first.
    pub asks_key_on_enable: bool,
}

/// The key button beside a lyrics service's switch: an optional key is added there, a given one changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum KeyAction {
    None,
    Add,
    Change,
}

fn lyrics_source(s: lyrics_sources::LyricsService, on: bool, p: &StoredPrefs) -> LyricsSource {
    let key_set = !s.key(p).is_empty();
    let key = match (key_set, s.takes_key() && !s.needs_key()) {
        (true, _) => KeyAction::Change,
        (false, true) => KeyAction::Add,
        (false, false) => KeyAction::None,
    };
    LyricsSource { id: s.name().into(), on, needs_key: s.needs_key(), key_set, key, asks_key_on_enable: s.needs_key() && !key_set }
}

/// Settings screen state derived by the core's rules.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SettingsState {
    /// Every setting's value ([`value_of`]), by name.
    pub values: HashMap<String, String>,
    /// Bit-perfect DAC output: transitions and the sound chain are out of the path.
    pub untouched: bool,
    pub sound_chain_on: bool,
    pub eq_status: EqStatus,
    /// Offload is wanted but off because the sound chain is needed.
    pub offload_paused: bool,
    /// Every lyrics service in rank order.
    pub lyrics_sources: Vec<LyricsSource>,
    /// AutoMix uses the bundled model while it measures upcoming songs.
    pub uses_beat_model: bool,
}

/// What the equalizer's settings row says of the sound chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum EqStatus {
    /// Bit-perfect output: nothing touches the sound now.
    BitPerfect,
    /// This output is set to no processing (`soundBypass`).
    NoProcessing,
    On,
    Off,
}

/// The equalizer row's status on this output.
pub fn eq_status(p: &StoredPrefs, bit_perfect: bool) -> EqStatus {
    match crate::settings::eq_bypass(bit_perfect, p.sound_bypass) {
        Some(crate::settings::EqBypass::BitPerfect) => EqStatus::BitPerfect,
        Some(crate::settings::EqBypass::Output) => EqStatus::NoProcessing,
        None if p.sound_chain_on() => EqStatus::On,
        None => EqStatus::Off,
    }
}

/// The output as the platform reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Output {
    /// A USB DAC in bit-perfect mode.
    pub dac_bit_perfect: bool,
    /// Something USB is attached.
    pub usb: bool,
}

/// [`SettingsState`] for these settings and this output.
pub fn state(p: &StoredPrefs, out: Output) -> SettingsState {
    let dsp = p.sound_chain_on();
    let prefs = nori_model::AudioPrefs {
        dsp,
        skip_silence: false,
        offload: p.offload,
        crossfade_s: p.crossfade_sec,
        auto_mix: p.auto_mix.on(),
        speed: 1.0,
        pitch: 1.0,
    };
    // A refused offload is only known to the playback service.
    let output = nori_model::OutputState { hi_res: p.hi_res, bit_perfect: out.dac_bit_perfect, usb: out.usb, offload_refused: false };
    let policy = nori_player::policy::audio_policy(&prefs, &output);
    let on = lyrics_sources::switched_on(p);
    let lyrics_sources = lyrics_sources::complete_order(&p.lyrics_order)
        .into_iter()
        .map(|s| lyrics_source(s, on.contains(&s), p))
        .collect();
    SettingsState {
        values: specs().into_iter().filter_map(|s| Some((s.name.clone(), value_of(p, &s.name)?))).collect(),
        untouched: out.dac_bit_perfect,
        sound_chain_on: dsp,
        eq_status: eq_status(p, out.dac_bit_perfect),
        offload_paused: !out.usb && p.offload && !policy.offload,
        lyrics_sources,
        uses_beat_model: beats::AVAILABLE && p.auto_mix.on(),
    }
}

/// The settings that differ from their defaults, one `name = value` per line, for a problem report.
pub fn changed(p: &StoredPrefs) -> String {
    specs()
        .into_iter()
        .filter_map(|s| {
            let v = value_of(p, &s.name)?;
            (v != s.default).then(|| format!("{} = {v}\n", s.name))
        })
        .collect()
}


#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn setting_specs() -> Vec<SettingSpec> {
    specs()
}

/// A [`SettingKind::Flags`] value with `flag` switched: on when it was off, off when on.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn flag_toggled(value: String, flag: String) -> String {
    let mut on: Vec<&str> = value.split(',').filter(|f| !f.is_empty()).collect();
    match on.iter().position(|f| *f == flag) {
        Some(i) => {
            on.remove(i);
        }
        None => on.push(&flag),
    }
    on.join(",")
}

/// Whether `flag` is on in a [`SettingKind::Flags`] value.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn flag_on(value: String, flag: String) -> bool {
    value.split(',').any(|f| f == flag)
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Settings {
    /// [`changed`] for the live settings.
    pub fn settings_changed(&self) -> String {
        changed(&self.current().unwrap_or_default())
    }

    /// [`SettingsState`] for the live settings and the platform's output.
    pub fn settings_state(&self, dac_bit_perfect: bool, usb: bool) -> SettingsState {
        state(&self.current().unwrap_or_default(), Output { dac_bit_perfect, usb })
    }

    /// A change by name kept in the live settings (`Settings::edit_by_name`).
    pub fn setting_set(&self, name: String, value: String) -> Option<SettingChange> {
        self.edit_by_name(&name, &value)
    }
}

/// Whether the interface is dark for the theme setting and the system's mode.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn theme_is_dark(theme: crate::settings::ThemeMode, system_dark: bool) -> bool {
    theme.is_dark(system_dark)
}

/// Whether album, artist, playlist and mix pages and the player take their colors from the cover; not in Midnight.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn covers_tint_pages(theme: crate::settings::ThemeMode) -> bool {
    theme.covers_tint_pages()
}

/// Whether the turn of the phone hides a bar: `wide` is sideways.
fn turned_away(hide: &[crate::settings::HideBarWhen], wide: bool) -> bool {
    use crate::settings::HideBarWhen::*;
    hide.contains(if wide { &Sideways } else { &Upright })
}

/// Whether a system bar is hidden: while any of `hide` holds. `wide` is sideways, `protecting` is
/// burn-in protection at work.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn bar_hidden(hide: Vec<crate::settings::HideBarWhen>, wide: bool, protecting: bool) -> bool {
    turned_away(&hide, wide) || protecting && hide.contains(&crate::settings::HideBarWhen::Protected)
}

/// Whether the page keeps a bar's room while the bar is away: where it comes and goes in front of the
/// page with burn-in protection rather than with a turn of the phone, so nothing on the page moves
/// when it does.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn bar_room_kept(hide: Vec<crate::settings::HideBarWhen>, wide: bool) -> bool {
    hide.contains(&crate::settings::HideBarWhen::Protected) && !turned_away(&hide, wide)
}

/// Whether the screen is kept on: while any of `keep` holds. `wide` is sideways.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn keep_awake(keep: Vec<crate::settings::AwakeWhen>, wide: bool, charging: bool) -> bool {
    use crate::settings::AwakeWhen::*;
    keep.iter().any(|k| match k {
        Sideways => wide,
        Upright => !wide,
        Charging => charging,
    })
}

/// How long burn-in protection waits for a touch before dimming; `None`: it never dims.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn dim_after_ms(idle: crate::settings::DimIdle) -> Option<i64> {
    use crate::settings::DimIdle::*;
    match idle {
        Never => None,
        HalfMinute => Some(30_000),
        Minute => Some(60_000),
        FiveMinutes => Some(300_000),
    }
}

/// The share of light burn-in protection takes off an untouched screen.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn dim_amount(level: crate::settings::DimLevel) -> f32 {
    use crate::settings::DimLevel::*;
    match level {
        Light => 0.3,
        Medium => 0.5,
        Strong => 0.7,
    }
}

/// Whether a car screen puts the controls on the left, given where the car says the driver sits.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn controls_on_left(side: crate::settings::ControlsSide, driver_on_left: bool) -> bool {
    use crate::settings::ControlsSide::*;
    match side {
        Driver => driver_on_left,
        Left => true,
        Right => false,
    }
}

/// Whether the setting depends on charging (only then is the charger watched).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn keep_awake_watches_charging(keep: Vec<crate::settings::AwakeWhen>) -> bool {
    use crate::settings::AwakeWhen::*;
    keep.contains(&Charging) && !(keep.contains(&Sideways) && keep.contains(&Upright))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{set_by_name, SavedServer};

    #[test]
    fn a_flag_toggles_on_and_off_in_its_set() {
        let p = StoredPrefs::default();
        let toggled = |name: &str, flag: &str| {
            let v = flag_toggled(value_of(&p, name).unwrap(), flag.into());
            value_of(&set_by_name(&p, name, &v).unwrap().prefs, name).unwrap()
        };
        assert_eq!(toggled("keepAwake", "CHARGING"), "CHARGING");
        assert_eq!(toggled("hideStatusBar", "PROTECTED"), "SIDEWAYS,PROTECTED");
        assert_eq!(toggled("hideStatusBar", "SIDEWAYS"), "");
        assert!(flag_on("SIDEWAYS,PROTECTED".into(), "PROTECTED".into()) && !flag_on("SIDEWAYS".into(), "SIDE".into()));
    }

    #[test]
    fn the_queue_offers_automix_and_autofill_lit_while_on() {
        let off = set_by_name(&set_by_name(&StoredPrefs::default(), "autoMix", "OFF").unwrap().prefs, "autoFill", "OFF").unwrap().prefs;
        let dj = set_by_name(&off, "autoMix", "DJ").unwrap().prefs;
        let albums = set_by_name(&off, "autoFill", "ALBUMS").unwrap().prefs;
        let shown = |p: &StoredPrefs| queue_settings(Some(queue_modes(p))).into_iter().map(|s| (s.spec.name, s.value, s.on)).collect::<Vec<_>>();
        let row = |name: &str, value: &str, on| (name.to_string(), value.to_string(), on);
        assert_eq!(shown(&off), [row("autoMix", "OFF", false), row("autoFill", "OFF", false)]);
        assert_eq!(shown(&dj), [row("autoMix", "DJ", true), row("autoFill", "OFF", false)]);
        assert_eq!(shown(&albums), [row("autoMix", "OFF", false), row("autoFill", "ALBUMS", true)]);
        let mut legacy = queue_modes(&off);
        legacy.auto_mix = "SMOOTH".into();
        let mix = queue_settings(Some(legacy)).remove(0);
        assert_eq!(mix.spec.options, ["OFF", "DJ"]);
        assert!(mix.on && mix.value == "DJ");
        for input in ["smooth", "SMOOTH", "1", "2", "dj"] {
            let from_old = set_by_name(&off, "autoMix", input).unwrap().prefs;
            assert_eq!(shown(&from_old), shown(&dj), "{input}");
            let plan = from_old.transition_prefs().mix();
            assert_eq!(plan.style, nori_player::types::MixStyle::Dj);
            assert_eq!((plan.max_transition_s, plan.max_tempo_change_pct), (40., 10.));
        }
        assert!(queue_settings(None).is_empty(), "a jam's guest changes nothing of its host's");
        assert!(is_queue_mode("autoMix", "SMOOTH") && !is_queue_mode("autoFill", "SMOOTH"));
        assert!(is_queue_mode("autoMix", "DJ") && is_queue_mode("autoFill", "OFF"));
        for (name, value) in [("autoMix", "LOUD"), ("autoFill", ""), ("theme", "DARK"), ("servers", "[]")] {
            assert!(!is_queue_mode(name, value), "{name} {value}");
        }
    }

    #[test]
    fn changed_report_skips_keys() {
        let p = StoredPrefs::default();
        assert_eq!(changed(&p), "");
        let switch = specs().into_iter().find(|s| s.kind == SettingKind::Switch).unwrap();
        let other = if switch.default == "true" { "false" } else { "true" };
        let p = set_by_name(&p, &switch.name, other).unwrap().prefs;
        let p = set_by_name(&p, "lyricsKey:BETTER_LYRICS", "secret-key").unwrap().prefs;
        let p = set_by_name(&p, "lyricsKey:PAXSENIX_SPOTIFY", "secret-key").unwrap().prefs;
        let said = changed(&p);
        assert!(said.lines().any(|l| l == format!("{} = {other}", switch.name)), "{said}");
        assert!(!said.contains("secret-key"), "{said}");
    }

    #[test]
    fn automix_runs_the_beat_model() {
        use crate::settings::AutoMixMode::*;
        for (auto_mix, want) in [(Off, false), (Dj, beats::AVAILABLE)] {
            let p = StoredPrefs { auto_mix, ..StoredPrefs::default() };
            assert_eq!(state(&p, Output::default()).uses_beat_model, want, "{auto_mix:?}");
        }
    }

    /// Expected [upright, sideways] results with the extra condition off, then on.
    fn conditions<T: Copy>(upright: T, sideways: T, extra: T) -> [(Vec<T>, [bool; 2], [bool; 2]); 8] {
        let never = [false, false];
        let tall = [true, false];
        let wide = [false, true];
        let always = [true, true];
        [
            (vec![], never, never),
            (vec![upright], tall, tall),
            (vec![sideways], wide, wide),
            (vec![upright, sideways], always, always),
            (vec![extra], never, always),
            (vec![upright, extra], tall, always),
            (vec![sideways, extra], wide, always),
            (vec![upright, sideways, extra], always, always),
        ]
    }

    #[test]
    fn a_bar_hides_while_any_chosen_condition_holds() {
        use crate::settings::HideBarWhen::*;
        for (hide, normal, protected) in conditions(Upright, Sideways, Protected) {
            for (i, wide) in [false, true].into_iter().enumerate() {
                assert_eq!(bar_hidden(hide.clone(), wide, false), normal[i], "{hide:?} wide {wide}");
                assert_eq!(bar_hidden(hide.clone(), wide, true), protected[i], "{hide:?} wide {wide}");
                // The room is kept where protection alone decides.
                assert_eq!(bar_room_kept(hide.clone(), wide), normal[i] != protected[i], "{hide:?} wide {wide}");
            }
        }
    }

    #[test]
    fn the_screen_stays_on_while_any_chosen_condition_holds() {
        use crate::settings::AwakeWhen::*;
        for (keep, battery, powered) in conditions(Upright, Sideways, Charging) {
            let awake = |charging| [false, true].map(|wide| keep_awake(keep.clone(), wide, charging));
            assert_eq!(awake(false), battery, "{keep:?} on battery");
            assert_eq!(awake(true), powered, "{keep:?} charging");
            // The charger is watched where it decides.
            assert_eq!(keep_awake_watches_charging(keep.clone()), battery != powered, "{keep:?}");
        }
    }

    #[test]
    fn dimming_rules() {
        use crate::settings::DimIdle::*;
        use crate::settings::DimLevel::*;
        let waits = [Never, HalfMinute, Minute, FiveMinutes].map(dim_after_ms);
        assert_eq!(waits, [None, Some(30_000), Some(60_000), Some(300_000)]);
        let amounts = [Light, Medium, Strong].map(dim_amount);
        assert!(amounts.windows(2).all(|w| w[0] < w[1]) && amounts.iter().all(|a| (0.0..1.0).contains(a)), "{amounts:?}");
    }

    #[test]
    fn offered_values() {
        let p = StoredPrefs {
            servers: vec![SavedServer { id: "a".into(), ..SavedServer::default() }],
            active_server_id: "a".into(),
            ..StoredPrefs::default()
        };
        let all = specs();
        assert!(all.len() > 60, "{}", all.len());
        let mut names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len(), "each once");
        for s in &all {
            assert!(value_of(&p, &s.name).is_some(), "{} has no value", s.name);
            // Each value offered is taken by name, and reads back as itself.
            for o in &s.options {
                let after = set_by_name(&p, &s.name, o).unwrap_or_else(|| panic!("{} does not take {o}", s.name)).prefs;
                assert_eq!(value_of(&after, &s.name).as_deref(), Some(o.as_str()), "{} = {o}", s.name);
            }
            // Out of the box, a choice's value is one it offers.
            if s.kind == SettingKind::Choice && !s.options.is_empty() {
                assert!(s.options.contains(&s.default), "{}: {} is not offered", s.name, s.default);
            }
            if s.kind == SettingKind::Level {
                assert!(s.min < s.max, "{}", s.name);
                let mid = ((s.min + s.max) / 2.0).to_string();
                assert!(set_by_name(&p, &s.name, &mid).is_some(), "{}", s.name);
                // Asked past its ends, a level is held at them.
                for (asked, end) in [(s.min - 100.0, s.min), (s.max + 100.0, s.max)] {
                    let held = set_by_name(&p, &s.name, &asked.to_string()).unwrap().prefs;
                    assert_eq!(value_of(&held, &s.name).and_then(|v| v.parse::<f32>().ok()), Some(end), "{} = {asked}", s.name);
                }
            }
        }
        assert!(set_by_name(&p, "lyricsService:LRCLIB", "false").is_some());

        // Values match option form.
        let d = StoredPrefs::default();
        assert_eq!(value_of(&StoredPrefs { volume_boost_db: 3.5, ..d.clone() }, "volumeBoostDb").as_deref(), Some("3.5"));
        assert_eq!(value_of(&d, "nope"), None);
        // In effect: off while looking things up is off.
        let off = StoredPrefs { third_party_lookups: false, auto_eq_enabled: true, ..d.clone() };
        assert_eq!(value_of(&d, "lyricsOnline").as_deref(), Some("true"));
        assert_eq!(value_of(&off, "lyricsOnline").as_deref(), Some("false"));
        assert_eq!(value_of(&off, "autoEqEnabled").as_deref(), Some("false"));
    }

    #[test]
    fn eq_status_puts_bit_perfect_then_bypass_first() {
        let on = StoredPrefs { mono: true, ..StoredPrefs::default() };
        let bypass = StoredPrefs { sound_bypass: true, ..on.clone() };
        let cases = [
            (&on, true, EqStatus::BitPerfect),
            (&bypass, true, EqStatus::BitPerfect),
            (&bypass, false, EqStatus::NoProcessing),
            (&on, false, EqStatus::On),
            (&StoredPrefs::default(), false, EqStatus::Off),
        ];
        for (p, bit_perfect, want) in cases {
            assert_eq!(eq_status(p, bit_perfect), want, "{:?} bit-perfect {bit_perfect}", (p.mono, p.sound_bypass));
        }
    }

    #[test]
    fn lyrics_keys_are_added_changed_or_asked_for() {
        use lyrics_sources::LyricsService::{BetterLyrics, Lrclib, PaxsenixSpotify};
        let keyed = StoredPrefs { paxsenix_key: "k".into(), better_lyrics_key: "b".into(), ..StoredPrefs::default() };
        let cases = [
            (BetterLyrics, StoredPrefs::default(), KeyAction::Add, false),
            (BetterLyrics, keyed.clone(), KeyAction::Change, false),
            (PaxsenixSpotify, StoredPrefs::default(), KeyAction::None, true),
            (PaxsenixSpotify, keyed, KeyAction::Change, false),
            (Lrclib, StoredPrefs::default(), KeyAction::None, false),
        ];
        for (s, p, key, asks) in cases {
            let src = lyrics_source(s, false, &p);
            assert_eq!((src.key, src.asks_key_on_enable), (key, asks), "{s:?} key {:?}", s.key(&p));
        }
    }

    #[test]
    fn state_rules() {
        let d = StoredPrefs::default();
        let s = state(&d, Output::default());
        assert!(!s.untouched && !s.sound_chain_on && !s.offload_paused);
        assert_eq!(s.values["crossfadeSec"], d.crossfade_sec.to_string());
        assert!(!state(&StoredPrefs { hi_res: true, ..d.clone() }, Output::default()).untouched, "high quality output keeps the chain");
        assert!(state(&d, Output { dac_bit_perfect: true, usb: true }).untouched);
        assert!(state(&StoredPrefs { mono: true, ..d.clone() }, Output::default()).sound_chain_on);
        // The battery saver stands down while an effect is on, but not over USB, where it is not offered.
        let eq = StoredPrefs { eq_enabled: true, offload: true, ..d.clone() };
        assert!(state(&eq, Output::default()).offload_paused);
        assert!(!state(&eq, Output { dac_bit_perfect: false, usb: true }).offload_paused);
        // No processing on this output: the effects are kept but out of the path, so offload comes back.
        let none = state(&StoredPrefs { sound_bypass: true, ..eq.clone() }, Output::default());
        assert!(!none.sound_chain_on && !none.offload_paused);
        // Every lyrics service, in the order they are asked, each on or off where it stands.
        let order: Vec<&str> = d.lyrics_order.iter().map(|s| s.name()).collect();
        assert_eq!(s.lyrics_sources.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), order);
        let on: Vec<&str> = s.lyrics_sources.iter().filter(|l| l.on).map(|l| l.id.as_str()).collect();
        let defaults: Vec<&str> = crate::lyrics_sources::default_on().iter().map(|s| s.name()).collect();
        assert_eq!(on, defaults, "the default services on");
        let off = set_by_name(&d, "lyricsService:BINILYRICS", "false").unwrap().prefs;
        let s2 = state(&off, Output::default());
        assert_eq!(s2.lyrics_sources[5], LyricsSource { id: "BINILYRICS".into(), on: false, needs_key: false, key_set: false, key: KeyAction::None, asks_key_on_enable: false }, "switched off where it stands");
        assert!(s.lyrics_sources.iter().any(|l| l.needs_key));
    }
}
