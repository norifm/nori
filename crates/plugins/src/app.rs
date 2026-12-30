//! The plugin host as a client runs it: over the app's settings, which it lays the enabled plugins'
//! overrides and sound stages over, and the open profile's transport.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};

use nori_settings::settings_model::value_of;
use nori_settings::settings_store::Settings;

use nori_settings::settings::{library_profiles, SavedServer, ServerKind, StoredPrefs};

use crate::host::{Side, Value};
use crate::{AssetState, Command, Control, Hook, Plugins, WakeEvent};

/// What a client does with what plugins say.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Client: Send + Sync {
    /// The settings in effect changed with the layer: the client applies `effect` again (the settings'
    /// effect bits), derives the engine's settings with it and follows what else it reads of them.
    fn layer_changed(&self, effect: u32);
    /// A status row's line, from plugin `id`'s strings.
    fn status(&self, id: String, row: String, words: String, args: Vec<String>);
    fn shown(&self, id: String, row: String, shown: bool, enabled: bool);
    fn notice(&self, id: String, problem: bool, words: String, args: Vec<String>);
    /// The controlled devices or what they report changed: the client reads
    /// [`Plugins::controlled`] again.
    fn devices_changed(&self);
    /// Browses mDNS for `kind` while on, handing each service found to [`Plugins::discovered`].
    fn browse(&self, kind: String, on: bool);
    /// Holds the multicast lock while on (Android); nothing elsewhere.
    fn multicast(&self, on: bool);
    /// The cast running changed: the client shows it and holds what the platform needs for it
    /// ([`crate::Cast`]); None, it ended.
    fn cast(&self, cast: Option<crate::Cast>);
    /// A deep sink's burst is being sent (true) or all sent: Android holds the Wi-Fi lock meanwhile.
    fn streaming(&self, on: bool);
    /// A cast's device's button: what a media button's `press` does (`Session::media_button`).
    fn pressed(&self, press: nori_model::deciders::Press);
    /// A plugin asks the player to do `control`, as a press of the client's own would.
    fn control(&self, control: Control);
    /// Opens the sign-in page of plugin `id`'s provider at `url`, for its account of saved profile
    /// `profile` (the one open, or a member of the group open); false where the client has none.
    fn sign_in(&self, id: String, profile: String, url: String) -> bool;
    /// Keep on only the receivers that start nori for these.
    fn wake(&self, events: Vec<WakeEvent>);
    /// The commands other apps may run now; with none, no receiver or bus name.
    fn commands(&self, commands: Vec<Command>);
    /// Say whether the screen is on ([`Plugins::screen`]) from now on, or stop.
    fn watch_screen(&self, on: bool);
    /// Plugin `id`'s asset `name` is now at `state`: its line on the plugin's page.
    fn asset(&self, id: String, name: String, state: AssetState);
    /// A plugin's notification buttons would answer otherwise now: the client asks for them again
    /// ([`Plugins::notification_buttons`]); nothing where it has no notification.
    fn buttons_changed(&self);
    /// How nori's run before ended, where the platform tells (Android's exit reasons).
    fn last_exit(&self) -> crate::LastExit;
    /// Whether a plugin's update waits for the user ([`Side::asks_before_updates`]).
    fn asks_before_updates(&self) -> bool;
}

struct App {
    settings: Arc<Settings>,
    client: Arc<dyn Client>,
    plugins: Arc<OnceLock<Weak<Plugins>>>,
}

/// Each setting whose value differs between `before` and `after`, as a plugin reads it.
fn changes(before: &StoredPrefs, after: &StoredPrefs) -> Vec<(String, Value)> {
    nori_settings::settings_model::specs()
        .into_iter()
        .filter_map(|s| {
            let now = value_of(after, &s.name)?;
            (value_of(before, &s.name).as_ref() != Some(&now)).then(|| (s.name, value(now)))
        })
        .collect()
}

/// A setting's text as a plugin reads it.
fn value(text: String) -> Value {
    match text.as_str() {
        "true" => Value::Switch(true),
        "false" => Value::Switch(false),
        t => t.parse::<f64>().map_or(Value::Text(text), Value::Level),
    }
}

impl Side for App {
    fn stored(&self, key: &str) -> Option<Value> {
        self.settings.with_prefs(|p| value_of(p, key)).flatten().map(value)
    }

    fn effective(&self, key: &str) -> Option<Value> {
        self.settings.with_effective(|p| value_of(p, key)).flatten().map(value)
    }

    fn laid(&self, _id: &str) {
        let Some(plugins) = self.plugins.get().and_then(Weak::upgrade) else { return };
        let before = self.settings.effective();
        let effect = self.settings.set_layer(plugins.layer());
        let after = self.settings.effective();
        if effect != 0 || before != after {
            self.client.layer_changed(effect);
        }
        if let (true, Some(before), Some(after)) = (plugins.hears(Hook::SettingChanged), before, after) {
            for (key, value) in changes(&before, &after) {
                plugins.setting_changed(&key, value);
            }
        }
    }

    fn status(&self, id: &str, row: &str, words: &str, args: &[String]) {
        self.client.status(id.into(), row.into(), words.into(), args.to_vec());
    }

    fn shown(&self, id: &str, row: &str, shown: bool, enabled: bool) {
        self.client.shown(id.into(), row.into(), shown, enabled);
    }

    fn notice(&self, id: &str, problem: bool, words: &str, args: &[String]) {
        self.client.notice(id.into(), problem, words.into(), args.to_vec());
    }

    fn devices_changed(&self) {
        self.client.devices_changed();
    }

    fn browse(&self, kind: &str, on: bool) {
        self.client.browse(kind.into(), on);
    }

    fn multicast(&self, on: bool) {
        self.client.multicast(on);
    }

    fn cast(&self, cast: Option<&crate::Cast>) {
        if let Some(p) = self.plugins.get().and_then(Weak::upgrade) {
            p.cast_has_music(cast.is_some());
        }
        self.client.cast(cast.cloned());
    }

    fn streaming(&self, on: bool) {
        self.client.streaming(on);
    }

    fn pressed(&self, press: nori_model::deciders::Press) {
        self.client.pressed(press);
    }

    fn control(&self, c: Control) {
        self.client.control(c);
    }

    fn sign_in(&self, id: &str, profile: &str, url: &str) -> bool {
        self.client.sign_in(id.into(), profile.into(), url.into())
    }

    fn wake(&self, events: &[WakeEvent]) {
        self.client.wake(events.to_vec());
    }

    fn commands(&self, commands: &[Command]) {
        self.client.commands(commands.to_vec());
    }

    fn watch_screen(&self, on: bool) {
        self.client.watch_screen(on);
    }

    fn asset(&self, id: &str, name: &str, state: AssetState) {
        self.client.asset(id.into(), name.into(), state);
    }

    fn buttons_changed(&self) {
        self.client.buttons_changed();
    }

    /// The stored settings' changes; those of what is in effect come with the layer ([`Side::laid`]).
    fn watch_settings(&self, on: bool) {
        let plugins = self.plugins.clone();
        let watch: Option<nori_settings::settings_store::Watch> = on.then(|| {
            Arc::new(move |before: &StoredPrefs, after: &StoredPrefs| {
                let Some(p) = plugins.get().and_then(Weak::upgrade) else { return };
                for (key, value) in changes(before, after) {
                    p.setting_changed(&key, value);
                }
            }) as nori_settings::settings_store::Watch
        });
        self.settings.watch(watch);
    }

    fn all_off(&self) -> bool {
        self.settings.with_prefs(|p| p.plugins_off).unwrap_or(false)
    }

    fn last_exit(&self) -> crate::LastExit {
        self.client.last_exit()
    }

    fn asks_before_updates(&self) -> bool {
        self.client.asks_before_updates()
    }
}

impl crate::Installed {
    fn playback_provider(&self) -> bool {
        self.manifest.category == crate::Category::Playback && self.manifest.extends("provider")
    }

    /// The manifest owns this role. Keep the saved value on devices without the plugin.
    pub fn apply_profile_roles(installed: &[Self], servers: &mut [SavedServer]) {
        for profile in servers {
            if let ServerKind::Plugin { id } = &profile.kind {
                if let Some(plugin) = installed.iter().find(|p| p.manifest.id == *id) {
                    profile.playback_provider = plugin.playback_provider();
                }
            }
        }
    }
}

/// The plugin host for the app, for a client over uniffi ([`open`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn open_plugins(dir: String, settings: Arc<Settings>, client: Arc<dyn Client>) -> Arc<Plugins> {
    open(PathBuf::from(dir), settings, client)
}

/// The plugin host for the app: the plugins installed under `dir`, laid over `settings` (so the
/// first settings derived already have them).
pub fn open(dir: PathBuf, settings: Arc<Settings>, client: Arc<dyn Client>) -> Arc<Plugins> {
    let app = Arc::new(App { settings, client, plugins: Arc::default() });
    let plugins = Plugins::open(dir, app.clone());
    let _ = app.plugins.set(Arc::downgrade(&plugins));
    let installed = plugins.installed();
    if installed.iter().any(crate::Installed::playback_provider) {
        // Older profiles lack this flag. Persist it so removals, moves and
        // restored sessions honor the same roles as the picker.
        app.settings.update(|prefs| {
            crate::Installed::apply_profile_roles(&installed, &mut prefs.servers);
            if prefs.active_server().is_some_and(|s| s.playback_provider) {
                prefs.active_server_id = library_profiles(prefs.servers.clone()).into_iter().next().map(|s| s.id).unwrap_or_default();
            }
        });
    }
    if installed.iter().any(|i| i.enabled) {
        app.laid("");
    }
    plugins
}
