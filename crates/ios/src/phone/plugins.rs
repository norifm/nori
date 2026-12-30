//! The plugin host on an iPhone: plugins run interpreted, reach the network and Bonjour, and no Bluetooth,
//! USB or other apps' pipes. What they say goes to the app as reports.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use nori_core::providers::Kinds;
use nori_core::settings_store::Settings;
use nori_core::transport::block_on;
use nori_host::session::{Handle, Parts, Session};
use nori_plugins::{Offer, OfferState, PluginCard, PluginPreview, PluginRow, Repo, RepoAdd};
use nori_plugins::{CastButton, CastLook, CastTarget, Plugins, Refusal, Value as RowIs};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{open as with_open, slots, Answer, Ask, Failed, REPORT_CAST, REPORT_PLUGINS, REPORT_PLUGIN_NOTICE, REPORT_SIGN_IN};
use crate::session::{report, report_of};

/// The plugins, the kinds of profile they add, and what hears them. One per process, as the C doors carry
/// no handle; the app has one data folder.
pub(crate) struct Plugged {
    pub host: Arc<Plugins>,
    pub kinds: Arc<Kinds>,
    pub settings: Arc<Settings>,
    told: Arc<Told>,
    /// The offers read last, and the install sheet shown last: what an ask names by id.
    offers: Mutex<Vec<Offer>>,
    preview: Mutex<Option<PluginPreview>>,
    /// The sleeve plugins gave last, by its song's key: the song playing's and the next one's.
    artwork: Mutex<Vec<(String, nori_plugins::Artwork)>>,
}

impl Plugged {
    pub(super) fn told(&self) -> &Told {
        &self.told
    }
}

pub(super) fn keep_artwork(p: &Plugged, key: &str, artwork: Option<nori_plugins::Artwork>) {
    let mut kept = lock(&p.artwork);
    kept.retain(|(k, _)| k != key);
    kept.extend(artwork.map(|a| (key.to_string(), a)));
    if kept.len() > 2 {
        kept.remove(0);
    }
}

pub(super) fn kept_artwork(p: &Plugged, key: &str) -> Option<nori_plugins::Artwork> {
    lock(&p.artwork).iter().find(|(k, _)| k == key).map(|(_, a)| a.clone())
}

static PLUGGED: OnceLock<Plugged> = OnceLock::new();
/// The last run ended out of sight ([`last_run`]).
static KILLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn plugged() -> Option<&'static Plugged> {
    PLUGGED.get()
}

pub(super) fn last_run(killed: bool) -> Value {
    KILLED.store(killed, Ordering::Relaxed);
    Value::Null
}

/// Opens the plugins under `dir`, laid over `settings`; once, as the settings open.
pub(crate) fn open(dir: &Path, settings: &Arc<Settings>) {
    PLUGGED.get_or_init(|| {
        let told = Arc::new(Told::default());
        let host = nori_plugins::open(dir.join("plugins"), settings.clone(), told.clone());
        let _ = told.plugins.set(Arc::downgrade(&host));
        // What plugins fetch before a profile opens (the welcome screen's repos); an open profile's
        // connection takes over.
        host.set_transport(Some(nori_http::Http::new()));
        let kinds = Kinds::with_plugins(host.clone());
        if let Ok(home) = std::env::var("HOME") {
            kinds.set_files(Arc::new(nori_core::local::Disk::device(format!("{home}/Documents"))));
        }
        Plugged { host, kinds, settings: settings.clone(), told, offers: Mutex::default(), preview: Mutex::default(), artwork: Mutex::default() }
    });
}

/// The session opened plays through the output a plugin's cast takes, and hears the plugins.
pub(crate) fn opened(session: &Session, output: fn() -> Option<Box<dyn nori_engine::AudioOutput>>) {
    let Some(p) = plugged() else { return };
    *lock(&p.told.session) = Some(session.weak());
    let engine = Arc::downgrade(&session.engine);
    let (core, covers) = (session.core.clone(), session.covers.clone());
    p.host.set_cards(Box::new(move |to| {
        let Some(engine) = engine.upgrade() else { return };
        match to {
            nori_plugins::Card::Sink(sink) => {
                let (queue, core, covers) = (core.session.clone(), core.clone(), covers.clone());
                let cover = covers.map(|c| {
                    Box::new(move |art: &str, size: u32| {
                        let mut file = Vec::new();
                        let address = core.cover_address(art.to_string(), nori_core::covers::cover_rendition(size))?;
                        c.kept(&address, &mut file).then_some(file)
                    }) as nori_engine::core::CoverFile
                });
                let shows = Arc::new(nori_engine::core::QueueShows { queue, cover });
                let (out, offload) = nori_engine::cast::card(sink, Some(shows));
                engine.set_card(out, offload, true)
            }
            nori_plugins::Card::Here => {
                if let Some(out) = output() {
                    engine.set_card(out, None, false)
                }
            }
            nori_plugins::Card::Elsewhere { playing, position_ms } => engine.play_elsewhere(playing, position_ms.map(|ms| ms as i64)),
            nori_plugins::Card::Back => engine.come_back(),
        }
    }));
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Looks for `kind` (`_googlecast._tcp`) on the local network while `on` is 1; what it finds comes back as
/// `serviceFound`.
pub type BrowseServicesFn = unsafe extern "C" fn(kind: *const c_char, on: i32);
static BROWSE: Mutex<Option<BrowseServicesFn>> = Mutex::new(None);

/// Where plugins' Bonjour goes. NULL clears it.
///
/// # Safety
/// `browse`, when set, is a function the process keeps while it stays set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_on_services(browse: Option<BrowseServicesFn>) {
    nori_core::door::door(|| *lock(&BROWSE) = browse)
}

/// What the app does with what plugins say.
#[derive(Default)]
pub(super) struct Told {
    session: Mutex<Option<Weak<Parts>>>,
    plugins: OnceLock<Weak<Plugins>>,
    /// Status rows' lines, and whether each row shows and takes input, by plugin and row.
    status: Mutex<HashMap<(String, String), String>>,
    shown: Mutex<HashMap<(String, String), (bool, bool)>>,
}

impl Told {
    fn session(&self) -> Option<Handle> {
        lock(&self.session).as_ref().and_then(Weak::upgrade).map(Handle::of)
    }

    /// Plugin `id`'s word `key` with `args` in its `{0}`, `{1}`…, in the app's language.
    fn said(&self, id: &str, key: String, args: &[String]) -> String {
        let word = self.plugins.get().and_then(Weak::upgrade).and_then(|p| p.word(id.into(), key.clone(), lock(&LANG).clone().unwrap_or_else(|| "en".into())));
        args.iter().enumerate().fold(word.unwrap_or(key), |line, (i, a)| line.replace(&format!("{{{i}}}"), a))
    }
}

/// The language the plugins were last read in: what they say meanwhile is said in it too.
static LANG: Mutex<Option<String>> = Mutex::new(None);

fn changed() {
    report(REPORT_PLUGINS, home_moved().into(), 0, "");
}

/// Whether what plugins put on Home changed (`Plugins::home_rev`) since this was last asked.
fn home_moved() -> bool {
    static TOLD: AtomicU64 = AtomicU64::new(0);
    plugged().is_some_and(|p| {
        let now = p.host.home_rev();
        TOLD.swap(now, Ordering::Relaxed) != now
    })
}

/// Whether other plugins offer their music than when this was last asked: one was installed, turned or removed.
pub(super) fn sources_moved() -> bool {
    static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    plugged().is_some_and(|p| {
        let now: Vec<String> = p.host.running().iter().filter(|i| i.manifest.extends("provider")).map(|i| i.manifest.id.clone()).collect();
        let mut told = lock(&TOLD);
        let moved = *told != now;
        *told = now;
        moved
    })
}

/// An ask is over: the app hears of it where it changed what plugins put on Home or in Search, or where music
/// can come from.
pub(super) fn tell_screens() {
    let (home, sources) = (home_moved(), sources_moved());
    if home || sources {
        report(REPORT_PLUGINS, home.into(), 0, "");
    }
    if let Some(v) = crate::session::with_session(|s| s.search_plugins_changed()).flatten() {
        crate::pages::search_came(None, &v);
    }
}

impl nori_plugins::Client for Told {
    fn layer_changed(&self, effect: u32) {
        match self.session() {
            Some(s) => s.overrides_changed(effect),
            None => changed(),
        }
    }
    fn status(&self, id: String, row: String, words: String, args: Vec<String>) {
        let line = self.said(&id, words, &args);
        lock(&self.status).insert((id, row), line);
        changed();
    }
    fn shown(&self, id: String, row: String, shown: bool, enabled: bool) {
        lock(&self.shown).insert((id, row), (shown, enabled));
        changed();
    }
    fn notice(&self, id: String, problem: bool, words: String, args: Vec<String>) {
        let words = self.said(&id, words, &args);
        nori_core::alog::info(&format!("plugin {id} says{}: {words}", if problem { " (a problem)" } else { "" }));
        report_of(REPORT_PLUGIN_NOTICE, i32::from(problem), 0, &id, &words);
    }
    fn devices_changed(&self) {
        if let Some(s) = self.session() {
            s.outputs_changed();
        }
        changed();
    }
    fn browse(&self, kind: String, on: bool) {
        let hook = *lock(&BROWSE);
        if let (Some(browse), Ok(kind)) = (hook, CString::new(kind)) {
            // SAFETY: a plain call into the app, which copies the kind.
            unsafe { browse(kind.as_ptr(), i32::from(on)) };
        }
    }
    /// iOS has no multicast lock.
    fn multicast(&self, _: bool) {}
    fn cast(&self, cast: Option<nori_plugins::Cast>) {
        if let Some(s) = self.session() {
            s.cast_changed(cast.as_ref());
        }
        report(REPORT_CAST, i32::from(cast.is_some()), 0, "");
    }
    fn streaming(&self, _: bool) {}
    fn pressed(&self, press: nori_core::deciders::Press) {
        if let Some(s) = self.session() {
            s.pressed(press);
        }
    }
    fn control(&self, control: nori_plugins::Control) {
        if let Some(s) = self.session() {
            s.plugin_control(control);
        }
    }
    fn sign_in(&self, _: String, profile: String, url: String) -> bool {
        report_of(REPORT_SIGN_IN, 0, 0, &profile, &url);
        true
    }
    /// Nothing starts an iPhone app for a plugin, and no other app runs its commands.
    fn wake(&self, _: Vec<nori_plugins::WakeEvent>) {}
    fn commands(&self, _: Vec<nori_plugins::Command>) {}
    fn watch_screen(&self, _: bool) {}
    fn asset(&self, _: String, _: String, _: nori_plugins::AssetState) {
        changed();
    }
    fn buttons_changed(&self) {}
    fn last_exit(&self) -> nori_plugins::LastExit {
        match KILLED.load(Ordering::Relaxed) {
            true => nori_plugins::LastExit::Killed,
            false => nori_plugins::LastExit::Unknown,
        }
    }
    fn asks_before_updates(&self) -> bool {
        false
    }
}

/// A row's value as the app sends it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum RowValue {
    Switch(bool),
    Choice(u32),
    Flags(u64),
    Level(f64),
    Text(String),
}

impl From<RowValue> for RowIs {
    fn from(v: RowValue) -> RowIs {
        match v {
            RowValue::Switch(v) => RowIs::Switch(v),
            RowValue::Choice(v) => RowIs::Choice(v),
            RowValue::Flags(v) => RowIs::Flags(v),
            RowValue::Level(v) => RowIs::Level(v),
            RowValue::Text(v) => RowIs::Text(v),
        }
    }
}

fn value_json(v: &RowIs) -> Value {
    match v {
        RowIs::Switch(v) => json!({ "switch": v }),
        RowIs::Choice(v) => json!({ "choice": v }),
        RowIs::Flags(v) => json!({ "flags": v }),
        RowIs::Level(v) => json!({ "level": v }),
        RowIs::Text(v) => json!({ "text": v }),
    }
}

fn row_json(r: &PluginRow, line: Option<&String>, enabled: bool) -> Value {
    json!({
        "id": r.id, "kind": format!("{:?}", r.kind), "label": r.label, "options": r.options, "min": r.min, "max": r.max, "step": r.step,
        "value": line.map(|l| json!({ "text": l })).or_else(|| r.value.as_ref().map(value_json)),
        "hint": r.hint, "unit": r.unit, "decimals": r.decimals, "url": r.url, "page": r.page, "glyph": r.glyph.as_ref().map(|g| format!("{g:?}")),
        "enabled": enabled,
    })
}

pub(super) fn card_json(c: &PluginCard, told: Option<&Told>) -> Value {
    let (status, shown) = match told {
        Some(t) => (lock(&t.status).clone(), lock(&t.shown).clone()),
        None => Default::default(),
    };
    let rows: Vec<Value> = c
        .rows
        .iter()
        .filter_map(|r| {
            let key = (c.id.clone(), r.id.clone());
            let (visible, enabled) = shown.get(&key).copied().unwrap_or((true, true));
            visible.then(|| row_json(r, status.get(&key), enabled))
        })
        .collect();
    json!({
        "id": c.id, "version": c.version, "name": c.name, "about": c.about, "enabled": c.enabled, "repo": c.repo, "held": c.held,
        "stopped": c.stopped.as_ref().map(|s| format!("{s:?}")), "points": c.points, "overrides": c.overrides, "net": c.net, "server": c.server,
        "anyHost": c.any_host, "bluetooth": c.bluetooth, "usb": c.usb, "lan": c.lan, "pipes": c.pipes.iter().map(|p| &p.name).collect::<Vec<_>>(),
        "permissions": c.permissions.iter().map(|p| format!("{p:?}")).collect::<Vec<_>>(), "hooks": c.hooks.iter().map(|h| format!("{h:?}")).collect::<Vec<_>>(),
        "wakes": c.wakes.iter().map(|w| format!("{w:?}")).collect::<Vec<_>>(), "commands": c.commands, "cacheBytes": c.cache_bytes, "assetBytes": c.asset_bytes, "rows": rows,
    })
}

/// Plugin `id`'s files and where each stands: `[{name, size, state, share}]`.
fn assets(id: &str) -> Value {
    use nori_plugins::AssetState;
    let Some(p) = plugged() else { return Value::Null };
    let rows: Vec<Value> = p.host.assets(id.into()).into_iter().map(|a| {
        let (state, share) = match a.state {
            AssetState::Missing => ("missing", 0),
            AssetState::WaitingForWifi => ("waiting", 0),
            AssetState::Fetching { done, total } => ("fetching", (done * 100).checked_div(total).unwrap_or(0)),
            AssetState::Ready => ("ready", 100),
            AssetState::Failed => ("failed", 0),
        };
        json!({ "name": a.name, "size": a.size, "state": state, "share": share })
    }).collect();
    rows.into()
}

/// Plugin `id`'s files may come over mobile data.
fn mobile_assets(id: &str) -> Value {
    if let Some(p) = plugged() {
        p.host.allow_mobile_assets(id.into());
    }
    Value::Null
}

fn repo_json(r: &Repo) -> Value {
    json!({ "url": r.url, "official": r.official, "name": r.name })
}

fn offer_json(o: &Offer) -> Value {
    let state = match o.state {
        OfferState::New => "New",
        OfferState::Update => "Update",
        OfferState::Installed => "Installed",
    };
    json!({
        "repo": repo_json(&o.repo), "id": o.id, "name": o.name, "about": o.about, "source": o.source, "readme": o.readme.is_some(), "points": o.points,
        "category": format!("{:?}", o.category), "versions": o.versions.iter().map(|v| json!({ "version": v.version, "released": v.released, "signed": v.key.is_some() })).collect::<Vec<_>>(),
        "installed": o.installed, "state": state,
    })
}

fn refused(r: Refusal) -> Failed {
    let why = match &r {
        Refusal::Unreadable(_) => "Unreadable",
        Refusal::Api(_) => "Api",
        Refusal::Needs(_) => "Needs",
        Refusal::Id => "Id",
        Refusal::UnknownKey(_) => "UnknownKey",
        Refusal::Signature => "Signature",
        Refusal::OtherKey => "OtherKey",
    };
    // What it needs by name, for the app's own words.
    let detail = match &r {
        Refusal::Needs(what) => what.join(", "),
        _ => r.to_string(),
    };
    Failed::Refused(why.into(), Some(detail))
}

fn preview_json(p: &PluginPreview) -> Value {
    json!({ "card": card_json(&p.card, None), "repo": p.repo, "signed": p.key.is_some() })
}

fn look(l: CastLook) -> &'static str {
    match l {
        CastLook::Speaker => "speaker",
        CastLook::Headphones => "headphones",
        CastLook::Phone => "phone",
        CastLook::Tv => "tv",
    }
}

fn offer(p: &Plugged, id: &str) -> Option<Offer> {
    lock(&p.offers).iter().find(|o| o.id == id).cloned()
}

fn casts(p: &Plugged) -> Value {
    let targets: Vec<Value> = p.host.cast_targets().iter().map(|t| json!({ "plugin": t.plugin, "id": t.id, "name": t.name, "look": look(t.look) })).collect();
    let cast = p.host.cast().map(|c| json!({ "plugin": c.plugin, "device": c.device, "look": look(c.look), "playing": c.playing, "volume": c.volume, "target": c.kind != nori_plugins::CastKind::Sink }));
    json!({ "targets": targets, "cast": cast, "finds": p.host.finds_outputs() })
}

pub(super) fn answered(dir: &Path, ask: Ask) -> Answer {
    let p = plugged().ok_or(Failed::Closed)?;
    let host = &p.host;
    Ok(match ask {
        Ask::Plugins { lang } => {
            *lock(&LANG) = Some(lang.clone());
            json!({ "off": host.all_off(), "cards": host.cards(lang).iter().map(|c| card_json(c, Some(&p.told))).collect::<Vec<_>>() })
        }
        Ask::PluginOffers => {
            let read = block_on(host.offers());
            let categories: Vec<String> = nori_plugins::categories_shown(read.offers.iter().map(|o| o.category).collect()).iter().map(|c| format!("{c:?}")).collect();
            let failed: Vec<Value> = read.failed.iter().map(|f| json!({ "repo": repo_json(&f.repo), "problem": format!("{:?}", f.problem) })).collect();
            // By name, as every client lists them.
            let shown = json!({ "offers": nori_plugins::offers_found(read.offers.clone(), String::new(), None).iter().map(offer_json).collect::<Vec<_>>(), "failed": failed, "categories": categories });
            *lock(&p.offers) = read.offers;
            shown
        }
        Ask::PluginReadme { id } => {
            let given = offer(p, &id);
            block_on(host.readme(id, given)).into_iter().map(|b| format_block(&b)).collect::<Vec<_>>().into()
        }
        Ask::PluginIcon { id } => {
            let given = offer(p, &id);
            block_on(host.icon(id, given)).map(|png| base64::engine::general_purpose::STANDARD.encode(png)).into()
        }
        Ask::PluginTurn { id, on } => {
            host.turn(id, on);
            Value::Null
        }
        Ask::PluginAllOff { off } => {
            let change = with_open(|s| s.setting("pluginsOff", if off { "true" } else { "false" }).is_some());
            if change.is_err() {
                p.settings.update(|prefs| std::mem::replace(&mut prefs.plugins_off, off) != off);
            }
            host.switched();
            Value::Null
        }
        Ask::PluginPlace { id, index } => {
            host.place(id, index);
            Value::Null
        }
        Ask::PluginHold { id, held } => {
            host.hold(id, held);
            Value::Null
        }
        Ask::PluginSet { id, row, value } => host.set(id, row, value.into()).into(),
        Ask::PluginFlag { id, row, at } => host.switch_flag(id, row, at).as_ref().map(value_json).into(),
        Ask::PluginAssets { id } => assets(&id),
        Ask::PluginMobileAssets { id } => mobile_assets(&id),
        Ask::PluginAct { id, row } => {
            host.act(id, row);
            Value::Null
        }
        Ask::PluginUninstall { id } => {
            host.uninstall(id);
            Value::Null
        }
        Ask::PluginPreviewFile { path, lang } => {
            let shown = host.preview_file(path, lang).map_err(refused)?;
            let json = preview_json(&shown);
            *lock(&p.preview) = Some(shown);
            json
        }
        Ask::PluginPreview { repo, id, version, lang } => {
            let version = lock(&p.offers).iter().find(|o| o.id == id && o.repo.url == repo).and_then(|o| o.versions.iter().find(|v| version.is_empty() || v.version == version).cloned());
            let version = version.ok_or_else(|| Failed::Refused("gone".into(), None))?;
            let shown = block_on(host.preview_version(version, lang)).map_err(refused)?;
            let json = preview_json(&shown);
            *lock(&p.preview) = Some(shown);
            json
        }
        Ask::PluginInstall => {
            let shown = lock(&p.preview).take().ok_or_else(|| Failed::Refused("gone".into(), None))?;
            host.install_preview(shown).map_err(refused)?.into()
        }
        Ask::PluginAllowAnyHost { id } => {
            let package = host.cards("en".into()).into_iter().find(|c| c.id == id).and_then(|c| c.package_id).ok_or_else(|| Failed::Refused("gone".into(), None))?;
            host.allow_any_host(id, package).map_err(refused)?;
            Value::Null
        }
        Ask::PluginUpdate => {
            let now = nori_core::db::now_ms();
            if !host.updates_due(now) {
                return Ok(Value::Null);
            }
            let looked = block_on(host.update(now));
            let cards = host.cards("en".into());
            let name = |id: &str| cards.iter().find(|c| c.id == id).map_or(id.to_string(), |c| c.name.clone());
            json!({
                "updated": looked.updated.iter().map(|u| json!({ "name": name(&u.id), "to": u.to })).collect::<Vec<_>>(),
                "waiting": looked.waiting.iter().map(|u| name(&u.id)).collect::<Vec<_>>(),
            })
        }
        // Asked once the first profile, or the welcome screen, is up: the start is over then.
        Ask::PluginSafeStart => match host.take_safe_start().inspect(|_| host.started()).or_else(|| {
            host.started();
            None
        }) {
            None => Value::Null,
            Some(nori_plugins::SafeStart::AllOff) => json!({ "crashed": null }),
            Some(nori_plugins::SafeStart::Crashed { plugins }) => {
                let cards = host.cards("en".into());
                let names: Vec<String> = plugins.into_iter().map(|id| cards.iter().find(|c| c.id == id).map_or(id, |c| c.name.clone())).collect();
                json!({ "crashed": names })
            }
        },
        Ask::Repos => host.repos().iter().map(repo_json).collect::<Vec<_>>().into(),
        Ask::RepoAdd { typed } => match block_on(host.add_repo(typed)) {
            RepoAdd::Added { repo } => repo_json(&repo),
            RepoAdd::Failed { problem } => return Err(Failed::Refused(format!("{problem:?}"), None)),
        },
        Ask::RepoRemove { url } => {
            host.remove_repo(url);
            Value::Null
        }
        Ask::RepoRename { url, name } => {
            host.rename_repo(url, name);
            Value::Null
        }
        Ask::ServiceFound { kind, name, host: address, port, txt } => {
            host.discovered(kind, service(name, address, port, txt));
            Value::Null
        }
        Ask::PluginMenu { of, lang } => slots::menu(p, &of, lang)?,
        Ask::PluginMenuRun { of, plugin, action, to } => slots::run(p, &of, &plugin, &action, to)?,
        Ask::PluginInfo { list, index, lang } => slots::info(p, list, index, lang)?,
        Ask::PluginArtwork { key } => slots::artwork(p, &key)?,
        Ask::PluginLoop { key, url } => slots::looping(p, dir, &key, &url)?,
        Ask::PluginStatus => block_on(host.player_status()).into(),
        Ask::PluginDevices { lang } => slots::devices(p, lang),
        Ask::PlayerShown { shown } => {
            host.player_shown(shown);
            let _ = with_open(|s| s.client.player_view(shown));
            Value::Null
        }
        Ask::Casts => casts(p),
        Ask::CastTo { plugin, id, name } => {
            let _ = with_open(|s| s.plugins_moment());
            host.cast_to(CastTarget { plugin, id, name, look: Default::default() });
            Value::Null
        }
        Ask::CastStop => host.cast_button(CastButton::Stop).into(),
        Ask::OutputPicker { open } => {
            with_open(|s| s.output_picker(open))?;
            Value::Null
        }
        other => return Err(Failed::Refused("unknown".into(), Some(format!("{other:?}")))),
    })
}

fn service(name: String, host: String, port: u16, txt: BTreeMap<String, String>) -> nori_plugins::Service {
    nori_plugins::Service { name, host, port, txt: txt.into_iter().map(|(key, value)| nori_plugins::TxtEntry { key, value }).collect() }
}

fn format_block(b: &nori_plugins::ReadmeBlock) -> Value {
    use nori_plugins::ReadmeBlock as B;
    match b {
        B::Heading { level, text } => json!({ "kind": "heading", "level": level, "text": text }),
        B::Text { text } => json!({ "kind": "text", "text": text }),
        B::Item { text } => json!({ "kind": "item", "text": text }),
        B::Code { text } => json!({ "kind": "code", "text": text }),
    }
}
