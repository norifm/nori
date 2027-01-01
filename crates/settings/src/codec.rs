//! How each kind of setting value is stored, parsed and shown ([`Codec`]), and the [`Row`] per setting
//! that `#[derive(Settings)]` builds into `ROWS`, the table `save`, `set_by_name`, `value_of`,
//! `controls` and `effects` walk.

use std::collections::HashMap;

use crate::settings::{PrefRecord, PrefValue, SavedQuality, Span, StoredPrefs};

/// The stored values; a value of the wrong kind reads as missing.
pub(crate) struct Raw<'a>(pub(crate) &'a HashMap<String, PrefValue>);

impl Raw<'_> {
    pub(crate) fn get<T: Scalar>(&self, k: &str) -> Option<T> {
        self.0.get(k).and_then(T::read)
    }
    pub(crate) fn text(&self, k: &str) -> Option<&str> {
        let PrefValue::Text { v } = self.0.get(k)? else { return None };
        Some(v)
    }
}

/// Everything to write.
pub(crate) type Put = HashMap<String, PrefValue>;

/// A value stored as one [`PrefValue`]; `parse` is None for unreadable text.
pub(crate) trait Scalar: Sized + Clone + PartialOrd + ToString {
    fn read(v: &PrefValue) -> Option<Self>;
    fn write(&self) -> PrefValue;
    fn parse(value: &str) -> Option<Self>;
}

macro_rules! scalar {
    ($($t:ty => $kind:ident, $parse:expr),*) => {$(
        impl Scalar for $t {
            fn read(v: &PrefValue) -> Option<Self> {
                if let PrefValue::$kind { v } = v { Some(v.clone()) } else { None }
            }
            fn write(&self) -> PrefValue {
                PrefValue::$kind { v: self.clone() }
            }
            fn parse(value: &str) -> Option<Self> {
                $parse(value)
            }
        }
    )*};
}
scalar!(
    bool => Flag, |v: &str| Some(v.eq_ignore_ascii_case("true") || v == "1"),
    i32 => Number, |v: &str| v.trim().parse().ok(),
    i64 => Big, |v: &str| v.trim().parse().ok(),
    f32 => Decimal, |v: &str| v.trim().parse().ok().filter(|f: &f32| f.is_finite()),
    String => Text, |v: &str| Some(v.trim().to_string())
);

/// One kind of stored value. `set` parses a change by name (None refuses it); `show` formats the value
/// as the client's options are.
pub(crate) trait Codec<T> {
    fn load(&self, r: &Raw, key: &str, default: T) -> T;
    fn save(&self, v: &T, key: &str, out: &mut Put);
    fn set(&self, _value: &str, _now: &T) -> Option<T> {
        None
    }
    /// `v` held in the setting's declared range, as a change is.
    fn hold(&self, v: T) -> T {
        v
    }
    fn show(&self, _v: &T) -> String {
        String::new()
    }
}

fn put(out: &mut Put, k: &str, v: PrefValue) {
    out.insert(k.to_string(), v);
}

/// A switch reads "true" (any case) or "1" as on, anything else as off.
pub(crate) fn on(value: &str) -> bool {
    bool::parse(value) == Some(true)
}

/// A stored scalar. A range can apply to edits only, or also to values read from storage.
pub(crate) enum Plain<T> {
    Unbounded,
    Within(T, T),
    Clamped(T, T),
}
pub(crate) use Plain::{Clamped as clamped, Within as within};

pub(crate) const FLAG: Plain<bool> = Plain::Unbounded;
pub(crate) const TEXT: Plain<String> = Plain::Unbounded;
pub(crate) const FLOAT: Plain<f32> = Plain::Unbounded;

impl<T: Scalar> Codec<T> for Plain<T> {
    fn hold(&self, v: T) -> T {
        match self {
            Self::Within(lo, _) | Self::Clamped(lo, _) if v < *lo => lo.clone(),
            Self::Within(_, hi) | Self::Clamped(_, hi) if v > *hi => hi.clone(),
            _ => v,
        }
    }
    fn load(&self, r: &Raw, k: &str, d: T) -> T {
        let v = r.get(k).unwrap_or(d);
        if matches!(self, Self::Clamped(..)) { self.hold(v) } else { v }
    }
    fn save(&self, v: &T, k: &str, out: &mut Put) {
        put(out, k, v.write());
    }
    fn set(&self, value: &str, now: &T) -> Option<T> {
        Some(T::parse(value).map_or_else(|| now.clone(), |v| self.hold(v)))
    }
    fn show(&self, v: &T) -> String {
        v.to_string()
    }
}

/// An enum setting (`#[derive(Choice)]`): its values in order and their names as Kotlin's bindings
/// spell them.
pub(crate) trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    const NAMES: &'static [&'static str];

    /// Its index in [`Self::ALL`], the stored value.
    fn ordinal(self) -> i32 {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0) as i32
    }
    fn nth(i: i32) -> Option<Self> {
        usize::try_from(i).ok().and_then(|i| Self::ALL.get(i)).copied()
    }
    fn named(name: &str) -> Option<Self> {
        Self::NAMES.iter().position(|n| *n == name).map(|i| Self::ALL[i])
    }
    fn name(self) -> &'static str {
        Self::NAMES[self.ordinal() as usize]
    }
}

/// An enum stored as its ordinal, changed by name (any case) or ordinal. A stored ordinal out of range
/// loads as the default, or with `nearest` the nearest.
pub(crate) struct Pick {
    nearest: bool,
}

pub(crate) const PICK: Pick = Pick { nearest: false };
pub(crate) const PICK_NEAREST: Pick = Pick { nearest: true };

impl<T: Choice> Codec<T> for Pick {
    fn load(&self, r: &Raw, k: &str, d: T) -> T {
        match r.get::<i32>(k) {
            Some(v) if self.nearest => T::ALL[v.clamp(0, T::ALL.len() as i32 - 1) as usize],
            Some(v) => T::nth(v).unwrap_or(d),
            None => d,
        }
    }
    fn save(&self, v: &T, k: &str, out: &mut Put) {
        put(out, k, v.ordinal().write());
    }
    fn set(&self, value: &str, _: &T) -> Option<T> {
        let by_name = T::NAMES.iter().position(|n| n.eq_ignore_ascii_case(value)).map(|i| T::ALL[i]);
        by_name.or_else(|| T::nth(value.trim().parse().ok()?))
    }
    fn show(&self, v: &T) -> String {
        v.name().to_string()
    }
}

/// Conditions or places, any set of them: stored and changed by name as comma-separated names ("" for
/// none), each once and in the enum's order; unknown names are dropped.
pub(crate) struct Flags;

impl<T: Choice> Codec<Vec<T>> for Flags {
    fn load(&self, r: &Raw, k: &str, d: Vec<T>) -> Vec<T> {
        r.text(k).and_then(|v| self.set(v, &d)).unwrap_or(d)
    }
    fn save(&self, v: &Vec<T>, k: &str, out: &mut Put) {
        put(out, k, PrefValue::Text { v: self.show(v) });
    }
    fn set(&self, value: &str, _: &Vec<T>) -> Option<Vec<T>> {
        let chosen = |name: &str| value.split(',').any(|s| name.eq_ignore_ascii_case(s.trim()));
        Some(T::ALL.iter().copied().filter(|v| chosen(v.name())).collect())
    }
    fn show(&self, v: &Vec<T>) -> String {
        T::ALL.iter().filter(|t| v.contains(t)).map(|t| t.name()).collect::<Vec<_>>().join(",")
    }
}

/// Stream quality, stored under `<key>BitRate` and `<key>Format`; by name "320:mp3" ("0:" is the
/// original file).
pub(crate) struct Quality;

impl Codec<SavedQuality> for Quality {
    fn load(&self, r: &Raw, k: &str, d: SavedQuality) -> SavedQuality {
        SavedQuality { bit_rate: r.get(&format!("{k}BitRate")).unwrap_or(d.bit_rate), format: r.get(&format!("{k}Format")).unwrap_or(d.format) }
    }
    fn save(&self, v: &SavedQuality, k: &str, out: &mut Put) {
        out.insert(format!("{k}BitRate"), v.bit_rate.write());
        out.insert(format!("{k}Format"), v.format.write());
    }
    fn set(&self, value: &str, _: &SavedQuality) -> Option<SavedQuality> {
        let (rate, format) = value.split_once(':')?;
        Some(SavedQuality { bit_rate: rate.trim().parse().ok()?, format: format.trim().to_string() })
    }
    fn show(&self, v: &SavedQuality) -> String {
        format!("{}:{}", v.bit_rate, v.format)
    }
}

/// The equalizer pre-amp: stored only when manual (None is automatic). By name a number is held in the
/// span, "auto" is automatic, anything else keeps the value.
pub(crate) struct Preamp(pub(crate) Span);

impl Codec<Option<f32>> for Preamp {
    fn load(&self, r: &Raw, k: &str, _: Option<f32>) -> Option<f32> {
        r.get(k)
    }
    fn save(&self, v: &Option<f32>, k: &str, out: &mut Put) {
        if let Some(v) = v {
            put(out, k, v.write());
        }
    }
    fn set(&self, value: &str, now: &Option<f32>) -> Option<Option<f32>> {
        Some(match value.trim().parse::<f32>() {
            Ok(v) => Some(self.0.hold(v)),
            Err(_) if value.trim().eq_ignore_ascii_case("auto") => None,
            Err(_) => *now,
        })
    }
    fn show(&self, v: &Option<f32>) -> String {
        v.map_or_else(|| "auto".to_string(), |v| v.to_string())
    }
}

/// Structured values have a text reader for older databases and backups. Only the test bridge
/// sets one by name (support), in the same form.
pub(crate) struct Record<T> {
    pub(crate) load: fn(&str) -> Option<T>,
    pub(crate) read: fn(&PrefRecord) -> Option<&T>,
    pub(crate) save: fn(T) -> PrefRecord,
}

impl<T: Clone> Codec<T> for Record<T> {
    fn load(&self, r: &Raw, k: &str, d: T) -> T {
        match r.0.get(k) {
            Some(PrefValue::Record { v }) => (self.read)(v).cloned().unwrap_or(d),
            Some(PrefValue::Text { v }) => (self.load)(v).unwrap_or(d),
            _ => d,
        }
    }
    fn save(&self, v: &T, k: &str, out: &mut Put) {
        put(out, k, PrefValue::Record { v: Box::new((self.save)(v.clone())) });
    }
    fn set(&self, value: &str, _: &T) -> Option<T> {
        (self.load)(value)
    }
}

/// A value stored as text in its own format; `set` and `show` only when it is changed and read by name.
pub(crate) struct Custom<T: 'static> {
    pub(crate) load: fn(&str) -> Option<T>,
    pub(crate) save: fn(&T) -> String,
    pub(crate) set: Option<fn(&str) -> Option<T>>,
    pub(crate) show: Option<fn(&T) -> String>,
}

pub(crate) const fn stored<T>(load: fn(&str) -> Option<T>, save: fn(&T) -> String) -> Custom<T> {
    Custom { load, save, set: None, show: None }
}

impl<T> Codec<T> for Custom<T> {
    fn load(&self, r: &Raw, k: &str, d: T) -> T {
        r.text(k).and_then(self.load).unwrap_or(d)
    }
    fn save(&self, v: &T, k: &str, out: &mut Put) {
        put(out, k, PrefValue::Text { v: (self.save)(v) });
    }
    fn set(&self, value: &str, _: &T) -> Option<T> {
        self.set.and_then(|f| f(value))
    }
    fn show(&self, v: &T) -> String {
        self.show.map(|f| f(v)).unwrap_or_default()
    }
}

/// What a client offers for a setting (`settings_model::SettingControl`).
#[derive(Clone, Copy)]
pub(crate) enum K {
    Switch(fn(&StoredPrefs) -> bool),
    /// One of these values; an enum setting's are its names, in ordinal order.
    Choice(&'static [&'static str]),
    /// Any set of these, by name (an enum's, in ordinal order).
    Flags(&'static [&'static str]),
    Level(f32, f32, fn(&StoredPrefs) -> f32),
}

impl K {
    /// A level over the range its codec holds it in (`show = level`).
    pub(crate) const fn level(codec: Plain<f32>, read: fn(&StoredPrefs) -> f32) -> K {
        match codec {
            Plain::Within(lo, hi) | Plain::Clamped(lo, hi) => K::Level(lo, hi, read),
            Plain::Unbounded => panic!("a level needs a range"),
        }
    }
}

/// One setting in the table.
pub(crate) struct Row {
    /// The stored key (only the tests read it).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) key: &'static str,
    /// The name for `set_by_name` / `value_of`; None when not changeable by name.
    pub(crate) name: Option<&'static str>,
    /// None when not offered to clients.
    pub(crate) spec: Option<K>,
    /// `settings_store` effect bits.
    pub(crate) effect: u32,
    pub(crate) save: fn(&StoredPrefs, &mut Put),
    pub(crate) set: fn(&mut StoredPrefs, &str) -> Option<()>,
    pub(crate) show: fn(&StoredPrefs) -> String,
    pub(crate) changed: fn(&StoredPrefs, &StoredPrefs) -> bool,
}
