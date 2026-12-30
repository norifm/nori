//! What a client draws of the plugins: each one's card on Settings › Plugins, and its page of rows,
//! in the plugin's own words (its `strings/`, English when the user's language is missing: the one
//! place words come from below the clients).

use std::collections::BTreeMap;

use crate::{Hook, Manifest, Permission, PipeGrant, Plugins, Refusal, RowKind, Stopped, Value, WakeEvent};

/// A plugin as Settings › Plugins lists it, in the user's plugin order.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PluginCard {
    pub id: String,
    pub version: String,
    /// Its `name` string, else its id.
    pub name: String,
    /// Its `about` string, if it has one.
    pub about: Option<String>,
    pub enabled: bool,
    /// The repo it came from (it updates from there alone); None when installed from a file.
    pub repo: Option<String>,
    /// Kept at its version.
    pub held: bool,
    /// Why it can't run. Safe mode offers a restart. An incompatible plugin keeps its switch
    /// for the next update, but has no usable rows.
    pub stopped: Option<Stopped>,
    /// The extension points it fills (`wit/`'s names).
    pub points: Vec<String>,
    /// The nori values it overrides.
    pub overrides: Vec<String>,
    /// Hosts it sends HTTP to, by name.
    pub net: Vec<String>,
    /// It reaches the open profile's servers (`server` among its hosts).
    pub server: bool,
    /// It asks to reach any public host (`*` among its hosts): whether the user let it; None when it
    /// doesn't ask. An install sheet asks first (false there); an update that newly asks waits for
    /// [`Plugins::allow_any_host`].
    pub any_host: Option<bool>,
    /// It reaches Bluetooth devices (the platform's Bluetooth permission).
    pub bluetooth: bool,
    /// It speaks to USB devices ([`Plugins::usb_waiting`]).
    pub usb: bool,
    /// nori may save to them, once the user confirms each save.
    pub usb_writes: bool,
    /// It reaches devices on the LAN (`lan` among its hosts).
    pub lan: bool,
    /// The pipes of other programs it may open: allowed, or on an install sheet, all it names.
    pub pipes: Vec<PipeGrant>,
    /// The pipes it names that wait to be allowed (a version installed without its sheet added them),
    /// which the client asks for in a sheet of their own ([`Plugins::allow_pipes`]). None where no pipe
    /// opens (Android).
    pub pipes_asked: Vec<PipeGrant>,
    /// The package installed, which the sheet asking for its pipes hands back with them; None on an
    /// install sheet, and for a plugin installed before nori kept it.
    pub package_id: Option<crate::PackageId>,
    pub permissions: Vec<Permission>,
    /// The events it hears; a lyric line's brings a wake per line while music plays.
    pub hooks: Vec<Hook>,
    /// What may start nori for it while it is closed.
    pub wakes: Vec<WakeEvent>,
    /// Commands other apps may run.
    pub commands: Vec<String>,
    /// Its cache's quota, bytes.
    pub cache_bytes: u64,
    /// What its assets download in all, bytes.
    pub asset_bytes: u64,
    pub rows: Vec<PluginRow>,
}

/// One row of a plugin's page.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PluginRow {
    pub id: String,
    pub kind: RowKind,
    pub label: String,
    /// A choice's options, as said.
    pub options: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// As stored, else its default.
    pub value: Option<Value>,
    /// A quiet line under its label.
    pub hint: Option<String>,
    /// A level's unit, after its value.
    pub unit: Option<String>,
    /// Digits a level's value is shown with.
    pub decimals: u8,
    /// A link row's address.
    pub url: Option<String>,
    /// The id of the page row it sits on; none for the plugin's own page.
    pub page: Option<String>,
    /// A glyph before its label.
    pub glyph: Option<crate::Glyph>,
}

impl PluginRow {
    /// A flags row's options that are on.
    pub fn chosen(&self) -> Vec<String> {
        let Some(Value::Flags(on)) = self.value else { return Vec::new() };
        self.options.iter().enumerate().filter(|(i, _)| on & bit(*i) != 0).map(|(_, o)| o.clone()).collect()
    }

    /// Whether a flags row's option `at` is on.
    pub fn flag_on(&self, at: usize) -> bool {
        matches!(self.value, Some(Value::Flags(on)) if on & bit(at) != 0)
    }

    /// A flags row's bits with option `at` switched.
    pub fn flag_switched(&self, at: usize) -> u64 {
        let on = if let Some(Value::Flags(on)) = self.value { on } else { 0 };
        on ^ bit(at)
    }
}

/// Option `at`'s bit; none past the 64 a value holds.
pub(crate) fn bit(at: usize) -> u64 {
    1u64.checked_shl(at as u32).unwrap_or(0)
}

/// The rows of `rows` on `page` (a page row's id; none for the plugin's own page), in their order.
pub fn page_rows<'a>(rows: &'a [PluginRow], page: Option<&'a str>) -> impl Iterator<Item = &'a PluginRow> {
    rows.iter().filter(move |r| r.page.as_deref() == page)
}

/// How many of the pages opened along `path` still stand in `rows`. `path` holds page row ids: the first
/// on the plugin's own page, each other on the page before it. A page whose row went closes, and those
/// over it.
pub fn pages_standing(rows: &[PluginRow], path: &[String]) -> usize {
    let mut on: Option<&str> = None;
    path.iter()
        .take_while(|id| {
            let stands = rows.iter().any(|r| r.kind == RowKind::Page && r.id == **id && r.page.as_deref() == on);
            on = Some(id.as_str());
            stands
        })
        .count()
}

/// The categories Get plugins has pages for, of plugins in `categories`: each once, in their order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn categories_shown(mut categories: Vec<crate::Category>) -> Vec<crate::Category> {
    categories.sort();
    categories.dedup();
    categories
}

/// Whether a device-controlling plugin's row of `kind` is a setting of the device, rather than about the
/// plugin.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn row_on_device_page(kind: RowKind) -> bool {
    !matches!(kind, RowKind::Link | RowKind::Note)
}

/// A plugin not installed yet, as its install sheet shows it, and its package.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PluginPreview {
    pub card: PluginCard,
    /// The package: the file picked, or the one fetched from a repo.
    pub file: String,
    /// The repo it comes from, which will update it.
    pub repo: Option<String>,
    /// Its author's key (hex), its signature checked; None for an unsigned package (a file, or a
    /// version its repo lists unsigned), which the sheet says.
    pub key: Option<String>,
    /// Its files' digest: Install installs these bytes alone, never others put in the package's place.
    pub digest: String,
}

/// A plugin's words in `lang` (`en` for what that lacks), each language's strings file read by `read`.
fn words_by(read: impl Fn(&str) -> Option<String>, lang: &str) -> BTreeMap<String, String> {
    let mut w = read("en").map(|t| nori_plugin_index::section::strings(&t)).unwrap_or_default();
    if lang != "en" {
        w.extend(read(lang).map(|t| nori_plugin_index::section::strings(&t)).unwrap_or_default());
    }
    w
}

/// An installed plugin's words in `lang`, from its folder's `strings/`.
pub(crate) fn words(dir: &std::path::Path, lang: &str) -> BTreeMap<String, String> {
    words_by(|l| std::fs::read_to_string(dir.join("strings").join(format!("{l}.toml"))).ok(), lang)
}

/// The most characters of a plugin's own `about` shown: what it may do, listed after it, stays in view.
const ABOUT_CHARS: usize = 280;

/// `about` cut to [`ABOUT_CHARS`], an ellipsis marking the cut.
fn shortened(about: String) -> String {
    match about.char_indices().nth(ABOUT_CHARS) {
        Some((at, _)) => format!("{}…", about[..at].trim_end()),
        None => about,
    }
}

/// What a client shows of a plugin of manifest `m`, in its words `w`, with its rows' `stored` values.
fn card(m: &Manifest, w: &BTreeMap<String, String>, stored: &BTreeMap<String, Value>, enabled: bool, repo: Option<String>, held: bool, stopped: Option<Stopped>) -> PluginCard {
    let said = |k: &str| w.get(k).cloned();
    let rows = if stopped == Some(Stopped::Incompatible) { &[][..] } else { &m.rows };
    PluginCard {
        id: m.id.clone(),
        version: m.version.clone(),
        name: said("name").unwrap_or_else(|| m.id.clone()),
        about: said("about").map(shortened),
        enabled,
        repo,
        held,
        stopped,
        points: m.points.iter().map(|p| p.to_string()).collect(),
        overrides: m.overrides.clone(),
        net: m.named_hosts().cloned().collect(),
        server: m.server(),
        any_host: m.any_host().then_some(false),
        lan: m.lan(),
        pipes: m.pipes.clone(),
        pipes_asked: Vec::new(),
        package_id: None,
        bluetooth: m.reaches_devices(),
        usb: !m.usb.is_empty(),
        usb_writes: m.saves_usb() || m.usb.iter().any(|u| !u.controls.is_empty()),
        permissions: m.permissions.clone(),
        hooks: m.hooks.clone(),
        wakes: m.wake.clone(),
        commands: m.commands.clone(),
        cache_bytes: m.cache_bytes,
        asset_bytes: m.assets.iter().map(|a| a.size).sum(),
        rows: rows
            .iter()
            .map(|r| PluginRow {
                id: r.id.clone(),
                kind: r.kind,
                label: said(&r.id).unwrap_or_else(|| r.id.clone()),
                options: r.options.iter().map(|o| said(o).unwrap_or_else(|| o.clone())).collect(),
                min: r.min,
                max: r.max,
                step: r.step,
                value: stored.get(&r.id).cloned().or_else(|| r.initial()),
                hint: r.hint.as_deref().and_then(said),
                unit: r.unit.as_deref().and_then(said),
                decimals: r.decimals,
                url: r.url.clone(),
                page: r.page.clone(),
                glyph: r.glyph,
            })
            .collect(),
    }
}

impl Plugins {
    /// The package at `path`, from `repo` and signed by `key`, as its install sheet shows it, once
    /// it may replace the version installed.
    fn preview(&self, path: String, repo: Option<String>, key: Option<String>, lang: &str) -> Result<PluginPreview, Refusal> {
        let files = crate::package::files(std::path::Path::new(&path))?;
        let get = |n: &str| files.iter().find(|(name, _)| name == n).map(|(_, b)| b);
        let m = Manifest::of_wasm(get("plugin.wasm").ok_or_else(|| Refusal::Unreadable("The plugin package is missing plugin.wasm".into()))?)?;
        self.admits(&m.id, key.as_deref(), crate::Turned::Usual)?;
        let w = words_by(|l| get(&format!("strings/{l}.toml")).map(|b| String::from_utf8_lossy(b).into_owned()), lang);
        Ok(PluginPreview { card: card(&m, &w, &BTreeMap::new(), false, None, false, None), file: path, repo, key, digest: crate::package::digest(&files) })
    }

    pub(crate) fn cards_matching(&self, lang: &str, show: impl Fn(&crate::Installed) -> bool) -> Vec<PluginCard> {
        let paused = self.paused();
        self.installed()
            .into_iter()
            .filter(show)
            .map(|i| {
                let stopped = if !i.runs_here() {
                    Some(Stopped::Incompatible)
                } else if i.crashed {
                    Some(Stopped::Crashed)
                } else {
                    paused.contains(&i.manifest.id).then_some(Stopped::ThisStart)
                };
                let folder = self.folder(&i.manifest.id);
                let shown = card(&i.manifest, &words(&folder, lang), &self.rows(&i.manifest.id), i.enabled, i.repo.clone(), i.held, stopped);
                match crate::package::record(&folder) {
                    Some(r) => {
                        let pipes_asked = if crate::pipes::OPEN_HERE { r.asked() } else { Vec::new() };
                        let any_host = shown.any_host.map(|_| r.any_host);
                        PluginCard { pipes: r.allowed, pipes_asked, any_host, package_id: Some(r.package), ..shown }
                    }
                    None => PluginCard { pipes: Vec::new(), ..shown },
                }
            })
            .collect()
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The installed plugins in `lang`, in their order.
    pub fn cards(&self, lang: String) -> Vec<PluginCard> {
        self.cards_matching(&lang, |_| true)
    }

    /// The `.noriplugin` or plugin folder at `path` as its install sheet shows it, in `lang`; nothing is
    /// installed. A file is unsigned, so it is refused over a plugin whose author's key is pinned.
    pub fn preview_file(&self, path: String, lang: String) -> Result<PluginPreview, Refusal> {
        self.preview(path, None, None, &lang)
    }

    /// `version` of a plugin a repo offers, fetched (and checked against its sha256 and signature) and
    /// shown as its install sheet shows it.
    pub async fn preview_version(&self, version: crate::Version, lang: String) -> Result<PluginPreview, Refusal> {
        let file = self.fetch(&version).await?;
        let shown = self.preview(file.to_string_lossy().into_owned(), Some(version.repo), version.key, &lang);
        if shown.is_err() {
            let _ = std::fs::remove_file(&file);
        }
        shown
    }

    /// Installs what `preview` showed, the very bytes, on when new, letting it open the pipes it listed
    /// and, when it asks, reach any public host (the client asked the user first); its id. A package fetched for it is let go.
    pub fn install_preview(&self, preview: PluginPreview) -> Result<String, Refusal> {
        let file = std::path::PathBuf::from(&preview.file);
        let installed = self.install_as(&file, preview.repo, preview.key, crate::Turned::Usual, Some(&preview.digest), None).map(|m| m.id.clone());
        if file.parent() == Some(self.dir.as_path()) {
            let _ = std::fs::remove_file(&file);
        }
        installed
    }

    /// Installs the `.noriplugin` or plugin folder at `path`, on when new; its id.
    pub fn install_from(&self, path: String) -> Result<String, Refusal> {
        self.install(std::path::Path::new(&path)).map(|m| m.id.clone())
    }

    /// Lets plugin `id` open `pipes`, its card's `pipes_asked` as the sheet asking for them showed them,
    /// while its package is still `package`, the card's `package_id`: another put in its place since, or the
    /// same bytes signed by another key, is refused. One running starts again, so its start opens them.
    pub fn allow_pipes(&self, id: String, package: crate::PackageId, pipes: Vec<PipeGrant>) -> Result<(), Refusal> {
        if crate::package::allow(&self.dir, &id, &package, &pipes)? {
            self.forget_made();
            self.stop(&id);
            if self.installed().iter().any(|i| i.manifest.id == id && i.manifest.extends("lifecycle")) {
                self.worker(&id);
            }
        }
        Ok(())
    }

    /// Lets plugin `id` reach any public host, its card's `any_host` as the sheet asking for it showed
    /// it, while its package is still `package`, the card's `package_id`. Its next request reads it.
    pub fn allow_any_host(&self, id: String, package: crate::PackageId) -> Result<(), Refusal> {
        crate::package::allow_any_host(&self.dir, &id, &package)
    }

    /// Runs action row `row` of plugin `id`.
    pub fn act(&self, id: String, row: String) {
        if crate::casters::builtin(&id) {
            if let Some(me) = self.me.upgrade() {
                self.casters.tell(&me, &id, crate::casters::Job::Action(row));
            }
            return;
        }
        if let Some(w) = self.worker(&id) {
            w.post(move |s, p| {
                // A notification, hook or a row value changing never opens a settings write window.
                // Keep the grant local to this one action, on one device, outside an EQ session.
                let host = s.data();
                let _session = if row == "usb_apply" && host.manifest.rows.iter().any(|r| r.id == row && r.kind == RowKind::Action) && host.manifest.usb.iter().any(|u| !u.controls.is_empty()) {
                    let session = host.usb.hold(&host.id, true, None, std::sync::Arc::new(|| true));
                    if let Some(session) = &session {
                        session.step(crate::usb::Step::Adjust);
                    }
                    session
                } else {
                    None
                };
                p.nori_plugin_lifecycle().call_action(s, &row)
            });
        }
    }

    /// Plugin `id`'s word `key` in `lang`.
    pub fn word(&self, id: String, key: String, lang: String) -> Option<String> {
        if crate::casters::builtin(&id) {
            return crate::casters::word(&key, &lang);
        }
        words(&self.folder(&id), &lang).remove(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, kind: RowKind, page: Option<&str>) -> PluginRow {
        PluginRow { id: id.into(), kind, label: id.into(), options: Vec::new(), min: None, max: None, step: None, value: None, hint: None, unit: None, decimals: 0, url: None, page: page.map(Into::into), glyph: None }
    }

    #[test]
    fn a_long_about_is_cut_so_what_the_plugin_may_do_stays_in_view() {
        let long = "é".repeat(ABOUT_CHARS + 5);
        assert_eq!(shortened(long).chars().count(), ABOUT_CHARS + 1, "cut, with its ellipsis");
        assert_eq!(shortened("Counts letters".into()), "Counts letters");
    }

    #[test]
    fn pages_stand_while_each_row_is_on_the_page_before() {
        let rows = [row("sound", RowKind::Page, None), row("eq", RowKind::Page, Some("sound")), row("bass", RowKind::Level, Some("eq")), row("touch", RowKind::Switch, None)];
        let path = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cases: [(&[&str], usize); 6] = [
            (&[], 0),
            (&["sound"], 1),
            (&["sound", "eq"], 2),
            (&["eq"], 0),
            (&["sound", "gone", "eq"], 1),
            (&["touch"], 0),
        ];
        for (opened, standing) in cases {
            assert_eq!(pages_standing(&rows, &path(opened)), standing, "{opened:?}");
        }
    }
}
