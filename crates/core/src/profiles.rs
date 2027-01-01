//! Per-device sound profile calls over the core's database: arrivals, AutoEQ curves, undo and device
//! list choices. The decisions are nori-devices'.

use nori_player::device::{self, BYPASS, FLAT};
use nori_player::outputs::SPEAKER;
use rusqlite::{params, OptionalExtension};

use crate::settings::{self, SoundError, SoundProfile, SoundSettings};
use crate::{alog, autoeq, db, settings_store, Arrival, AutoEqEntry, Core, CoreError, CurveStep};

pub use nori_devices::profiles::*;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::client::{Client, NetResult};

/// Clears the client's AutoEQ fetch flag on drop, including a dropped future.
struct Fetching<'a>(&'a AtomicBool);

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Refreshes the AutoEQ index when due (`autoeq::index_due`) or when `asked` by the user (any network).
    /// Returns the headphone count fetched; None when not due or already fetching.
    pub async fn autoeq_update(&self, asked: bool, metered: bool) -> NetResult<Option<u32>> {
        let now = crate::db::now_ms();
        if !asked {
            if !self.autoeq_on() || metered || self.transport.network() != crate::transport::Network::Unmetered {
                return Ok(None);
            }
            let (stored, fetched) = {
                let c = self.core.db.lock();
                (autoeq::count(&c)?, autoeq::fetched_ms(&c)?)
            };
            if !autoeq::index_due(stored, fetched, *self.autoeq_failed_ms.lock(), now) {
                return Ok(None);
            }
        }
        if self.autoeq_fetching.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        let _fetching = Fetching(&self.autoeq_fetching);
        let markdown = autoeq::fetch_text(&*self.transport, autoeq::INDEX_URL.to_string()).await.inspect_err(|_| *self.autoeq_failed_ms.lock() = Some(now))?;
        let n = autoeq::store(&mut self.core.db.lock(), &markdown, now)?;
        alog::info(&format!("autoeq: index kept, {n} headphones"));
        Ok(Some(n))
    }

    /// `entry`'s preset text (parametric, else graphic). None when AutoEQ has neither, which hides the
    /// entry from now on; a failed request is an error.
    pub async fn autoeq_curve(&self, entry: AutoEqEntry) -> NetResult<Option<String>> {
        self.fetch_preset(entry, || true).await
    }

    /// The AutoEQ half of `output`'s arrival, after `Core::device_arrive`: with nothing chosen for it, the
    /// curve its name points at is offered, or applied for an existing automatic preference. The list
    /// is refreshed when due (`metered`: the network costs). An entry AutoEQ has
    /// no curve for gives way to the next best; a failed request offers the curve instead.
    pub async fn device_curve(&self, output: String, metered: bool) -> DeviceCurve {
        let Some(arrival) = self.core.output_arrival() else { return DeviceCurve::none() };
        self.device_curve_for(&arrival, &output, metered, |_| {}).await
    }

    /// Yes to an offer: `entry`'s curve becomes `output`'s sound, loaded now. When AutoEQ has no curve for
    /// it, the next best is offered. Errors when the request fails.
    pub async fn device_accept(&self, output: String, entry: AutoEqEntry) -> NetResult<DeviceCurve> {
        let Some(arrival) = self.core.output_arrival() else { return Ok(DeviceCurve::none()) };
        self.device_accept_for(&arrival, &output, entry, |_| {}).await
    }
}

/// A connection, distinct even when playback moves away and back to the same headphones.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutputArrival {
    name: Option<std::sync::Arc<str>>,
    pub id: u64,
}

impl OutputArrival {
    /// Before the engine reports its first output, the platform may already know the route.
    pub fn matches(&self, output: &str) -> bool {
        self.name.as_deref().is_none_or(|name| name == output)
    }
}

impl Core {
    /// Change the playing profile and load its sound before another arrival can save its edits.
    pub fn device_arrive_with<T>(&self, output: String, load: impl FnOnce(&OutputArrival, DeviceEffect) -> T) -> Option<T> {
        // A button can outlive its session, so even a new core must use a fresh number.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut state = self.output.lock();
        let current = state.as_mut()?;
        *current = OutputArrival { name: Some(output.as_str().into()), id: NEXT.fetch_add(1, Ordering::Relaxed) };
        Some(load(current, self.arrive_as(output, &Now::read(&self.session.settings))))
    }

    /// A closing session can still receive engine events and network replies. Its successor
    /// shares the settings and database, so no further arrival can take ownership here.
    pub fn close_output(&self) {
        self.output.lock().take();
    }

    pub fn output_arrival(&self) -> Option<OutputArrival> {
        self.output.lock().clone()
    }

    pub fn output_current(&self, arrival: &OutputArrival) -> bool {
        self.with_output(arrival, || ()).is_some()
    }

    /// Keep a profile change and the corresponding settings change together. Never wait for the
    /// network here. The next arrival reads those settings to save edits to the outgoing profile.
    pub fn with_current_output<T>(&self, f: impl FnOnce(&OutputArrival) -> T) -> Option<T> {
        self.output.lock().as_ref().map(f)
    }

    /// A response for the installed sound is already stale if the output has reported a
    /// change, even if the engine hasn't handled it yet and the name has come back.
    pub fn with_output<T>(&self, arrival: &OutputArrival, f: impl FnOnce() -> T) -> Option<T> {
        self.with_current_output(|current| (current == arrival && self.pending_outputs.load(Ordering::Acquire) == 0).then(f)).flatten()
    }

    /// Undo can still restore the outgoing profile before the engine saves its edits on
    /// departure. A second queued change can already be a new connection to that profile.
    pub fn undo_on_output(&self, arrival: &OutputArrival, undo: impl FnOnce()) {
        self.with_current_output(|current| {
            if current == arrival && self.pending_outputs.load(Ordering::Acquire) <= 1 {
                undo();
            }
        });
    }
}

/// Entries an arrival tries before giving up on AutoEQ having a curve for the device.
const CURVE_TRIES: usize = 3;

#[derive(Clone, Copy)]
enum Adoption {
    Automatic,
    Explicit { live: bool },
}

impl Client {
    fn autoeq_on(&self) -> bool {
        self.settings().in_effect(settings::StoredPrefs::autoeq_on)
    }

    async fn fetch_preset(&self, entry: AutoEqEntry, allowed: impl Fn() -> bool) -> NetResult<Option<String>> {
        let graphic = self.settings().prefs(|p| p.eq_mode == crate::settings::EqMode::Graphic);
        match autoeq::fetch_curve(&*self.transport, &entry, graphic, allowed).await? {
            autoeq::Curve::Cancelled => Ok(None),
            autoeq::Curve::Found(text) => Ok(Some(text)),
            autoeq::Curve::Missing => {
                alog::info(&format!("autoeq: no curve for {} ({})", entry.name, entry.path));
                autoeq::mark_missing(&self.core.db.lock(), &entry.path)?;
                Ok(None)
            }
        }
    }

    /// Hosts capture the arrival before scheduling the lookup. Load the sound while the profile
    /// still owns it, then report any notice only if the arrival is still current.
    pub async fn device_curve_for(&self, arrival: &OutputArrival, output: &str, metered: bool, load: impl Fn(&DeviceEffect)) -> DeviceCurve {
        if !self.autoeq_on() || headphones_name(output).is_none() || !self.current_output(arrival, output) {
            return DeviceCurve::none();
        }
        let step = self.core.curve_step(output, &Now::read(self.settings()));
        if step == CurveStep::None {
            return DeviceCurve::none();
        }
        // A failed refresh leaves the previous list usable. An output or setting may have changed
        // while the list was in flight.
        if let Err(e) = self.autoeq_update(false, metered).await {
            alog::info(&format!("autoeq list: {e}"));
        }
        if !self.autoeq_on() || !self.current_output(arrival, output) {
            return DeviceCurve::none();
        }
        let Some(mut entry) = self.next_curve(output) else { return DeviceCurve::none() };
        match self.core.curve_step(output, &Now::read(self.settings())) {
            CurveStep::None => return DeviceCurve::none(),
            CurveStep::Offer => return DeviceCurve::offer(output, entry),
            CurveStep::Apply => {}
        }
        for _ in 0..CURVE_TRIES {
            match self.adopt(arrival, output, entry.clone(), Adoption::Automatic, &load).await {
                Ok(Some(curve)) => return curve,
                Ok(None) => match self.next_curve(output) {
                    Some(next) => entry = next,
                    None => break,
                },
                Err(e) => {
                    // Asking later is better than silently doing nothing.
                    alog::info(&format!("autoeq for {output}: {e}"));
                    return DeviceCurve::offer(output, entry);
                }
            }
        }
        DeviceCurve::none()
    }

    pub async fn device_accept_for(&self, arrival: &OutputArrival, output: &str, entry: AutoEqEntry, load: impl Fn(&DeviceEffect)) -> NetResult<DeviceCurve> {
        Ok(match self.adopt(arrival, output, entry, Adoption::Explicit { live: true }, &load).await? {
            Some(curve) => curve,
            None => self.next_curve(output).map_or_else(DeviceCurve::none, |e| DeviceCurve::offer(output, e)),
        })
    }

    /// The best curve for `output` still listed (one AutoEQ had none for is no longer).
    fn next_curve(&self, output: &str) -> Option<AutoEqEntry> {
        self.core.autoeq_for_output(output.to_string(), 1).into_iter().next()
    }

    fn current_output(&self, arrival: &OutputArrival, output: &str) -> bool {
        arrival.matches(output) && self.core.output_current(arrival)
    }

    /// None means try the next entry. A superseded arrival ends the search without any effect.
    async fn adopt(&self, arrival: &OutputArrival, output: &str, entry: AutoEqEntry, how: Adoption, load: &impl Fn(&DeviceEffect)) -> NetResult<Option<DeviceCurve>> {
        if !self.current_output(arrival, output) {
            return Ok(Some(DeviceCurve::none()));
        }
        let name = entry.name.clone();
        // Unlike the manual preset browser, an arrival (including an old offer) must still be
        // allowed to fetch each file, including the fallback if the first format is missing.
        let response = self.fetch_preset(entry, || self.autoeq_on() && self.current_output(arrival, output)).await;
        self.core.with_output(arrival, || {
            let now = Now::read(self.settings());
            if !self.autoeq_on() || (matches!(how, Adoption::Automatic) && self.core.curve_step(output, &now) != CurveStep::Apply) {
                return Ok(Some(DeviceCurve::none()));
            }
            let Some(text) = response? else { return Ok(None) };
            let curve = self.core.adopt_as(output, &name, &text, how, now);
            Ok(curve.inspect(|c| load(&c.effect)).inspect_err(|e| alog::info(&format!("autoeq for {output}: {e:?}"))).ok())
        }).unwrap_or_else(|| Ok(Some(DeviceCurve::none())))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Music now plays to `output`: its own sound, or the one from before a device took over. Its AutoEQ
    /// curve is [`Client::device_curve`]'s, after this.
    pub fn device_arrive(&self, output: String) -> DeviceEffect {
        self.device_arrive_with(output, |_, effect| effect).unwrap_or_else(DeviceEffect::none)
    }

    /// Applies AutoEQ curve `name` (`preset` text) over the current sound, saves it as profile `name`
    /// bound to `output` and, if `live`, loads it. Errors when the preset has no filters.
    pub fn device_adopt(&self, output: String, name: String, preset: String, live: bool) -> Result<DeviceEffect, SoundError> {
        Ok(self.adopt_as(&output, &name, &preset, Adoption::Explicit { live }, Now::read(&self.session.settings))?.effect)
    }

    /// Undoes an auto-applied curve: unbinds, deletes the profile if `created` and unused, restores
    /// `before`, and stops offering this device curves.
    pub fn device_undo(&self, output: String, curve: String, created: bool, before: SoundSettings) -> DeviceEffect {
        let _change = self.session.settings.output_change();
        let unbind = || -> Result<(), CoreError> {
            self.profile_bind(output.clone(), None)?;
            if created && self.profiles()?.iter().any(|p| p.name == curve && p.outputs.is_empty()) {
                self.delete_sound_profile(&curve)?;
            }
            Ok(())
        };
        let _ = unbind();
        self.set_playing(None, Some(&before));
        let effect = DeviceEffect { refresh: true, apply: Some(before), ..DeviceEffect::none() };
        self.settle(&output, Step { quiet: Some(true), loose: LooseChange::Clear, effect })
    }

    /// A device list choice (curves go through `device_adopt`); `live` loads it now.
    pub fn device_assign(&self, output: String, choice: ChoiceKind, profile: String, live: bool) -> Result<DeviceEffect, SoundError> {
        let _change = self.session.settings.output_change();
        let step = self.assign_as(&output, choice, profile, live, &Now::read(&self.session.settings))?;
        Ok(self.settle(&output, step))
    }

    /// Forgets a device's binding and its "never ask" mark.
    pub fn device_forget(&self, output: String) -> DeviceEffect {
        let _ = self.profile_bind(output.clone(), None);
        let effect = DeviceEffect { refresh: true, ..DeviceEffect::none() };
        self.settle(&output, Step { quiet: Some(false), loose: LooseChange::Keep, effect })
    }

    /// Devices never offered a curve.
    pub fn device_quiet(&self) -> Vec<String> {
        self.quiet_list()
    }

    pub fn profiles(&self) -> Result<Vec<SoundProfile>, CoreError> {
        Ok(settings_store::read_sound_profiles(&self.db.lock())?)
    }

    pub fn profile_delete(&self, name: String) -> Result<(), CoreError> {
        let _change = self.session.settings.output_change();
        self.delete_sound_profile(&name)
    }

    /// Saves `sound` as profile `name` (trimmed), keeping an existing profile's devices.
    pub fn profile_save_sound(&self, name: String, sound: SoundSettings) -> Result<(), SoundError> {
        Ok(self.put_sound(name.trim(), &sound)?)
    }

    /// AutoEQ curves matching the output's device name, best first; empty for speaker or placeholder names.
    pub fn autoeq_for_output(&self, output: String, limit: u32) -> Vec<AutoEqEntry> {
        let Some(name) = headphones_name(&output) else { return Vec::new() };
        self.autoeq_for_device(name.to_string(), limit).unwrap_or_default()
    }

    /// The AutoEQ browser search.
    pub fn autoeq_browse(&self, query: String) -> AutoEqFound {
        let too_short = autoeq_too_short(&query);
        AutoEqFound { too_short, hits: self.autoeq_find(query) }
    }
}

impl Core {
    pub fn profile_save(&self, profile: SoundProfile) -> Result<(), CoreError> {
        Ok(settings_store::write_sound_profile(&self.db.lock(), &profile)?)
    }

    /// Read just the selected sound, without loading every other profile's filters.
    pub fn profile_sound(&self, name: &str) -> Result<Option<SoundSettings>, CoreError> {
        Ok(self.db.lock().query_row("SELECT sound FROM profiles WHERE name=?1", [name], |r| db::unpack(r, 0)).optional()?)
    }

    fn put_sound(&self, name: &str, sound: &SoundSettings) -> rusqlite::Result<()> {
        self.db.lock().execute(
            "INSERT INTO profiles(name, sound) VALUES(?1, ?2) ON CONFLICT(name) DO UPDATE SET sound=excluded.sound",
            params![name, db::pack(sound)?],
        )?;
        Ok(())
    }

    /// Binds `output` to profile `name` only (None: unbinds it).
    pub(crate) fn profile_bind(&self, output: String, name: Option<String>) -> Result<(), CoreError> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        let rows: Vec<(String, String)> = {
            let mut st = tx.prepare("SELECT name, outputs FROM profiles")?;
            let r = db::decoded(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?, "sound profiles")?;
            r
        };
        for (profile, outputs) in rows {
            let mut list: Vec<&str> = outputs.lines().filter(|l| !l.is_empty() && *l != output).collect();
            if name.as_deref() == Some(profile.as_str()) {
                list.push(&output);
            }
            let joined = list.join("\n");
            if joined != outputs {
                tx.execute("UPDATE profiles SET outputs=?1 WHERE name=?2", params![joined, profile])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The profile bound to `output`, if any.
    pub(crate) fn profile_for_output(&self, output: String) -> Result<Option<SoundProfile>, CoreError> {
        Ok(self.profiles()?.into_iter().find(|p| p.outputs.contains(&output)))
    }

    /// Up to 40 AutoEQ hits; none for queries under two characters.
    pub(crate) fn autoeq_find(&self, query: String) -> Vec<AutoEqEntry> {
        if autoeq_too_short(&query) {
            return Vec::new();
        }
        self.autoeq_search(query, 40).unwrap_or_default()
    }

    /// What `output`'s arrival plans: its bound profile, and the AutoEQ step.
    fn arrival_plan(&self, output: &str, bound: bool, now: &Now) -> device::ArrivalPlan {
        let quiet = self.quiet_list().iter().any(|o| o == output);
        device::on_arrival(Arrival { bound, per_output: now.per_output, speaker: output == SPEAKER, quiet, auto_apply: now.auto_apply })
    }

    /// The AutoEQ step of `output`'s arrival.
    fn curve_step(&self, output: &str, now: &Now) -> CurveStep {
        let bound = self.profile_for_output(output.to_string()).ok().flatten().is_some();
        self.arrival_plan(output, bound, now).curve
    }

    /// The profile for `output`: the one bound to it, or one a plugin picks instead (or none).
    fn profile_decided(&self, output: &str) -> Option<SoundProfile> {
        let profiles = self.profiles().ok()?;
        let bound = profiles.iter().position(|p| p.outputs.iter().any(|o| o == output));
        if let Some(d) = self.session.deciders() {
            let nori = bound.map_or("", |i| profiles[i].name.as_str());
            let fits = |name: &str| name.is_empty() || profiles.iter().any(|p| p.name == name);
            if let Some(name) = d.sound_profile(nori_player::outputs::parts(output).0, output, nori, &fits) {
                return profiles.into_iter().find(|p| p.name == name);
            }
        }
        profiles.into_iter().nth(bound?)
    }

    fn arrive_as(&self, output: String, now: &Now) -> DeviceEffect {
        let _change = self.session.settings.output_change();
        self.keep_edits(now);
        let bound = self.profile_decided(&output);
        alog::info(&format!("device sound: {output} -> {}", bound.as_ref().map_or("nothing chosen", |p| p.name.as_str())));
        let loose = self.loose();
        let plan = self.arrival_plan(&output, bound.is_some(), now);
        let mut step = Step::none();
        let mut playing = None;
        if plan.load_bound {
            if let Some(SoundProfile { name, sound, .. }) = bound {
                (step.effect.apply, step.loose) = loaded(sound, &now.sound, now.per_output, loose.is_some());
                playing = Some(name);
            }
        }
        if plan.restore {
            if let Some(sound) = loose {
                step.loose = LooseChange::Clear;
                step.effect.apply = Some(sound);
            }
        }
        self.set_playing(playing.as_deref(), step.effect.apply.as_ref());
        self.settle(&output, step)
    }

    fn adopt_as(&self, output: &str, name: &str, preset: &str, how: Adoption, now: Now) -> Result<DeviceCurve, SoundError> {
        let sound = settings::import(now.sound.clone(), preset)?;
        let _change = self.session.settings.output_change();
        let live = match how {
            Adoption::Automatic => true,
            Adoption::Explicit { live } => live,
        };
        if live {
            self.keep_edits(&now);
        }
        let (name, created) = self.save_curve(name, &sound, how)?;
        self.profile_bind(output.to_string(), Some(name.clone()))?;
        let (apply, loose) = if live { loaded(sound, &now.sound, now.per_output, self.loose().is_some()) } else { (None, LooseChange::Keep) };
        if live {
            self.set_playing(Some(&name), apply.as_ref());
            alog::info(&format!("device sound: applied AutoEQ {name} to {output}"));
        }
        let effect = DeviceEffect { refresh: true, apply, arrive: false, created };
        let notice = match how {
            Adoption::Automatic => Some(CurveNotice::Applied { output: output.to_string(), curve: name, before: now.sound, created }),
            Adoption::Explicit { .. } => None,
        };
        Ok(DeviceCurve { effect: self.settle(output, Step { quiet: Some(false), loose, effect }), notice })
    }

    fn assign_as(&self, output: &str, choice: ChoiceKind, profile: String, live: bool, now: &Now) -> Result<Step, SoundError> {
        let name = match choice {
            ChoiceKind::Automatic | ChoiceKind::Quiet => {
                let _ = self.profile_bind(output.to_string(), None);
                let effect = DeviceEffect { refresh: true, arrive: live, ..DeviceEffect::none() };
                return Ok(Step { quiet: Some(choice == ChoiceKind::Quiet), loose: LooseChange::Keep, effect });
            }
            // Created on first use: the current sound with the equalizer off, or the chain bypassed.
            ChoiceKind::Flat | ChoiceKind::Bypass => {
                let flat = choice == ChoiceKind::Flat;
                let (name, sound) = if flat { (FLAT, SoundSettings { eq_enabled: false, ..now.sound.clone() }) } else { (BYPASS, SoundSettings { bypass: true, ..now.sound.clone() }) };
                if self.profile_sound(name)?.is_none() {
                    self.profile_save(SoundProfile { name: name.to_string(), sound, outputs: Vec::new() })?;
                }
                name.to_string()
            }
            ChoiceKind::Profile => profile,
        };
        self.profile_bind(output.to_string(), Some(name.clone()))?;
        let mut step = Step { quiet: Some(false), loose: LooseChange::Keep, effect: DeviceEffect { refresh: true, ..DeviceEffect::none() } };
        if live {
            if let Some(sound) = self.profile_sound(&name)? {
                self.keep_edits(now);
                (step.effect.apply, step.loose) = loaded(sound, &now.sound, now.per_output, self.loose().is_some());
                self.set_playing(Some(&name), step.effect.apply.as_ref());
            }
        }
        Ok(step)
    }

    /// Stores the step's quiet mark and saved sound; returns the platform's effect.
    fn settle(&self, output: &str, step: Step) -> DeviceEffect {
        if let Some(on) = step.quiet {
            self.set_quiet(output, on);
        }
        self.set_loose(step.loose);
        step.effect
    }

    // Called with output_change held. A new profile with the same name must not inherit
    // live edits. Keep the unbound sound until the next output change.
    fn delete_sound_profile(&self, name: &str) -> Result<(), CoreError> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM profiles WHERE name=?1", [name])?;
        tx.execute("DELETE FROM app_kv WHERE key=?1 AND value=?2", [PLAYING, name])?;
        tx.commit()?;
        Ok(())
    }

    fn playing(&self) -> Option<String> {
        let c = self.db.lock();
        c.query_row("SELECT value FROM app_kv WHERE key=?1", [PLAYING], |r| r.get(0)).optional().ok().flatten()
    }

    fn set_kv<T: rusqlite::ToSql + ?Sized>(&self, key: &str, value: Option<&T>) {
        let c = self.db.lock();
        let done = match value {
            Some(v) => c.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", params![key, v]),
            None => c.execute("DELETE FROM app_kv WHERE key=?1", [key]),
        };
        if let Err(e) = done {
            alog::info(&format!("device sound: could not keep {key}: {e}"));
        }
    }

    fn record<T: serde::de::DeserializeOwned>(&self, key: &str) -> rusqlite::Result<Option<T>> {
        self.db.lock().query_row("SELECT value FROM app_kv WHERE key=?1", [key], |r| db::unpack(r, 0)).optional()
    }

    fn loose(&self) -> Option<SoundSettings> {
        self.record(LOOSE).ok().flatten()
    }

    fn set_loose(&self, change: LooseChange) {
        match change {
            LooseChange::Keep => {}
            LooseChange::Store(sound) => {
                // A saved sound, even one this version cannot read, must survive another device.
                let saved = db::pack(&sound).and_then(|bytes| self.db.lock().execute("INSERT OR IGNORE INTO app_kv(key, value) VALUES(?1, ?2)", params![LOOSE, bytes]));
                if let Err(e) = saved {
                    alog::info(&format!("device sound: could not keep {LOOSE}: {e}"));
                }
            }
            LooseChange::Clear => self.set_kv(LOOSE, None::<&str>),
        }
    }

    /// Saves the sound playing into the profile it was loaded from, so edits made on a device stay its
    /// own; called before another sound replaces it, and on the first arrival after the app starts.
    fn keep_edits(&self, now: &Now) {
        let Some(name) = self.playing().filter(|_| now.per_output) else { return };
        let Ok(Some(saved)) = self.profile_sound(&name) else { return };
        if saved != now.sound {
            if let Err(e) = self.put_sound(&name, &now.sound) {
                alog::info(&format!("device sound: could not keep the edits to {name}: {e}"));
            }
        }
    }

    fn set_playing(&self, profile: Option<&str>, sound: Option<&SoundSettings>) {
        self.session.settings.loading_sound(sound);
        self.set_kv(PLAYING, profile);
    }

    fn quiet_list(&self) -> Vec<String> {
        self.record(QUIET).ok().flatten().unwrap_or_default()
    }

    fn set_quiet(&self, output: &str, on: bool) {
        let Ok(current) = self.record::<Vec<String>>(QUIET) else { return };
        let mut list = current.unwrap_or_default();
        let had = list.iter().any(|o| o == output);
        if had == on {
            return;
        }
        if on {
            list.push(output.to_string());
        } else {
            list.retain(|o| o != output);
        }
        match db::pack(&list) {
            Ok(bytes) => self.set_kv(QUIET, Some(&bytes)),
            Err(e) => alog::info(&format!("device sound: could not keep {QUIET}: {e}")),
        }
    }

    /// Returns the saved name and whether Undo may remove it. Only an explicit choice
    /// can replace a different sound. An automatic match can reuse an identical one.
    fn save_curve(&self, model: &str, sound: &SoundSettings, how: Adoption) -> Result<(String, bool), CoreError> {
        let packed = db::pack(sound)?;
        let c = self.db.lock();
        let mut name = model.to_string();
        let mut suffix = 2;
        loop {
            let created = c.execute("INSERT INTO profiles(name, sound) VALUES(?1, ?2) ON CONFLICT(name) DO NOTHING", params![name, packed])?;
            if created == 1 {
                return Ok((name, true));
            }
            if let Adoption::Explicit { .. } = how {
                c.execute("UPDATE profiles SET sound=?2 WHERE name=?1", params![name, packed])?;
                return Ok((name, false));
            }
            if c.query_row("SELECT sound=?2 FROM profiles WHERE name=?1", params![name, packed], |r| r.get(0))? {
                return Ok((name, false));
            }
            name = format!("{model} ({suffix})");
            suffix += 1;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::StoredPrefs;

    fn sound() -> SoundSettings {
        SoundSettings { eq_mode: settings::EqMode::Parametric, ..StoredPrefs::default().sound() }
    }

    fn now(sound: SoundSettings) -> Now {
        Now { sound, per_output: true, auto_apply: false }
    }

    const PRESET: &str = "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n";

    fn core() -> std::sync::Arc<Core> {
        Core::new(String::new(), "t".into(), Default::default()).unwrap()
    }

    #[test]
    fn device_arrival() {
        let c = core();
        let warm = SoundSettings { mono: true, ..sound() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec!["USB: K3".into()] }).unwrap();
        let playing = SoundSettings { balance: 0.5, ..sound() };
        let a = c.arrive_as("USB: K3".into(), &now(playing.clone()));
        assert_eq!(a.apply, Some(warm.clone()));
        assert_eq!(c.loose(), Some(playing.clone()));
        assert_eq!(c.curve_step("USB: K3", &now(sound())), CurveStep::None);
        // An already saved sound is not overwritten.
        c.arrive_as("USB: K3".into(), &now(sound()));
        assert_eq!(c.loose(), Some(playing.clone()));
        let off = Now { per_output: false, ..now(playing) };
        assert_eq!(c.arrive_as("USB: K3".into(), &off).apply, None);

        // Unbound device restores saved sound.
        let c = core();
        let kept = SoundSettings { mono: true, ..sound() };
        c.set_loose(LooseChange::Store(kept.clone()));
        let a = c.arrive_as(SPEAKER.into(), &now(sound()));
        assert_eq!(a.apply, Some(kept));
        assert_eq!(c.loose(), None);
        assert_eq!(c.curve_step(SPEAKER, &now(sound())), CurveStep::None);
        c.set_kv(LOOSE, Some("garbage"));
        let a = c.arrive_as(SPEAKER.into(), &now(sound()));
        assert_eq!((a.apply, c.loose()), (None, None));
        c.set_loose(LooseChange::Store(sound()));
        assert_eq!(c.db.lock().query_row("SELECT value FROM app_kv WHERE key=?1", [LOOSE], |r| r.get::<_, String>(0)).unwrap(), "garbage");
        assert_eq!(c.arrive_as("Bluetooth: Buds".into(), &now(sound())), DeviceEffect::none());
        assert_eq!(c.curve_step("Bluetooth: Buds", &now(sound())), CurveStep::Offer);

        // Quiet device is not offered a curve.
        let c = core();
        c.set_quiet("Bluetooth: Buds", true);
        c.set_quiet("Bluetooth: Buds", true);
        assert_eq!(c.device_quiet(), ["Bluetooth: Buds"]);
        assert_eq!(c.curve_step("Bluetooth: Buds", &now(sound())), CurveStep::None);
        c.device_forget("Bluetooth: Buds".into());
        assert!(c.device_quiet().is_empty());
        assert_eq!(c.curve_step("Bluetooth: Buds", &now(sound())), CurveStep::Offer);
    }

    #[test]
    fn a_device_arriving_keeps_leveling_and_crossfade() {
        use crate::settings::{GainMode, StoredPrefs};
        // Profiles and the kept sound saved while leveling was on and crossfade at 6 s.
        let old = r#"{"mono":true,"replayGain":3,"crossfadeSec":6}"#;
        let dir = nori_testdir::TempDir::new("device-profiles");
        let path = dir.join("nori.db").display().to_string();
        {
            let db = db::open_app(&path).unwrap();
            db.execute_batch("DROP TABLE profiles; CREATE TABLE profiles(name TEXT PRIMARY KEY, json TEXT NOT NULL, outputs TEXT NOT NULL DEFAULT '') WITHOUT ROWID").unwrap();
            db.execute("INSERT INTO profiles VALUES('Warm', ?1, 'USB: K3')", [old]).unwrap();
            db.execute("INSERT INTO app_kv VALUES(?1, ?2), (?3, ?4)", [LOOSE, old, QUIET, r#"["Bluetooth: Buds"]"#]).unwrap();
        }
        // Opening the core first must also convert the sound kept for an unbound device.
        let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        assert_eq!(c.device_quiet(), ["Bluetooth: Buds"]);
        assert!(c.loose().unwrap().mono);
        assert!(c.profiles().unwrap()[0].sound.mono);
        let settings = &c.session.settings;
        settings.open(&path).unwrap();
        settings.put(StoredPrefs { replay_gain: GainMode::Off, crossfade_sec: 0, ..settings.current().unwrap() });
        for output in ["USB: K3", SPEAKER] {
            let sound = c.device_arrive(output.into()).apply.unwrap();
            settings.put(settings.current().unwrap().with_sound(sound));
            let p = settings.current().unwrap();
            assert_eq!((p.replay_gain, p.crossfade_sec, p.mono), (GainMode::Off, 0, true), "{output}");
        }
    }

    fn arrive(c: &Core, output: &str) -> SoundSettings {
        let settings = &c.session.settings;
        if let Some(sound) = c.device_arrive(output.into()).apply {
            settings.put(settings.current().unwrap().with_sound(sound));
        }
        settings.prefs(StoredPrefs::sound)
    }

    #[test]
    fn a_late_autoeq_curve_cannot_take_over_the_next_output() {
        use crate::client::tests::{block, client};
        const BUDS: &str = "Bluetooth: WH-1000XM6";
        let index = "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n";
        for (automatic, reconnect) in [(true, false), (true, true), (false, false)] {
            let (client, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
            let c = &client.core;
            let settings = client.settings();
            let prefs = settings.open("").unwrap();
            settings.put(StoredPrefs { profile_per_output: true, auto_eq_enabled: true, auto_eq_auto: automatic, ..prefs });
            autoeq::store(&mut c.db.lock(), index, crate::db::now_ms()).unwrap();
            let speakers = SoundSettings { mono: true, ..sound() };
            c.profile_save(SoundProfile { name: "Room".into(), sound: speakers.clone(), outputs: vec![SPEAKER.into()] }).unwrap();
            let original = arrive(c, BUDS);
            *fake.held.lock() = true;
            let mut request = std::pin::pin!(async {
                let d = client.device_curve(BUDS.into(), false).await;
                match d.notice {
                    Some(CurveNotice::Offer { output, entry }) => client.device_accept(output, entry).await.unwrap(),
                    _ => d,
                }
            });
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(std::future::Future::poll(request.as_mut(), &mut cx).is_pending());
            assert_eq!(fake.asked().len(), 1);
            assert_eq!(arrive(c, SPEAKER), speakers);
            if reconnect {
                assert_eq!(arrive(c, BUDS), original);
            }
            let kept = || (c.profiles().unwrap(), c.playing(), c.loose(), c.device_quiet());
            let before = kept();
            fake.answer(PRESET);
            fake.release();
            assert_eq!(block(request), DeviceCurve::none(), "automatic {automatic}, reconnect {reconnect}");
            assert_eq!(kept(), before);

            if !reconnect {
                settings.put(StoredPrefs { balance: 0.5, ..settings.current().unwrap() });
                let edited = settings.prefs(StoredPrefs::sound);
                assert_eq!(arrive(c, BUDS), original);
                assert_eq!(arrive(c, SPEAKER), edited);
            }
        }
    }

    #[test]
    fn edits_on_a_device_go_into_its_profile() {
        for per_output in [true, false] {
            let c = core();
            let settings = &c.session.settings;
            settings.open("").unwrap();
            settings.put(StoredPrefs { profile_per_output: per_output, ..settings.current().unwrap() });
            let warm = SoundSettings { mono: true, ..sound() };
            c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec!["USB: K3".into()] }).unwrap();
            arrive(&c, "USB: K3");
            settings.put(StoredPrefs { balance: 0.5, ..settings.current().unwrap() });
            let edited = settings.current().unwrap().sound();
            // The app starting again on the same device, then music moving away and back.
            for output in ["USB: K3", SPEAKER] {
                arrive(&c, output);
            }
            let kept = c.profile_for_output("USB: K3".into()).unwrap().unwrap().sound;
            assert_eq!(kept == edited, per_output, "per output {per_output}");
            if per_output {
                assert_eq!(arrive(&c, "USB: K3"), edited);
            }
        }
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn a_backup_keeps_headphone_edits_with_their_profile() {
        const HEADPHONES: &str = "Bluetooth: Buds";
        let dir = nori_testdir::TempDir::new("profile-backup");
        let path = dir.join("nori.db").display().to_string();
        let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let settings = &c.session.settings;
        let initial = settings.open(&path).unwrap();
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), std::sync::Arc::new(nori_plugins::testing::Quiet));
        settings.put(StoredPrefs { profile_per_output: true, eq_enabled: true, eq_preamp_db: Some(-1.0), ..initial });
        let speaker = arrive(&c, SPEAKER);
        let warm = SoundSettings { eq_preamp_db: Some(-4.0), ..speaker.clone() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec![HEADPHONES.into()] }).unwrap();

        // Android can start a backup after deviceArrive returns and before DeviceSound.perform.
        let switch = |output: &str, before: &SoundSettings, headphones: &SoundSettings| {
            let incoming = c.device_arrive(output.into()).apply.unwrap();
            assert_eq!(&settings.prefs(StoredPrefs::sound), before);
            let during = settings.backed_up_profiles().unwrap();
            assert_eq!(crate::settings::load(&during.values).sound(), speaker);
            assert_eq!(&during.sound_profiles[0].sound, headphones);
            settings.put(settings.current().unwrap().with_sound(incoming));
        };
        switch(HEADPHONES, &speaker, &warm);
        assert_eq!(settings.prefs(StoredPrefs::sound), warm);
        settings.edit_level(settings::EqLevel::Preamp, -2.0).unwrap();
        let edited = SoundSettings { eq_preamp_db: Some(-2.0), ..warm };

        // No output change has saved the edit to Warm yet.
        let file = crate::backup::make(settings, &plugins, "pw").unwrap();
        assert_eq!(settings.prefs(StoredPrefs::sound), edited);
        nori_tasks::block_on(crate::backup::restore(settings, &plugins, &file, "pw")).unwrap();
        assert_eq!(arrive(&c, SPEAKER), speaker);
        assert_eq!(arrive(&c, HEADPHONES), edited);
        switch(SPEAKER, &edited, &edited);
        assert_eq!(settings.prefs(StoredPrefs::sound), speaker);

        // Deleting Warm while it plays must leave the speaker fallback in the backup.
        assert_eq!(arrive(&c, HEADPHONES), edited);
        c.profile_delete("Warm".into()).unwrap();
        let file = crate::backup::make(settings, &plugins, "pw").unwrap();
        assert_eq!(settings.prefs(StoredPrefs::sound), edited);
        assert_eq!(arrive(&c, SPEAKER), speaker);
        nori_tasks::block_on(crate::backup::restore(settings, &plugins, &file, "pw")).unwrap();
        assert!(c.profiles().unwrap().is_empty());
        assert_eq!(arrive(&c, SPEAKER), speaker);
    }

    #[test]
    fn a_backup_keeps_sound_edits_after_a_canceled_undo() {
        let dir = nori_testdir::TempDir::new("profile-undo-backup");
        let path = dir.join("nori.db").display().to_string();
        let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let settings = &c.session.settings;
        let initial = settings.open(&path).unwrap();
        settings.put(StoredPrefs { eq_mode: settings::EqMode::Parametric, eq_preamp_db: Some(-1.0), ..initial });
        let applied = c.adopt_as("Bluetooth: Buds", "Buds", PRESET, Adoption::Automatic, Now::read(settings)).unwrap();
        settings.put(settings.current().unwrap().with_sound(applied.effect.apply.unwrap()));
        let Some(CurveNotice::Applied { output, curve, created, before }) = applied.notice else { panic!("expected automatic AutoEQ") };

        // Android can cancel the refresh before it applies Undo's sound.
        c.device_undo(output, curve, created, before);
        assert_eq!(settings.prefs(|p| p.eq_preamp_db), Some(-6.2));
        let backed = || crate::settings::load(&settings.backed_up_profiles().unwrap().values);
        settings.update(|p| p.crossfade_sec = 4).unwrap();
        let during = backed();
        assert_eq!((during.crossfade_sec, during.eq_preamp_db), (4, Some(-1.0)), "crossfade leaves Undo pending");
        settings.edit_level(settings::EqLevel::Preamp, -2.0).unwrap();
        assert_eq!(backed().eq_preamp_db, Some(-2.0));
    }

    #[test]
    fn restoring_keeps_edits_to_a_playing_profile_missing_from_the_backup() {
        const HEADPHONES: &str = "Bluetooth: Buds";
        let dir = nori_testdir::TempDir::new("profile-restore-local");
        let path = dir.join("nori.db").display().to_string();
        let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let settings = &c.session.settings;
        settings.put(StoredPrefs { profile_per_output: true, ..settings.open(&path).unwrap() });
        let speaker = arrive(&c, SPEAKER);
        let backup = settings.backed_up_profiles().unwrap();

        let warm = SoundSettings { eq_enabled: true, eq_preamp_db: Some(-4.0), ..speaker.clone() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec![HEADPHONES.into()] }).unwrap();
        assert_eq!(arrive(&c, HEADPHONES), warm);
        settings.edit_level(settings::EqLevel::Preamp, -2.0).unwrap();
        settings.restore(crate::settings::load(&backup.values), &backup.sound_profiles, |_| Vec::new()).unwrap();
        assert_eq!(arrive(&c, SPEAKER), speaker);
        assert_eq!(arrive(&c, HEADPHONES), SoundSettings { eq_preamp_db: Some(-2.0), ..warm });
    }

    #[test]
    fn restore_does_not_save_edits_into_a_pending_or_recreated_profile() {
        const HEADPHONES: &str = "Bluetooth: Buds";
        let dir = nori_testdir::TempDir::new("profile-restore-ownership");
        let path = dir.join("nori.db").display().to_string();
        let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let settings = &c.session.settings;
        settings.put(StoredPrefs { profile_per_output: true, ..settings.open(&path).unwrap() });
        let speaker = arrive(&c, SPEAKER);
        let backup = settings.backed_up_profiles().unwrap();
        let restore = || settings.restore(crate::settings::load(&backup.values), &backup.sound_profiles, |_| Vec::new()).unwrap();

        let warm = SoundSettings { eq_enabled: true, eq_preamp_db: Some(-4.0), ..speaker.clone() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec![HEADPHONES.into()] }).unwrap();
        // Android has received the device step but hasn't applied it yet.
        assert_eq!(c.device_arrive(HEADPHONES.into()).apply, Some(warm.clone()));
        restore();
        assert_eq!(arrive(&c, HEADPHONES), warm);

        c.profile_delete("Warm".into()).unwrap();
        c.profile_save_sound("Warm".into(), warm.clone()).unwrap();
        settings.edit_level(settings::EqLevel::Preamp, -2.0).unwrap();
        let during = settings.backed_up_profiles().unwrap();
        assert_eq!(crate::settings::load(&during.values).sound(), speaker);
        assert_eq!(during.sound_profiles[0].sound, warm);
        restore();
        assert_eq!(arrive(&c, SPEAKER), speaker);
        assert_eq!(c.profiles().unwrap()[0].sound, warm);
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn restoring_a_backup_does_not_edit_the_playing_profile() {
        const HEADPHONES: &str = "Bluetooth: Buds";
        let dir = nori_testdir::TempDir::new("profile-restore");
        let path = dir.join("nori.db").display().to_string();
        let open = || {
            let c = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
            c.session.settings.open(&path).unwrap();
            c
        };
        let c = open();
        let settings = &c.session.settings;
        let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), std::sync::Arc::new(nori_plugins::testing::Quiet));
        settings.put(StoredPrefs { profile_per_output: true, ..settings.current().unwrap() });
        let neutral = arrive(&c, SPEAKER);
        let warm = SoundSettings { eq_enabled: true, eq_preamp_db: Some(-4.0), ..neutral.clone() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: vec![HEADPHONES.into()] }).unwrap();
        let file = crate::backup::make(settings, &plugins, "pw").unwrap();

        // The speaker sound saved when the headphones take over differs from the backup's.
        settings.put(StoredPrefs { balance: 0.5, ..settings.current().unwrap() });
        assert_eq!(arrive(&c, HEADPHONES), warm);
        settings.edit_level(settings::EqLevel::Preamp, -3.0).unwrap();
        nori_tasks::block_on(crate::backup::restore(settings, &plugins, &file, "pw")).unwrap();
        assert_eq!(settings.prefs(StoredPrefs::sound), neutral);
        settings.writer.flush();
        drop((plugins, c));

        let c = open();
        assert_eq!(arrive(&c, HEADPHONES), warm);
        c.session.settings.edit_level(settings::EqLevel::Preamp, -2.0).unwrap();
        assert_eq!(arrive(&c, SPEAKER), neutral);
        assert_eq!(arrive(&c, HEADPHONES), SoundSettings { eq_preamp_db: Some(-2.0), ..warm });
    }

    #[test]
    fn a_plugin_picks_a_profile_that_exists() {
        use crate::autofill::tests::Naming;
        let c = core();
        let warm = SoundSettings { mono: true, ..sound() };
        c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: Vec::new() }).unwrap();
        c.session.use_deciders(Some(std::sync::Arc::new(Naming(vec!["Warm".into()]))));
        assert_eq!(c.arrive_as("USB: K3".into(), &now(sound())).apply, Some(warm.clone()), "bound to nothing, the plugin's");
        let (gone, alone) = (core(), core());
        for c in [&gone, &alone] {
            c.profile_save(SoundProfile { name: "Warm".into(), sound: warm.clone(), outputs: Vec::new() }).unwrap();
        }
        gone.session.use_deciders(Some(std::sync::Arc::new(Naming(vec!["Gone".into()]))));
        assert_eq!(gone.arrive_as("USB: K4".into(), &now(sound())), alone.arrive_as("USB: K4".into(), &now(sound())), "no such profile: nori's");
    }

    #[test]
    fn adopt_and_undo() {
        let c = core();
        c.set_quiet("Bluetooth: X", true);
        let playing = SoundSettings { balance: 0.5, ..sound() };
        let e = c.adopt_as("Bluetooth: X", "Sony", PRESET, Adoption::Explicit { live: true }, now(playing.clone())).unwrap().effect;
        assert!(e.created);
        assert!(e.refresh);
        assert!(c.device_quiet().is_empty());
        let applied = e.apply.unwrap();
        assert!(applied.eq_enabled);
        assert_eq!(applied.eq_preamp_db, Some(-6.2));
        assert_eq!(applied.balance, 0.5, "over the current sound");
        assert_eq!(c.loose(), Some(playing.clone()));
        assert_eq!(c.profile_for_output("Bluetooth: X".into()).unwrap().unwrap().name, "Sony");
        // The same curve for another device reuses the profile.
        let again = c.device_adopt("USB: Y".into(), "Sony".into(), PRESET.into(), false).unwrap();
        assert!(!again.created);
        assert_eq!(again.apply, None);
        let p = c.profiles().unwrap().into_iter().find(|p| p.name == "Sony").unwrap();
        assert_eq!(p.outputs, ["Bluetooth: X", "USB: Y"]);
        let err = c.device_adopt("x".into(), "Empty".into(), "nothing".into(), true).unwrap_err();
        assert!(matches!(err, SoundError::NoFilters));

        // Undo restores everything.
        let c = core();
        let before = SoundSettings { mono: true, ..sound() };
        let d = c.adopt_as("Bluetooth: X", "Sony", PRESET, Adoption::Automatic, now(before.clone())).unwrap();
        let e = c.device_undo("Bluetooth: X".into(), "Sony".into(), d.effect.created, before.clone());
        assert_eq!(e, DeviceEffect { refresh: true, apply: Some(before), arrive: false, created: false });
        assert!(c.profiles().unwrap().is_empty());
        assert_eq!(c.device_quiet(), ["Bluetooth: X"]);
        assert_eq!(c.loose(), None);

        // An identical profile can be reused. Undo must leave it saved even with no other devices.
        c.profile_save_sound("Sony".into(), settings::import(sound(), PRESET).unwrap()).unwrap();
        let d = c.adopt_as("Bluetooth: X", "Sony", PRESET, Adoption::Automatic, now(sound())).unwrap();
        assert!(!d.effect.created);
        c.device_undo("Bluetooth: X".into(), "Sony".into(), d.effect.created, sound());
        assert_eq!(c.profiles().unwrap().len(), 1);

        // Forget leaves the customized profile and its other devices behind. Reconnecting
        // with automatic AutoEQ must leave them intact, even before Undo.
        use crate::client::tests::{block, client};
        const BUDS: &str = "Bluetooth: WH-1000XM6";
        const MODEL: &str = "Sony WH-1000XM6";
        let (client, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
        let c = &client.core;
        let settings = client.settings();
        settings.open("").unwrap();
        settings.put(StoredPrefs { profile_per_output: true, auto_eq_enabled: true, auto_eq_auto: true, ..settings.current().unwrap() });
        let index = "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n";
        autoeq::store(&mut c.db.lock(), index, crate::db::now_ms()).unwrap();
        let custom = SoundSettings { mono: true, ..sound() };
        c.profile_save(SoundProfile { name: MODEL.into(), sound: custom.clone(), outputs: vec![BUDS.into(), "USB: Y".into()] }).unwrap();
        c.profile_save_sound(format!("{MODEL} (2)"), sound()).unwrap();
        c.device_forget(BUDS.into());
        let kept = c.profiles().unwrap();
        let playing = settings.current().unwrap().sound();
        assert!(c.device_arrive(BUDS.into()).apply.is_none());
        fake.answer(PRESET);
        let d = block(client.device_curve(BUDS.into(), false));
        let Some(CurveNotice::Applied { output, curve, before, created }) = d.notice else { panic!("expected automatic AutoEQ") };
        let bound = c.profile_for_output(BUDS.into()).unwrap().unwrap();
        assert_eq!(c.profile_for_output("USB: Y".into()).unwrap().unwrap(), kept[0]);
        assert!(created && d.effect.created);
        assert_eq!(curve, format!("{MODEL} (3)"));
        assert_eq!(bound.name, curve);
        assert_eq!(c.playing().as_ref(), Some(&curve));
        assert_eq!(bound.outputs, [BUDS]);
        assert_eq!(Some(bound.sound), d.effect.apply);
        let undo = c.device_undo(output, curve, created, before);
        assert_eq!(c.profiles().unwrap(), kept);
        assert_eq!(undo.apply, Some(playing));
        assert_eq!(c.device_quiet(), [BUDS]);

        // Explicitly accepting the curve still replaces the named profile.
        fake.answer(PRESET);
        let d = block(client.device_accept(BUDS.into(), client.next_curve(BUDS).unwrap())).unwrap();
        assert!(!d.effect.created);
        let replaced = c.profile_for_output(BUDS.into()).unwrap().unwrap();
        assert_eq!(replaced.name, MODEL);
        assert_eq!(replaced.outputs, ["USB: Y", BUDS]);
        assert_eq!(Some(&replaced.sound), d.effect.apply.as_ref());
        assert_ne!(replaced.sound, kept[0].sound);
    }

    #[test]
    fn device_lists() {
        let c = core();
        c.set_loose(LooseChange::Store(sound()));
        let playing = SoundSettings { eq_enabled: true, balance: 0.5, ..sound() };
        let s = c.assign_as("USB: K3", ChoiceKind::Flat, String::new(), true, &now(playing.clone())).unwrap();
        let flat = s.effect.apply.clone().unwrap();
        assert!(!flat.eq_enabled);
        assert_eq!(flat.balance, 0.5);
        assert_eq!(s.loose, LooseChange::Keep, "a sound was already saved");
        assert_eq!(s.quiet, Some(false));
        assert_eq!(c.profile_for_output("USB: K3".into()).unwrap().unwrap().name, FLAT);
        // "Flat" is created once.
        c.assign_as("Wired headphones", ChoiceKind::Flat, String::new(), false, &now(sound())).unwrap();
        assert_eq!(c.profiles().unwrap()[0].sound.balance, 0.5);

        let q = c.assign_as("USB: K3", ChoiceKind::Quiet, String::new(), true, &now(sound())).unwrap();
        assert_eq!((q.quiet, q.effect.refresh, q.effect.arrive, q.effect.apply), (Some(true), true, true, None));
        assert!(c.profile_for_output("USB: K3".into()).unwrap().is_none());
        let a = c.assign_as("USB: K3", ChoiceKind::Automatic, String::new(), false, &now(sound())).unwrap();
        assert_eq!((a.quiet, a.effect.arrive), (Some(false), false));

        c.profile_save_sound(" Warm ".into(), playing.clone()).unwrap();
        let p = c.assign_as("USB: K3", ChoiceKind::Profile, "Warm".into(), false, &now(sound())).unwrap();
        assert_eq!(p.effect.apply, None, "not live");
        assert_eq!(c.profile_for_output("USB: K3".into()).unwrap().unwrap().name, "Warm");
        c.profile_save_sound("Warm".into(), sound()).unwrap();
        assert_eq!(c.profile_for_output("USB: K3".into()).unwrap().unwrap().sound, sound());
        c.device_forget("USB: K3".into());
        assert!(c.profile_for_output("USB: K3".into()).unwrap().is_none());

        // "No processing": like "Flat" but with the chain bypassed.
        let b = c.assign_as("USB: DAC", ChoiceKind::Bypass, String::new(), true, &now(playing.clone())).unwrap();
        let none = b.effect.apply.unwrap();
        assert!(none.bypass && none.eq_enabled && none.balance == 0.5);
        assert!(!crate::settings::StoredPrefs::default().with_sound(none).sound_chain_on());
        assert_eq!(c.profile_for_output("USB: DAC".into()).unwrap().unwrap().name, BYPASS);
        let rows = device_rows(vec!["USB: DAC".into()], SPEAKER.into(), c.profiles().unwrap(), Vec::new());
        assert_eq!(rows.iter().find(|r| r.output == "USB: DAC").unwrap().choice, ChoiceKind::Bypass);

        // Device sheet and curve search.
        let names = vec![FLAT.to_string(), "Warm".to_string()];
        let s = sheet("USB: K3", false, &names);
        assert_eq!(s.profiles, ["Warm"]);
        assert!(s.can_forget);
        assert!(!sheet("x", true, &[]).can_forget, "playing");
        assert!(!sheet(SPEAKER, false, &[]).can_forget);
        assert!(autoeq_too_short("a") && autoeq_too_short("") && !autoeq_too_short("hd"));
        let c = core();
        assert!(c.autoeq_browse("h".into()).too_short);
        assert!(!c.autoeq_browse("hd".into()).too_short);

        // Curves are matched by device name only.
        // Stored directly: fetches are one per process and another test fetches.
        let c = core();
        let list = "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n";
        assert_eq!(autoeq::store(&mut c.db.lock(), list, crate::db::now_ms()).unwrap(), 1);
        assert_eq!(c.autoeq_for_output("Bluetooth: WH-1000XM6".into(), 5).len(), 1);
        assert!(c.autoeq_for_output(SPEAKER.into(), 5).is_empty());
        assert!(c.autoeq_for_output("USB: ".into(), 5).is_empty());
        assert_eq!(headphones_name("Bluetooth: LE_WH-1000XM5"), Some("LE_WH-1000XM5"));
        // Placeholder names are not models.
        for nameless in ["USB: DAC", "Bluetooth: device", "Wired headphones", "Other output", "HDMI TV"] {
            assert_eq!(headphones_name(nameless), None, "{nameless}");
        }
        assert!(c.autoeq_find("a".into()).is_empty());
    }

    /// An arrival's AutoEQ step: the list fetched when missing, an entry with no curve passed over for the
    /// next, a failed request turned into an offer; and an offer said yes to.
    #[test]
    fn arrival_curves() {
        use crate::client::tests::{block, client, Fake};
        use crate::transport::FailureKind;
        const BUDS: &str = "Bluetooth: WH-1000XM6";
        let index = "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n\
- [Sony WH-1000XM6 (analog cable)](./Super%20Review/over-ear/Sony%20WH-1000XM6%20(analog%20cable)) by Super Review\n";
        let missing = |fake: &Fake| {
            fake.answers.lock().push_back(Ok((404, b"404: Not Found".to_vec())));
            fake.answers.lock().push_back(Ok((404, b"404: Not Found".to_vec())));
        };
        let fresh = |listed: bool| {
            let (c, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
            let prefs = c.settings().open("").unwrap();
            c.settings().put(StoredPrefs { auto_eq_enabled: true, auto_eq_auto: listed, ..prefs });
            if listed {
                autoeq::store(&mut c.core.db.lock(), index, crate::db::now_ms()).unwrap();
            }
            (c, fake)
        };
        let offered = |d: &DeviceCurve| match &d.notice {
            Some(CurveNotice::Offer { output, entry }) if output == BUDS => Some(entry.name.clone()),
            _ => None,
        };

        // Not listed yet: the list is fetched, and its best match offered.
        let (c, fake) = fresh(false);
        fake.answer(index);
        let d = block(c.device_curve(BUDS.into(), false));
        assert_eq!(offered(&d).as_deref(), Some("Sony WH-1000XM6"));
        assert_eq!(fake.asked(), [autoeq::INDEX_URL]);
        // A failed list is not asked for again within the hour.
        let (c, fake) = fresh(false);
        for _ in 0..5 {
            assert_eq!(block(c.device_curve(BUDS.into(), false)), DeviceCurve::none());
        }
        assert_eq!(fake.asked(), [autoeq::INDEX_URL]);
        // On a metered network the list waits: nothing to offer.
        let (c, fake) = fresh(false);
        assert_eq!(block(c.device_curve(BUDS.into(), true)), DeviceCurve::none());
        assert!(fake.asked().is_empty());

        // Applied: the best has no curve, the next has.
        let (c, fake) = fresh(true);
        missing(&fake);
        fake.answer(PRESET);
        let d = block(c.device_curve(BUDS.into(), false));
        assert!(d.effect.apply.as_ref().is_some_and(|s| s.eq_enabled), "{d:?}");
        assert!(matches!(&d.notice, Some(CurveNotice::Applied { output, curve, created: true, .. }) if output == BUDS && curve.contains("analog")), "{d:?}");
        assert_eq!(c.core.profile_for_output(BUDS.into()).unwrap().unwrap().name, "Sony WH-1000XM6 (analog cable)");
        // None has a curve: nothing at all.
        let (c, fake) = fresh(true);
        missing(&fake);
        missing(&fake);
        assert_eq!(block(c.device_curve(BUDS.into(), false)), DeviceCurve::none());
        // The network fails: offered instead.
        let (c, fake) = fresh(true);
        fake.fail(FailureKind::Timeout);
        let d = block(c.device_curve(BUDS.into(), false));
        assert_eq!((offered(&d).as_deref(), d.effect), (Some("Sony WH-1000XM6"), DeviceEffect::none()));
        // Nothing to do: nothing asked.
        let (c, fake) = fresh(true);
        assert_eq!(block(c.device_curve(nori_player::outputs::SPEAKER.into(), false)), DeviceCurve::none());
        assert!(fake.asked().is_empty());

        // Yes to an offer: applied; or, with no curve for it, the next best offered.
        let (c, fake) = fresh(true);
        let best = c.next_curve(BUDS).unwrap();
        fake.answer(PRESET);
        let d = block(c.device_accept(BUDS.into(), best.clone())).unwrap();
        assert!(d.effect.apply.is_some() && d.notice.is_none(), "{d:?}");
        let (c, fake) = fresh(true);
        missing(&fake);
        let d = block(c.device_accept(BUDS.into(), best)).unwrap();
        assert!(offered(&d).is_some_and(|n| n.contains("analog")), "{d:?}");
    }

    #[test]
    fn autoeq_off_silences_cached_matches_but_allows_manual_presets() {
        use crate::client::tests::{block, client};
        const BUDS: &str = "Bluetooth: WH-1000XM6";
        let index = "- [Sony WH-1000XM6](./Review/over-ear/Sony%20WH-1000XM6) by Review\n";
        for (enabled, lookups) in [(false, true), (true, false)] {
            let (c, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
            let prefs = c.settings().open("").unwrap();
            let off = StoredPrefs { auto_eq_enabled: enabled, third_party_lookups: lookups, ..prefs };
            c.settings().put(off.clone());
            c.core.device_arrive(BUDS.into());
            assert_eq!(block(c.autoeq_update(false, false)).unwrap(), None);
            assert!(fake.asked().is_empty());
            fake.answer(index);
            assert_eq!(block(c.autoeq_update(true, false)).unwrap(), Some(1));
            let entry = c.next_curve(BUDS).unwrap();
            for automatic in [false, true] {
                c.settings().put(StoredPrefs { auto_eq_auto: automatic, ..off.clone() });
                assert_eq!(block(c.device_curve(BUDS.into(), false)), DeviceCurve::none());
            }
            assert_eq!(block(c.device_accept(BUDS.into(), entry.clone())).unwrap(), DeviceCurve::none());
            assert_eq!(fake.asked(), [autoeq::INDEX_URL]);
            fake.answer(PRESET);
            assert_eq!(block(c.autoeq_curve(entry)).unwrap().as_deref(), Some(PRESET));
        }
    }

    #[test]
    fn switching_off_during_an_automatic_fetch_stops_application_and_fallback() {
        use crate::client::tests::{block, client};
        const BUDS: &str = "Bluetooth: WH-1000XM6";
        let index = "- [Sony WH-1000XM6](./Review/over-ear/Sony%20WH-1000XM6) by Review\n";
        for status in [200, 404] {
            let (c, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
            let prefs = c.settings().open("").unwrap();
            let on = StoredPrefs { auto_eq_enabled: true, auto_eq_auto: true, ..prefs };
            c.settings().put(on.clone());
            autoeq::store(&mut c.core.db.lock(), index, crate::db::now_ms()).unwrap();
            c.core.device_arrive(BUDS.into());
            *fake.held.lock() = true;
            let mut request = std::pin::pin!(c.device_curve(BUDS.into(), false));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(std::future::Future::poll(request.as_mut(), &mut cx).is_pending());
            c.settings().put(StoredPrefs { auto_eq_enabled: false, ..on });
            fake.answers.lock().push_back(Ok((status, PRESET.as_bytes().to_vec())));
            fake.release();
            assert_eq!(block(request), DeviceCurve::none());
            assert_eq!(fake.asked().len(), 1);
            assert!(c.next_curve(BUDS).is_some());
            assert!(c.core.profile_for_output(BUDS.into()).unwrap().is_none());
        }
    }

    #[test]
    fn autoeq_update_and_missing_curves() {
        use crate::client::tests::{block, client};
        let (c, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
        let index = "- [Sony WH-1000XM6](./Super%20Review/over-ear/Sony%20WH-1000XM6) by Super Review\n\
- [Sony WH-1000XM6 (analog cable)](./Super%20Review/over-ear/Sony%20WH-1000XM6%20(analog%20cable)) by Super Review\n";
        let prefs = c.settings().open("").unwrap();
        c.settings().put(StoredPrefs { auto_eq_enabled: true, ..prefs });
        assert_eq!(block(c.autoeq_update(false, true)).unwrap(), None, "not automatically on metered");
        *fake.metered.lock() = true;
        assert_eq!(block(c.autoeq_update(false, false)).unwrap(), None, "the native host also reports the network");
        assert!(fake.asked().is_empty());
        fake.answer(index);
        assert_eq!(block(c.autoeq_update(true, true)).unwrap(), Some(2), "asked: any network");
        assert_eq!(fake.asked(), [autoeq::INDEX_URL]);

        // One fetch at a time: asked again while one waits for its answer, nothing more is fetched.
        *fake.pends.lock() = true;
        let mut first = std::pin::pin!(c.autoeq_update(true, true));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(first.as_mut(), &mut cx).is_pending());
        assert_eq!(block(c.autoeq_update(true, true)).unwrap(), None, "dropped while the first runs");
        fake.answer(index);
        assert_eq!(block(first).unwrap(), Some(2));
        fake.answer(index);
        assert_eq!(block(c.autoeq_update(true, true)).unwrap(), Some(2), "fetched again once the first ended");
        *fake.pends.lock() = false;
        assert_eq!(fake.asked().len(), 3);

        let cable = c.core.autoeq_search("analog".into(), 5).unwrap().remove(0);
        fake.answers.lock().push_back(Ok((404, b"404: Not Found".to_vec())));
        fake.answers.lock().push_back(Ok((404, b"404: Not Found".to_vec())));
        assert_eq!(block(c.autoeq_curve(cable.clone())).unwrap(), None);
        assert!(c.core.autoeq_search("analog".into(), 5).unwrap().is_empty(), "hidden");
        assert_eq!(c.core.autoeq_count().unwrap(), 1);

        let plain = c.core.autoeq_search("WH-1000XM6".into(), 5).unwrap().remove(0);
        fake.fail(crate::transport::FailureKind::Timeout);
        assert!(block(c.autoeq_curve(plain.clone())).is_err());
        assert_eq!(c.core.autoeq_count().unwrap(), 1);
        fake.answer("Preamp: -4.6 dB\nFilter 1: ON LSC Fc 105 Hz Gain -8.3 dB Q 0.70\n");
        assert!(block(c.autoeq_curve(plain)).unwrap().unwrap().starts_with("Preamp: -4.6 dB"));
    }
}
