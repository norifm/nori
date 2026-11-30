//! User-facing wording for numbers and errors (mirrors the terminal's text.rs).

use nori_core::numbers;
use nori_core::pages::{ReleaseGroup, ReleaseKind};
use nori_core::profiles::CurveNotice;
use nori_core::settings::ServerKind;
use nori_core::transport::{FailureKind, NetError};
use nori_core::Song;

/// What the desktop says of a kind of profile (nori-core's providers): the only words a provider needs
/// here.
pub struct ProviderWords {
    /// The kind's name, and what a profile of it is called without a name of its own.
    pub name: String,
    /// Under the sign-in form's title, where a plugin kind has no words of its own; nori's own kind has none:
    /// its title stands alone.
    pub note: &'static str,
    /// The login page's button.
    pub add: String,
    /// Under a profile that names no user.
    pub no_user: &'static str,
}

/// The words of `kind`; `plugin_name` is a plugin kind's name in its own words.
pub fn provider(kind: &ServerKind, plugin_name: Option<String>) -> ProviderWords {
    match kind {
        ServerKind::Subsonic => ProviderWords { name: "OpenSubsonic".into(), note: "", add: "Sign In".into(), no_user: "API key" },
        ServerKind::Plugin { id } => {
            let name = plugin_name.unwrap_or_else(|| id.clone());
            ProviderWords { add: format!("Add {name}"), name, note: "From a plugin.", no_user: "No account" }
        }
        ServerKind::Local => ProviderWords { name: "Local files".into(), note: "", add: "Add Local files".into(), no_user: "On this computer" },
    }
}

/// The words of `kind`, a plugin's named in its own words.
pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    provider(kind, kinds.plugin_name(kind.clone(), "en".into()))
}

/// A scrobbling account's service.
pub fn scrobbler(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => "ListenBrainz",
        nori_core::settings::ScrobblerKind::LibreFm => "Libre.fm",
        nori_core::settings::ScrobblerKind::LastFm => "Last.fm",
    }
}

/// What a `kind` account costs, where it does.
pub fn scrobbler_cost(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::LastFm => "Needs Last.fm Pro",
        nori_core::settings::ScrobblerKind::ListenBrainz | nori_core::settings::ScrobblerKind::LibreFm => "",
    }
}

/// The link to where a `kind` account's form finds what it asks (`scrobbler_help_page`).
pub fn scrobbler_help(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match nori_core::scrobblers::scrobbler_help_page(kind).map(|_| kind) {
        Some(nori_core::settings::ScrobblerKind::LastFm) => "Get an API key",
        Some(_) => "Get your token",
        None => "",
    }
}

/// What a `kind` account's address is for.
pub fn scrobbler_address_hint(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => "Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address.",
        nori_core::settings::ScrobblerKind::LibreFm => "Empty for Libre.fm. Another GNU FM server: its API address.",
        nori_core::settings::ScrobblerKind::LastFm => "",
    }
}

/// Who a scrobbling account is, and where, when not its kind's own service.
pub fn scrobbler_detail(a: &nori_core::settings::SavedScrobbler) -> String {
    [a.user.clone(), nori_core::settings::label("", &a.url)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Why a scrobbling account didn't sign in.
pub fn scrobbler_failure(e: &NetError) -> &'static str {
    match e {
        NetError::Transport { kind: FailureKind::Timeout, .. } => "The scrobbling service did not answer in time. Try again.",
        NetError::Transport { .. } => "Could not reach the scrobbling service. Check your connection.",
        NetError::Api { code: 4, .. } | NetError::Http { status: 401 | 403 } => "The service refused the sign-in. Check your token or account credentials.",
        NetError::Api { code: 10 | 13, .. } => "Check your Last.fm API key and shared secret.",
        NetError::Api { code: 14, .. } => "Allow nori on Last.fm before finishing sign-in.",
        NetError::Api { code: 15, .. } => "Your Last.fm approval expired. Start sign-in again.",
        NetError::Api { code: 29, .. } | NetError::Http { status: 429 } => "Too many sign-in attempts. Try again later.",
        NetError::Parse { .. } => "The service sent an unexpected sign-in response. Check the service address.",
        _ => "Could not sign in to the scrobbling service. Try again later.",
    }
}

pub fn scrobbler_approval_failed(e: &NetError) -> &'static str {
    match e {
        NetError::Parse { .. } => "Last.fm did not send an approval token. Start sign-in again.",
        _ => scrobbler_failure(e),
    }
}

pub const SHOW_ALL: &str = "Show all";

pub const PLUGINS: &str = "Plugins";
pub const FROM_A_FILE: &str = "From a file";
pub const INSTALL_FROM_FILE: &str = "Install from file";
pub const PLUGIN_PATH: &str = "A .noriplugin file or a plugin folder";
pub const NO_PLUGINS: &str = "No plugins installed.";
pub const UPDATES: &str = "Updates";
pub const INSTALLED_LIST: &str = "Installed";
pub const ALL: &str = "All";
pub const SEARCH_PLUGINS: &str = "Search plugins";
pub const NONE_FOUND: &str = "No plugins found";
pub const ABOUT: &str = "About";
/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";
pub const PLUGIN_MAY: &str = "What it may do";
pub const PLUGIN_ON: &str = "On";
pub const RESTART: &str = "Restart";
pub const MOVE_UP: &str = "Move up";

/// A category of plugins, as its page is called.
pub fn category(c: nori_plugins::Category) -> &'static str {
    match c {
        nori_plugins::Category::Service => "Services",
        nori_plugins::Category::Device => "Devices",
        nori_plugins::Category::Playback => "Playback",
        nori_plugins::Category::Other => "More",
    }
}
pub const MOVE_DOWN: &str = "Move down";
pub const REMOVE: &str = "Remove";
// A profile's Edit page, under its form: its account, and where its plays go.
pub const ACCOUNT: &str = "Account";
pub const SIGNED_IN: &str = "Signed in";
pub const NOT_SIGNED_IN: &str = "Not signed in";
pub const SIGN_IN: &str = "Sign in";
pub const MANAGE: &str = "Manage";
pub const SCROBBLING: &str = "Scrobbling";
/// A profile's merged sources: what it plays from, browsed as one library.
pub const SOURCES: &str = "Sources";
pub const MERGE_WITH: &str = "Merge with…";
pub const BUILT_IN: &str = "Built in";
pub const ADD_SCROBBLER: &str = "Add scrobbler";
pub const ADD_SOURCE: &str = "Add source";
pub const SCROBBLING_HINT: &str = "Plays go to each one that’s on, whatever this profile plays from";
pub const KEEP_VERSION: &str = "Keep this version";
pub const UNSIGNED: &str = "Unsigned";
pub const VERSIONS: &str = "Versions";
pub const SOURCE: &str = "Source";
pub const SECRET_SET: &str = "Set";
pub const NOT_SET: &str = "Not set";
pub const CHANGE: &str = "Change";
pub const SAVE: &str = "Save";
pub const BACK_UP: &str = "Back up";
pub const BACK_UP_DETAIL: &str = "Settings, sound profiles and plugins, server passwords included, locked with a password.";
pub const RESTORE: &str = "Restore a backup";
pub const RESTORE_DETAIL: &str = "Its settings replace these. Your profiles stay.";
pub const BACKUP_SAVED: &str = "Backup saved";
pub const BACKUP_PASSWORD: &str = "The backup's password";

/// Asks for the file a backup is saved to, or restored from.
pub fn backup_path(restore: bool) -> &'static str {
    if restore { "Backup file to restore" } else { "File to save the backup to" }
}

/// Why a backup couldn't be made or restored.
pub fn backup_failed(f: &nori_host::desktop::BackupFailure) -> String {
    use nori_core::backup::BackupError as E;
    use nori_host::desktop::BackupFailure as F;
    match f {
        F::Backup(E::NoPassword) => "Set a password for the backup".into(),
        F::Backup(E::WrongPassword) => "Could not unlock the backup. Check the password and file.".into(),
        F::Backup(E::NotABackup) => "That isn't a nori backup".into(),
        F::Backup(E::Newer) => "Made by a newer nori: update to restore it".into(),
        F::Backup(E::Damaged) => "The backup is damaged".into(),
        F::Backup(E::Database) => "The settings couldn't be read or saved".into(),
        F::ReadFile(_) => "Could not read the backup file. Check that it exists and you can open it.".into(),
        F::WriteFile(_) => "Could not save the backup file. Check free space or choose another folder.".into(),
    }
}

/// What a restore brought back, the plugins that didn't come back as they were named.
pub fn restored(r: &nori_core::backup::Restored) -> String {
    use nori_plugins::PluginReturn as P;
    let status = match r.warning {
        Some(nori_core::backup::RestoreWarning::Favorites) => "Settings restored. Some favorites could not be saved.",
        None => "Restored",
    };
    let mut said = vec![status.to_string()];
    said.extend(r.plugins.iter().filter_map(|p| match &p.outcome {
        P::AsKept => None,
        P::Other { version } => Some(format!("{} came back at {version}", p.id)),
        P::FromFile => Some(format!("{} was installed from a file: install it again", p.id)),
        P::Unavailable { reason } => Some(format!("{} could not be restored. {reason}", p.id)),
    }));
    said.join(" · ")
}
pub const INSTALL: &str = "Install";
pub const UPDATE: &str = "Update";
pub const INSTALLED: &str = "Installed";
pub const INSTALLING: &str = "Installing…";
pub const PLUGIN_INSTALLED: &str = "Plugin installed";
pub const GET_PLUGINS: &str = "Get plugins";
pub const PROVIDER_CHOOSE: &str = "Choose a provider";

/// The first run's words: the welcome, its sign-ins, and the questions once a profile is in.
pub fn first_run() -> crate::FirstRunWords {
    crate::FirstRunWords {
        title: "Welcome to nori".into(),
        where_music: "WHERE'S YOUR MUSIC?".into(),
        restore: RESTORE.into(),
        sign_in: "Sign in".into(),
        connect: "Connect".into(),
        installing: INSTALLING.into(),
        skip: "Skip".into(),
        next: "Continue".into(),
        start: "Start listening".into(),
    }
}

/// The plugins picked on the welcome that would not install, by name.
pub fn welcome_refused(names: &[String]) -> String {
    format!("Couldn't install {}", names.join(", "))
}
pub const BACKUP_WORKING: &str = "Working…";

/// A first-run question's title.
pub fn setup_step(step: nori_core::setup::SetupStep) -> &'static str {
    use nori_core::setup::SetupStep as S;
    match step {
        S::Listening => "Between songs",
        S::Data => "On mobile data",
        S::Look => "Make it yours",
    }
}

/// A first-run answer's name and what it does.
pub fn setup_answer(answer: nori_core::setup::SetupAnswer) -> (&'static str, &'static str) {
    use nori_core::setup::SetupAnswer as A;
    match answer {
        A::NoMixing => ("No mixing", "Songs play whole, one after another"),
        A::AutoMix => ("AutoMix", "Blends each song into the next, on the beat"),
        A::AutoMixDj => ("DJ", "Loops, tempo bends and drops, like a DJ"),
        A::Original => ("Original quality", "Files as they are on your server"),
        A::High => ("High quality", "192 kbps, about 1.4 MB a minute"),
        A::SaveData => ("Save data", "128 kbps, about 1 MB a minute"),
    }
}
/// Why a profile of plugin `name`'s kind doesn't open here.
pub fn profile_waits(name: &str, wait: nori_core::providers::ProfileWait) -> String {
    use nori_core::providers::ProfileWait as W;
    match wait {
        W::Install => format!("This profile plays from {name}, a plugin that isn’t installed."),
        W::Update => format!("This profile plays from {name}, a plugin being updated for this version of nori."),
        W::TurnOn => format!("This profile plays from {name}, a plugin that’s off."),
        W::PluginsOn => format!("This profile plays from {name}, a plugin, and plugins are off."),
        W::NoPlugins => format!("This profile plays from {name}, a plugin, which can’t run here."),
    }
}
pub const PROVIDER_SUBSONIC_ABOUT: &str = "Navidrome and other servers";
pub const PROVIDER_LOCAL_ABOUT: &str = "Music in folders on this computer";
pub const CONTINUE_AS_GUEST: &str = "Continue as guest";
/// The button that adds a provider and opens its sign-in.
pub fn provider_sign_in(name: &str) -> String {
    format!("Sign in to {name}")
}
pub const LOOK_AGAIN: &str = "Look again";
pub const LOOKING: &str = "Looking…";
pub const REPOS: &str = "Repos";
pub const ADD_REPO: &str = "Add repo";
pub const ADD: &str = "Add";
pub const REPO_HINT: &str = "user/repo or https://…/index.json";
pub const RENAME_REPO: &str = "Rename repo";
pub const RENAME: &str = "Rename";
pub const TRUST_REPO: &str = "This repo isn’t nori’s. Its plugins can do what their pages say; add it only if you trust it.";

pub const REMOVE_PLUGIN_NOTE: &str = "Its settings go with it.";
pub const INSTALLED_ON: &str = "It turns on once installed.";

/// The name the ask sheet sends back when a removal of downloads is confirmed.
pub const REMOVE_DOWNLOADS: &str = "remove-downloads";

/// Asks before removing `n` downloads, and what that does.
pub fn remove_downloads(n: usize) -> (String, &'static str) {
    if n == 1 { ("Remove the download?".into(), "It no longer plays offline.") } else { (format!("Remove {n} downloads?"), "They no longer play offline.") }
}

/// Asks before profile `name` is removed: the question, and what goes with it.
pub fn remove_profile(name: &str) -> (String, &'static str) {
    (format!("Remove {name}?"), "What nori keeps for it on this computer goes with it.")
}

/// Asks before removing `name`.
pub fn remove_plugin(name: &str) -> String {
    format!("Remove {name}?")
}

/// Asks before installing `name` at `version`.
pub fn install_version(name: &str, version: &str) -> String {
    format!("Install {name} {version}?")
}

/// The install sheet's lines for `p`: what it says of itself, what it is and may reach, where it comes
/// from, and that it turns on (a new one, or one the first screen chose).
pub fn preview_note(p: &nori_plugins::PluginPreview, turns_on: bool, repos: &[nori_plugins::Repo]) -> Vec<String> {
    let c = &p.card;
    let from = p.repo.as_ref().map(|url| format!("From {}", nori_plugins::repo_called(url.clone(), repos.to_vec()).unwrap_or_else(|| OFFICIAL_REPO.into())));
    let unsigned = p.key.is_none().then(|| UNSIGNED.to_string());
    let bluetooth = c.bluetooth.then(|| REACHES_BLUETOOTH.to_string());
    c.about.iter().cloned().chain([plugin_is(&c.points, !c.overrides.is_empty()), plugin_reach(c)]).chain(bluetooth).chain(from).chain(unsigned).chain(turns_on.then(|| INSTALLED_ON.to_string())).filter(|l| !l.is_empty()).collect()
}

pub const REACHES_BLUETOOTH: &str = "Reaches Bluetooth devices.";
pub const FILES: &str = "Files";
pub const ASSETS_ON_MOBILE: &str = "Download on mobile data";

/// Where a plugin's asset stands: "12 MB, not downloaded", "Downloading, 40%".
pub fn asset_state(a: &nori_plugins::AssetLine) -> String {
    use nori_plugins::AssetState;
    match a.state {
        AssetState::Missing => format!("{} MB, not downloaded", a.size.div_ceil(1 << 20)),
        AssetState::WaitingForWifi => "Waiting for Wi-Fi".into(),
        AssetState::Fetching { done, total } => format!("Downloading, {}%", (done * 100).checked_div(total).unwrap_or(0)),
        AssetState::Ready => "Downloaded".into(),
        AssetState::Failed => "Couldn’t download".into(),
    }
}
pub const BATTERY: &str = "Battery";
pub const DEVICE_SETTINGS: &str = "Device settings";

pub fn noise(n: nori_plugins::Noise) -> &'static str {
    use nori_plugins::Noise;
    match n {
        Noise::Off => "Normal",
        Noise::Canceling => "ANC",
        Noise::Transparency => "Transparent",
        Noise::Adaptive => "Adaptive",
    }
}

/// A device's name and its battery: "WH-1000XM5 · 80%".
pub fn with_level(name: &str, level: u8) -> String {
    format!("{name} · {level}%")
}

/// Each battery a device has: "80%", or "Left 80% · Right 70% · Case 50%"; empty when it said none.
pub fn battery(b: &nori_plugins::Battery) -> String {
    if let Some(s) = b.single {
        return format!("{s}%");
    }
    [("Left", b.left), ("Right", b.right), ("Case", b.case)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v}%"))).collect::<Vec<_>>().join(" · ")
}

/// What a plugin is, from the extension points it fills and whether it overrides nori's values.
pub fn plugin_is(points: &[String], overrides: bool) -> String {
    let mut is: Vec<&str> = Vec::new();
    for p in points {
        let word = match p.as_str() {
            "provider" => "a music source",
            "sound-stage" => "a sound effect",
            "automix" => "a mixer",
            "lyrics" => "a lyrics source",
            "scrobbler" => "a scrobbler",
            "device-control" => "a device control",
            "notification" => "a notification control",
            "hooks" | "deciders" | "slots" | "preparation" => "a playback helper",
            _ => continue,
        };
        if !is.contains(&word) {
            is.push(word);
        }
    }
    let mut said = if is.is_empty() { String::new() } else { format!("It’s {}.", is.join(", ")) };
    if overrides {
        said.push_str(if said.is_empty() { "It changes playback values." } else { " It changes playback values." });
    }
    said
}

/// What a plugin may reach and do: the hosts it sends to, nori's values it changes, the session, what
/// wakes it or nori for it, and the room it takes.
pub fn update_to(version: &str) -> String {
    format!("Update to {version}")
}

pub fn update_line(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

pub fn plugin_count(n: usize) -> String {
    count(n as u32, "plugin", "plugins")
}

pub fn plugin_reach(c: &nori_plugins::PluginCard) -> String {
    plugin_may(c).join(" ")
}

/// [`plugin_reach`], a line each.
pub fn plugin_may(c: &nori_plugins::PluginCard) -> Vec<String> {
    use nori_plugins::{Hook, Permission, WakeEvent};
    let mut said = Vec::new();
    match (c.net.is_empty(), c.lan) {
        (false, false) => said.push(format!("Connects to {}.", c.net.join(", "))),
        (false, true) => said.push(format!("Connects to {} and devices on your network.", c.net.join(", "))),
        (true, true) => said.push("Connects to devices on your network.".into()),
        (true, false) => {}
    }
    if !c.overrides.is_empty() {
        said.push(format!("Changes {}.", c.overrides.join(", ")));
    }
    for p in &c.permissions {
        said.push(match p {
            Permission::PlaybackRead => "Sees what plays and the queue.",
            Permission::PlaybackControl => "Controls playback and the queue.",
            Permission::LibraryRead => "Searches your library.",
            Permission::LibraryWrite => "Changes favorites and playlists.",
            Permission::Subsonic => "Uses your server's API as you.",
            Permission::Schedule => "Wakes now and then, never while music plays with the screen off.",
        }
        .into());
    }
    if c.hooks.contains(&Hook::LyricLine) {
        said.push("Wakes at each lyric line while music plays.".into());
    }
    if c.wakes.contains(&WakeEvent::BluetoothConnected) || c.wakes.contains(&WakeEvent::Boot) {
        said.push("Starts nori while it is closed (on a phone).".into());
    }
    if !c.commands.is_empty() {
        said.push(format!("Lets other apps run: {}.", c.commands.join(", ")));
    }
    if c.cache_bytes > 0 {
        said.push(format!("Keeps up to {} MB of cache.", c.cache_bytes.div_ceil(1 << 20)));
    }
    if c.asset_bytes > 0 {
        said.push(format!("Downloads {} MB of files.", c.asset_bytes.div_ceil(1 << 20)));
    }
    said
}

/// Why a plugin wasn't installed.
pub fn plugin_refused(r: &nori_plugins::Refusal) -> String {
    use nori_plugins::Refusal;
    match r {
        Refusal::Unreadable(_) => "Could not read the plugin package. Get a fresh copy and try again.".into(),
        Refusal::Api(v) => format!("This plugin requires API version {v}. Check for a compatible version of nori or the plugin."),
        Refusal::Needs(what) => format!("This plugin requires features unavailable in this version of nori ({}).", what.join(", ")),
        Refusal::Id => "The plugin ID is invalid.".into(),
        Refusal::UnknownKey(key) => format!("The plugin uses an unknown setting ({key})."),
        Refusal::Signature => "Could not verify the plugin's signature.".into(),
        Refusal::OtherKey => "The signing key differs from the installed plugin's key. Get a package signed by the original author.".into(),
    }
}

/// Why safe mode keeps a plugin from running.
pub fn plugin_stopped(stopped: nori_plugins::Stopped) -> &'static str {
    match stopped {
        nori_plugins::Stopped::Crashed => "Off: nori stopped while it ran",
        nori_plugins::Stopped::ThisStart => "Off until nori starts again",
    }
}

/// Why plugins are off at this start: the `names` of those nori stopped in, or none for a start that
/// didn't finish.
pub fn plugins_safe(safe: &nori_plugins::SafeStart, names: &[String]) -> String {
    match safe {
        nori_plugins::SafeStart::Crashed { .. } => format!("nori stopped while {} was running. It’s off now.", names.join(", ")),
        nori_plugins::SafeStart::AllOff => "nori didn’t finish starting last time. Plugins are off until it starts again.".into(),
    }
}

/// Plugins updated on their own: each one's name and new version.
pub fn plugins_updated(updated: &[(String, String)]) -> String {
    let each: Vec<String> = updated.iter().map(|(name, to)| format!("{name} to {to}")).collect();
    format!("Updated {}", each.join(", "))
}

/// A plugin's level at its step: whole numbers for whole steps.
pub fn level(v: f32, step: f32) -> String {
    let places = if step >= 1.0 { 0 } else { (-step.log10()).ceil().clamp(1.0, 3.0) as usize };
    format!("{v:.places$}")
}

/// A plugin's level with `decimals` digits, then its unit.
pub fn plugin_level(v: f64, decimals: u8, unit: Option<&str>) -> String {
    let d = decimals as usize;
    match unit {
        Some(u) => format!("{v:.d$} {u}"),
        None => format!("{v:.d$}"),
    }
}

/// A plugin's status row's value; `options` name a choice's.
pub fn plugin_value(v: &nori_plugins::Value, options: &[String]) -> String {
    use nori_plugins::Value;
    match v {
        Value::Switch(on) => (if *on { "On" } else { "Off" }).into(),
        Value::Choice(i) => options.get(*i as usize).cloned().unwrap_or_default(),
        Value::Flags(f) => format!("{f:#x}"),
        Value::Level(l) => level(*l as f32, 0.01),
        Value::Text(t) => t.clone(),
    }
}

pub const OFFICIAL_REPO: &str = "nori’s own";

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| OFFICIAL_REPO.into())
}

pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest)
}

/// Why a repo couldn't be read or added.
pub fn repo_problem(p: nori_plugins::RepoProblem) -> &'static str {
    use nori_plugins::RepoProblem as P;
    match p {
        P::Unreachable => "Could not reach the repository. Check your connection.",
        P::NotFound => "Repository index missing. Check the address.",
        P::Authentication => "The repository requires sign-in.",
        P::Forbidden => "The repository denied access.",
        P::RateLimited => "The repository is busy. Try again later.",
        P::Server => "The repository server returned an error. Try again later.",
        P::Http => "The repository refused the request.",
        P::NotARepo => "Invalid nori repository index. Check the address.",
    }
}

/// A repo that couldn't be read, in the browser.
pub fn repo_failed(f: &nori_plugins::RepoFailure) -> String {
    format!("{} · {}", repo_name(&f.repo), repo_problem(f.problem))
}

/// A group's head in the search field's preview.
pub fn preview_group(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => "SONGS",
        SearchKind::Albums => "ALBUMS",
        SearchKind::Artists => "ARTISTS",
        SearchKind::Playlists => "PLAYLISTS",
    }
}

/// The top result's head in the search field's preview.
pub const TOP_RESULT_GROUP: &str = "TOP RESULT";

/// A kind's chip on the search page.
pub fn search_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => "Songs",
        SearchKind::Albums => "Albums",
        SearchKind::Artists => "Artists",
        SearchKind::Playlists => "Playlists",
    }
}

/// What the top result is, over its name.
pub fn top_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => "SONG",
        SearchKind::Albums => "ALBUM",
        SearchKind::Artists => "ARTIST",
        SearchKind::Playlists => "PLAYLIST",
    }
}

/// A scope's chip on the search page, as Android's.
pub fn search_scope(scope: nori_core::search::SearchScope) -> &'static str {
    use nori_core::search::SearchScope;
    match scope {
        SearchScope::Everything => "Everything",
        SearchScope::Library => "In library",
        SearchScope::Providers => "Not in library yet",
    }
}

/// The server search failed and the offline answer stays, as Android says it.
pub fn search_fallback(reason: Option<&str>) -> String {
    match reason {
        Some(r) => format!("Server search failed: {r} — showing offline results"),
        None => "Server search failed — showing offline results".into(),
    }
}

pub const ALL_RESULTS: &str = "All results";
/// Home's title.
pub const LISTEN_NOW: &str = "Listen now";
pub const MIXING: &str = "MIXING";

/// What to say about a device's AutoEQ curve, and the button's word.
pub fn curve_notice(n: &CurveNotice) -> (String, &'static str) {
    match n {
        CurveNotice::Offer { entry, .. } => (format!("{} connected. Use its AutoEQ curve?", entry.name), "Apply"),
        CurveNotice::Applied { curve, .. } => (format!("Using AutoEQ for {curve}"), "Undo"),
    }
}

pub fn count(n: impl Into<u64>, one: &str, many: &str) -> String {
    let n = n.into();
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The lyrics service lyrics came from, by name.
pub fn lyrics_origin(origin: &nori_core::lyrics_sources::LyricsOrigin, plugin_name: &dyn Fn(&str) -> String) -> String {
    use nori_core::lyrics_sources::LyricsOrigin;
    let said = match origin {
        LyricsOrigin::Server => "your server",
        LyricsOrigin::Binilyrics => "BiniLyrics",
        LyricsOrigin::BetterLyrics => "BetterLyrics",
        LyricsOrigin::Paxsenix | LyricsOrigin::PaxsenixMusixmatch | LyricsOrigin::PaxsenixSpotify => "PaxSenix",
        LyricsOrigin::LyricsPlus => "LyricsPlus",
        LyricsOrigin::Unison => "Unison",
        LyricsOrigin::Netease => "NetEase",
        LyricsOrigin::Kugou => "KuGou",
        LyricsOrigin::Lrclib => "LRCLIB",
        LyricsOrigin::YoutubeMusic => "YouTube Music",
        LyricsOrigin::Plugin { id } => return plugin_name(id),
    };
    said.to_string()
}

/// A Home shelf's title.
pub fn home_row(row: nori_core::settings::HomeRow) -> &'static str {
    use nori_core::settings::HomeRow;
    match row {
        HomeRow::Recent => "Recently played",
        HomeRow::Newest => "Recently added",
        HomeRow::Frequent => "Most played",
        HomeRow::Starred => "Favorites",
        HomeRow::Random => "Random",
        HomeRow::Playlists => "Playlists",
        HomeRow::Pinned => "Pinned",
        HomeRow::TopSongs => "Top songs",
    }
}

/// One of the album grid's orders (`browse::album_sorts`).
/// One of the songs list's orders, by the name the core keeps it under (`browse::song_sorts`).
pub fn song_sort(name: &str) -> &'static str {
    match name {
        "ARTIST" => "Artist",
        "ALBUM" => "Album",
        "YEAR" => "Year",
        "ADDED" => "Added",
        "PLAYS" => "Most played",
        "LONGEST" => "Longest",
        _ => "Title",
    }
}

/// The download queue on the Downloads page: "4 to go · 1 failed", or that nothing is downloading.
pub fn download_queue(waiting: usize, failed: usize) -> String {
    let parts: Vec<String> = [(waiting > 0).then(|| format!("{waiting} to go")), (failed > 0).then(|| format!("{failed} failed"))].into_iter().flatten().collect();
    if parts.is_empty() { "Nothing downloading".into() } else { parts.join(" · ") }
}

/// Whose plays the listening stats count, as their chip names it.
pub fn stats_source(s: nori_core::browse::StatsSource) -> &'static str {
    match s {
        nori_core::browse::StatsSource::Device => "This device",
        nori_core::browse::StatsSource::ServerAccount => "All devices",
    }
}

/// How far back the listening stats count, as their chip names it.
pub fn stats_period(p: nori_core::browse::StatsPeriod) -> &'static str {
    use nori_core::browse::StatsPeriod;
    match p {
        StatsPeriod::Week => "Week",
        StatsPeriod::Month => "Month",
        StatsPeriod::Year => "Year",
        StatsPeriod::AllTime => "All time",
    }
}

/// Under the play count: the time listened; the server knows none.
pub fn stats_headline(p: &nori_core::browse::StatsPage) -> String {
    match p.source {
        nori_core::browse::StatsSource::Device => format!("plays · {} listened", nori_core::numbers::clock(p.stats.listened_ms / 1000, false)),
        nori_core::browse::StatsSource::ServerAccount => "plays on your server account".into(),
    }
}

/// What the server account's figures are, or why they are missing or old.
pub fn stats_server_note(h: Option<nori_core::browse::ServerHistory>) -> &'static str {
    use nori_core::browse::ServerHistory;
    match h {
        Some(ServerHistory::Unreached) => "Your server didn’t answer. Showing the plays fetched before.",
        Some(ServerHistory::Unavailable) => "Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login.",
        Some(ServerHistory::Current) | None => "Navidrome counts plays from when it was updated to 0.59, without skips or time listened.",
    }
}

const WEEKDAYS: [&str; 7] = ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"];

/// "Most around 21:00, mostly on Fridays"; none when nothing was played.
pub fn stats_habit(p: &nori_core::browse::StatsPage) -> Option<String> {
    let hour = p.busiest_hour?;
    Some(match p.busiest_weekday.and_then(|d| WEEKDAYS.get(d as usize)) {
        Some(day) => format!("Most around {hour}:00, mostly on {day}"),
        None => format!("Most around {hour}:00"),
    })
}

/// What a number under the listening stats' headline counts.
pub fn stat_kind(k: nori_core::browse::StatKind) -> &'static str {
    use nori_core::browse::StatKind;
    match k {
        StatKind::Songs => "songs",
        StatKind::Artists => "artists",
        StatKind::Albums => "albums",
        StatKind::Skips => "skips",
        StatKind::ActiveDays => "active days",
        StatKind::DayStreak => "day streak",
    }
}

pub const TOP_SONGS: &str = "Top songs";
pub const TOP_ARTISTS: &str = "Top artists";
pub const TOP_ALBUMS: &str = "Top albums";
pub const TOP_GENRES: &str = "Top genres";

pub fn album_sort(sort: nori_core::browse::AlbumSort) -> &'static str {
    use nori_core::browse::AlbumSort;
    match sort {
        AlbumSort::ByName => "Title",
        AlbumSort::ByArtist => "Artist",
        AlbumSort::ArtistRows => "Artist",
        AlbumSort::Newest => "Added",
        AlbumSort::Recent => "Played",
        AlbumSort::Frequent => "Most played",
        AlbumSort::Starred => "Favorites",
        AlbumSort::ByYear => "Year",
        AlbumSort::Random => "Random",
        AlbumSort::ByGenre => "Genres",
    }
}

/// A decade by its first year: "1990s".
pub fn decade(start: u32) -> String {
    format!("{start}s")
}

pub fn songs(n: usize) -> String {
    count(n as u64, "song", "songs")
}

pub fn albums(n: u32) -> String {
    count(n, "album", "albums")
}

/// An artist page's list head: "14 releases · 162 songs", or the songs its page lists where it has no releases.
pub fn artist_caption(releases: usize, songs_in_releases: usize, songs_listed: usize) -> String {
    if releases == 0 {
        return if songs_listed > 0 { songs(songs_listed) } else { String::new() };
    }
    let mut parts = vec![count(releases as u64, "release", "releases")];
    if songs_in_releases > 0 {
        parts.push(songs(songs_in_releases));
    }
    parts.join(" · ")
}

/// An artist's shelf heading: "Albums", "EPs", or a type nori does not know by its tag ("Mixtapes").
pub fn release_shelf(g: &ReleaseGroup) -> String {
    match g.kind {
        ReleaseKind::Album => "Albums".into(),
        ReleaseKind::Ep => "EPs".into(),
        ReleaseKind::Single => "Singles".into(),
        ReleaseKind::Live => "Live".into(),
        ReleaseKind::Compilation => "Compilations".into(),
        ReleaseKind::Soundtrack => "Soundtracks".into(),
        ReleaseKind::Remix => "Remixes".into(),
        ReleaseKind::Other => "Others".into(),
        ReleaseKind::Tagged if g.tag.ends_with('s') => g.tag.clone(),
        ReleaseKind::Tagged => format!("{}s", g.tag),
    }
}

/// "12 songs · 48:10".
/// What a card of `kind` (0 an album, 1 an artist, 2 a playlist) knew of its page's list, each part only
/// when known: "2019 · 12 songs · 48:10", "14 releases".
pub fn known_caption(kind: i32, year: i32, n: i32, seconds: i32) -> String {
    let mut parts = Vec::new();
    if year > 0 {
        parts.push(year.to_string());
    }
    match kind {
        1 if n > 0 => parts.push(count(n as u64, "release", "releases")),
        1 => {}
        _ if n > 0 => parts.push(songs(n as usize)),
        _ => {}
    }
    if kind != 1 && seconds > 0 {
        parts.push(numbers::clock(seconds as i64, false));
    }
    parts.join(" · ")
}

pub fn songs_caption(n: usize, seconds: u64) -> String {
    format!("{} · {}", songs(n), numbers::clock(seconds as i64, false))
}

/// "FLAC 24/96.0", "MP3 320 kbps".
pub fn quality(s: &Song) -> Option<String> {
    numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate)
}

pub fn playback_error(kind: nori_core::model::PlaybackError) -> &'static str {
    use nori_core::model::PlaybackError as E;
    match kind {
        E::Output => "Could not play through the audio output. Check the device or choose another output.",
        E::Network => "Could not reach the music server. Check your connection.",
        E::Source => "Could not read the song from its source. Check that you still have access.",
        E::Audio => "The audio is unsupported or damaged.",
        E::MissingFile => "The song file is missing.",
        E::Other => "Playback failed. Try playing the song again.",
    }
}

pub fn playlist_load_failed(e: &NetError) -> String {
    let why = match e {
        NetError::Db { .. } => "Could not read the saved playlists.",
        NetError::Http { status: 401 } | NetError::Api { code: 40, .. } => "Sign in again.",
        NetError::Http { status: 403 } | NetError::Api { code: 50, .. } => "The server denied access.",
        NetError::Http { status } => return format!("Could not load playlists (HTTP {status})."),
        NetError::Parse { .. } => "The server sent an unexpected reply.",
        NetError::Transport { kind: FailureKind::Timeout, .. } => "The server timed out. Try again.",
        NetError::Transport { .. } => "Check your connection and server address.",
        _ => "Try again or check your server.",
    };
    format!("Could not load playlists. {why}")
}

pub fn sound_error(e: &nori_core::settings::SoundError) -> &'static str {
    use nori_core::settings::SoundError as E;
    match e {
        E::NoFilters => "The preset has no filters.",
        E::Db(_) => "Could not save the sound settings.",
    }
}

pub fn plugin_menu_failed(e: nori_plugins::MenuError) -> &'static str {
    match e {
        nori_plugins::MenuError::Unavailable => "The plugin is unavailable. Check that it is still installed and on.",
        nori_plugins::MenuError::ActionFailed => "The plugin could not complete the action.",
    }
}

pub fn download_failure(why: Option<nori_core::transfers::DownloadFailure>) -> String {
    use nori_core::transfers::DownloadFailure as E;
    match why {
        Some(E::Authentication) => "Sign in again",
        Some(E::Forbidden) => "Access denied",
        Some(E::NotFound) => "Song file missing",
        Some(E::Network) => "Could not reach the server",
        Some(E::Timeout) => "The server timed out",
        Some(E::Storage) => "Could not save the file",
        Some(E::Http { status }) => return format!("Server error (HTTP {status})"),
        Some(E::Other) | None => "Download failed",
    }.into()
}

pub const LYRICS_FAILED: &str = "Could not load lyrics.";

pub fn update_failed(e: &NetError) -> String {
    let why = match e {
        NetError::Transport { kind: FailureKind::Timeout, .. } => "The update service timed out. Try again.",
        NetError::Transport { .. } => "Could not reach the update service. Check your connection.",
        NetError::Http { status: 403 | 429 } => "The update service limited access. Try again later.",
        NetError::Http { status } => return format!("Could not check for updates (HTTP {status}). Try again later."),
        NetError::Parse { .. } => "The update service sent an unexpected reply. Try again later.",
        _ => "Try again later.",
    };
    format!("Could not check for updates. {why}")
}

pub fn beat_failure(why: nori_core::beat_model::BeatFailure) -> String {
    use nori_core::beat_model::BeatFailure as E;
    let why = match why {
        E::Network => "The download server could not be reached.",
        E::Http => "The download server refused the request.",
        E::InvalidResponse => "The download server sent an unexpected reply.",
        E::WrongFile => "The downloaded file did not pass verification.",
        E::Storage => "The file could not be saved.",
    };
    format!("Could not download the AutoMix beat model. {why} nori will try again at the next song.")
}

pub fn net_error(e: &NetError) -> String {
    let said = match e {
        NetError::Transport { kind, .. } => match kind {
            FailureKind::Metered => "This server is set to Wi-Fi only",
            FailureKind::UnknownHost => "Server not found. Check the address.",
            FailureKind::Connect => "Nothing is answering at that address. Is the port right, and is the server running?",
            FailureKind::Timeout => "The server did not answer in time.",
            FailureKind::Tls => "The server's certificate was not accepted.",
            FailureKind::Cleartext => "Cleartext HTTP was refused; use https://",
            FailureKind::ProxyUnreachable => "The proxy is not answering. Check its address, and that it is running.",
            FailureKind::ProxyLogin => "The proxy did not accept the login. Check its user and password.",
            FailureKind::ProxyNoRoute => "The proxy could not reach the server. Check the server's address.",
            _ => "",
        },
        NetError::Http { status } => return format!("HTTP {status}"),
        NetError::Api { code: 40, .. } => "Wrong user name or password.",
        NetError::Api { code: 41, .. } => "This server does not support token authentication.",
        NetError::Api { code: 50, .. } => "This user is not allowed to do that.",
        NetError::Api { reason, .. } => return reason.clone(),
        NetError::Parse { .. } => "That address answered, but not like a Subsonic server. Check the URL (and any reverse-proxy path).",
        NetError::Db { reason } => return format!("database: {reason}"),
        NetError::LocalScan { reason } => return reason.clone(),
    };
    if said.is_empty() {
        let NetError::Transport { detail, .. } = e else { return String::new() };
        return detail.clone().unwrap_or_default();
    }
    said.to_string()
}

/// A line of a song's menu (menus.rs's `song_menu`).
pub fn song_action(a: &nori_core::menus::SongAction) -> String {
    use nori_core::menus::SongAction as A;
    match a {
        A::Favourite { on: true } => "Add to favorites".into(),
        A::Favourite { on: false } => "Remove from favorites".into(),
        A::PlayNext => "Play next".into(),
        A::AddToQueue => "Add to queue".into(),
        A::AddToPlaylist => "Add to playlist".into(),
        A::RemoveDownload => "Remove download".into(),
        A::StopDownload => "Stop download".into(),
        A::Download => "Download".into(),
        A::GoToAlbum { .. } => "Go to album".into(),
        A::GoToArtist { name, named: true, .. } => format!("Go to {name}"),
        A::GoToArtist { named: false, .. } => "Go to artist".into(),
        A::AddToLibrary => "Add to library".into(),
        A::Lyrics => "Lyrics timing".into(),
        A::SleepTimer => "Sleep timer".into(),
        A::Radio => "Radio".into(),
        A::ExcludeFromMixes { on: true } => "Exclude from mixes".into(),
        A::ExcludeFromMixes { on: false } => "Include in mixes".into(),
        A::Share => "Share link".into(),
        A::Details => "Details".into(),
    }
}

/// One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
pub fn sleep_choice(c: &nori_core::menus::SleepChoice) -> String {
    match c {
        c if c.end_of_track => "End of track".into(),
        c if c.songs > 0 => format!("After {} songs", c.songs),
        c if c.minutes > 0 => format!("{} minutes", c.minutes),
        _ => "Off".into(),
    }
}

/// Where lyrics came from and how finely they are timed: "From LRCLIB · timed line by line".
pub fn lyrics_from(origin: &nori_core::lyrics_sources::LyricsOrigin, synced: bool, word_timed: bool, plugin_name: &dyn Fn(&str) -> String) -> String {
    let timed = if !synced { "not timed" } else if word_timed { "timed word by word" } else { "timed line by line" };
    format!("From {} · {timed}", lyrics_origin(origin, plugin_name))
}

/// Who moved the lyrics' timing, and by how much.
pub fn lyrics_timing(t: nori_core::LyricsTiming) -> String {
    use nori_core::LyricsTiming as T;
    match t {
        T::NotChecked => "Not checked against the singing yet".into(),
        T::DoesNotFit => "Checked against the singing: does not fit".into(),
        T::Unsure => "Checked against the singing: can't tell".into(),
        T::Automatic { ms: 0 } => "Checked against the singing: on time".into(),
        T::Automatic { ms } => format!("Adjusted automatically by {ms:+} ms"),
        T::Yours { ms, .. } => format!("Adjusted by you: {ms:+} ms"),
    }
}

/// The lyrics' shift, "+0.25 s".
pub fn lyrics_shift(ms: i64) -> String {
    format!("{:+.2} s", ms as f64 / 1000.0)
}

pub const EXCLUDED_FROM_MIXES: &str = "Left out of mixes";
pub const BACK_IN_MIXES: &str = "Back in mixes";
pub const SHARE_FAILED: &str = "The server made no link";

pub fn added_to_playlist(name: &str) -> String {
    format!("Added to {name}")
}

/// What a playlist the picker offers has of the `asked` songs: its `count` of songs when none, else how many.
pub fn playlist_holds(holds: u32, asked: u32, count: u32) -> String {
    match holds {
        0 => songs(count as usize),
        _ if holds == asked && asked == 1 => "Has it".into(),
        _ if holds == asked => format!("Has all {asked}"),
        _ => format!("Has {holds} of {asked}"),
    }
}

pub fn playlist_created(name: &str) -> String {
    format!("Made {name}")
}

pub fn removed_from_playlist(name: &str) -> String {
    format!("Removed from {name}")
}

pub fn playlist_renamed(name: &str) -> String {
    format!("Renamed to {name}")
}

pub fn playlist_deleted(name: &str) -> String {
    format!("Deleted {name}")
}

pub const REMOVE_FROM_PLAYLIST: &str = "Remove from playlist";
pub const MOVED: &str = "Moved";

/// A playlist of source `source`, which takes only that source's songs.
pub fn takes_only_its_songs(source: &str) -> String {
    format!("On {source}, so it takes only songs from {source}")
}

pub fn playlist_failed(e: &str) -> String {
    format!("The playlist could not be changed: {e}")
}

/// Everything the server said about one file, in the order the details sheet shows it, blanks left out
/// (as Android's `Say.trackInfo`).
pub fn details(s: &nori_core::Song) -> Vec<(&'static str, String)> {
    use nori_core::numbers::{fixed, megabytes};
    let join = |parts: Vec<String>, by: &str| parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(by);
    let some = |on: bool, v: String| if on { v } else { String::new() };
    let artists = join(s.artists.iter().map(|a| a.name.clone()).collect(), ", ");
    let gain = s.replay_gain.as_ref().map_or_else(String::new, |g| {
        join(vec![
            g.track_gain.map_or_else(String::new, |v| format!("track {} dB", fixed(v as f64, 2, true, "."))),
            g.album_gain.map_or_else(String::new, |v| format!("album {} dB", fixed(v as f64, 2, true, "."))),
            g.track_peak.map_or_else(String::new, |v| format!("peak {}", fixed(v as f64, 3, false, "."))),
        ], " · ")
    });
    let khz = fixed(s.sampling_rate as f64 / 1000.0, 1, false, ".");
    let khz = khz.strip_suffix(".0").unwrap_or(&khz).to_string();
    let rows = [
        ("Title", s.title.clone()),
        ("Artist", if artists.is_empty() { s.artist.clone() } else { artists }),
        ("Album", s.album.clone()),
        ("Track", join(vec![some(s.disc_number > 0, format!("disc {}", s.disc_number)), some(s.track > 0, format!("track {}", s.track))], ", ")),
        ("Year", some(s.year > 0, s.year.to_string())),
        ("Genre", s.genre.clone().unwrap_or_default()),
        ("Duration", nori_core::numbers::clock(s.duration as i64, false)),
        ("Format", join(vec![s.suffix.to_uppercase(), s.content_type.clone()], " · ")),
        ("Quality", join(vec![
            some(s.bit_rate > 0, format!("{} kbps", s.bit_rate)),
            some(s.sampling_rate > 0, format!("{khz} kHz")),
            some(s.bit_depth > 0, format!("{} bit", s.bit_depth)),
            some(s.channel_count > 0, format!("{} ch", s.channel_count)),
        ], " · ")),
        ("Size", some(s.size > 0, megabytes(s.size as i64, "."))),
        ("ReplayGain", gain),
        ("BPM", some(s.bpm > 0, s.bpm.to_string())),
        ("Plays (server)", some(s.play_count > 0, s.play_count.to_string())),
        ("Last played", s.played.as_deref().map(|p| p.chars().take(16).collect::<String>().replace('T', " ")).unwrap_or_default()),
        ("Added", s.created.as_deref().map(|c| c.chars().take(10).collect()).unwrap_or_default()),
        ("Path", s.path.clone().unwrap_or_default()),
        ("MusicBrainz", s.music_brainz_id.clone().unwrap_or_default()),
        ("Comment", s.comment.clone().unwrap_or_default()),
        ("Id", s.id.clone()),
    ];
    rows.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect()
}

/// A mix's name, as its tile and page say it.
pub fn mix_name(n: nori_core::mixes::board::MixName) -> &'static str {
    use nori_core::mixes::board::MixName as M;
    match n {
        M::Favourites => "Favorites",
        M::QuickPicks => "Quick picks",
        M::Discover => "Discover",
        M::Rewind => "Rewind",
        M::ListenAgain => "Listen again",
        M::Top => "Top songs",
    }
}



/// The devices panel's first row, which brings the music back.
pub const THIS_COMPUTER: &str = "This computer";

/// The kinds' words, for telling devices of one name apart.
pub fn kind_words() -> nori_core::remote::KindWords {
    nori_core::remote::KindWords { phone: "phone".into(), desktop: "computer".into(), terminal: "terminal".into(), guest: "guest".into() }
}

/// The player's strip while another device plays.
pub fn playing_on(device: &str) -> String {
    format!("Playing on {device}")
}

/// A nori device's glyph (app.slint's `Glyphs.device`): a computer, a phone, a terminal, a guest.
pub fn device_glyph(kind: nori_core::remote::wire::DeviceKind) -> i32 {
    use nori_core::remote::wire::DeviceKind;
    match kind {
        DeviceKind::Desktop => 0,
        DeviceKind::Phone => 1,
        DeviceKind::Terminal => 2,
        DeviceKind::Guest => 3,
    }
}

/// What the output button calls this computer's output, its port and the name the device gave.
pub fn output_name(port: nori_core::profiles::OutputPort, name: Option<String>) -> String {
    use nori_core::profiles::OutputPort;
    match port {
        OutputPort::Speaker => "Speakers".into(),
        OutputPort::Wired => "Wired headphones".into(),
        OutputPort::Usb => name.unwrap_or_else(|| "DAC".into()),
        OutputPort::Bluetooth => name.unwrap_or_else(|| "device".into()),
        OutputPort::Other => name.unwrap_or_else(|| "Other output".into()),
    }
}

/// A place the music can play, as the devices panel lists it: this computer (`d` None) or a device of the
/// account with what it plays and its last refusal; ticked while the music plays there.
/// The id of the devices panel's row for a plugin's cast.
pub const CAST_ROW: &str = "nori-plugin-cast";

/// A plugin's cast as the devices panel lists it: playing there, its volume when it says.
pub fn cast_row(c: &nori_plugins::Cast) -> crate::DeviceRow {
    let what = match c.kind {
        nori_plugins::CastKind::Sink => "Casting",
        nori_plugins::CastKind::Target => "Playing there",
    };
    let line = match c.volume {
        Some(v) => format!("{what} · {v} %"),
        None => what.to_string(),
    };
    crate::DeviceRow { id: CAST_ROW.into(), name: c.device.clone().into(), line: line.into(), active: true, ..Default::default() }
}

/// The devices panel's row id of a device a plugin can cast to.
pub fn target_id(t: &nori_plugins::CastTarget) -> String {
    format!("{CAST_ROW}:{}:{}", t.plugin, t.id)
}

pub fn target_row(t: &nori_plugins::CastTarget) -> crate::DeviceRow {
    crate::DeviceRow { id: target_id(t).into(), name: t.name.clone().into(), ..Default::default() }
}

/// The devices panel's row id of a speaker another device casts to.
pub fn reached_id(r: &nori_core::remote::ReachedOutput) -> String {
    format!("{CAST_ROW}:{}:{}:{}", r.device, r.output.plugin, r.output.id)
}

pub fn reached_row(r: &nori_core::remote::ReachedOutput) -> crate::DeviceRow {
    crate::DeviceRow { id: reached_id(r).into(), name: r.output.name.clone().into(), line: format!("Through {}", r.via).into(), ..Default::default() }
}

pub fn device_row(d: Option<&nori_core::remote::RemoteDevice>, active: bool) -> crate::DeviceRow {
    use nori_core::remote::wire::Refusal;
    let Some(d) = d else {
        return crate::DeviceRow { name: THIS_COMPUTER.into(), active, ..Default::default() };
    };
    let line = d.now.as_ref().map_or_else(|| "Idle".to_string(), |e| format!("{} · {}", e.title, e.artist));
    let note = match d.refused {
        Some(Refusal::Stale) => "The queue changed there. Try again.",
        Some(Refusal::NotAllowed) => "That device said no.",
        Some(Refusal::Unknown) => "That is no longer there.",
        Some(Refusal::TooMany) => "Too many songs waiting.",
        Some(Refusal::OtherSource) => "That device plays from another source.",
        Some(Refusal::DeviceFiles) => "Its songs are files on one device and play only there.",
        None => "",
    };
    crate::DeviceRow {
        id: d.id.clone().into(),
        name: d.name.clone().into(),
        line: line.into(),
        kind: device_glyph(d.kind),
        active,
        note: note.into(),
    }
}

/// Who listens in the jam: "2 listening".
pub fn jam_listening(n: usize) -> String {
    match n {
        0 => "No one yet".into(),
        n => format!("{n} listening"),
    }
}

/// The jam as the player's strip says it: "Jam · 2 listening".
pub fn jam_strip(n: usize) -> String {
    format!("Jam · {}", jam_listening(n).to_lowercase())
}

/// A guest's strip: "Jam · Desk · 2 listening".
pub fn jam_guest_strip(host: &str, n: usize) -> String {
    format!("Jam · {host} · {}", jam_listening(n).to_lowercase())
}

/// Under a song a guest asked for.
pub fn jam_waiting(host: &str) -> String {
    format!("Waiting for {host}")
}

/// Beside a song a guest asked for, in the lists.
pub const ASKED: &str = "Asked";
pub const JAM_GUEST: &str = "Jam";
pub const NOT_AN_INVITE: &str = "That is not a jam invite. Paste the whole link the host sent you.";
pub const JAM_LEFT: &str = "You left the jam";
/// Beside a jam guest's song while it paused its own listening: play joins the jam again.
pub const JAM_PAUSED_HERE: &str = "Paused here · Jam still playing";

pub fn jam_ended(host: Option<&str>) -> String {
    host.map_or("The jam ended".into(), |h| format!("{h} ended the jam"))
}

pub const JAM_OWN: &str = "That's your own jam";
pub const JAM_INVITE_ENDED: &str = "This jam has ended. Ask the host for a new invite.";

/// Why a jam was not joined.
pub fn jam_join_failed(e: &nori_host::JoinError) -> String {
    match e {
        nori_host::JoinError::Own => JAM_OWN.into(),
        nori_host::JoinError::Ended => JAM_INVITE_ENDED.into(),
        nori_host::JoinError::Failed(e) => jam_failed(e, false),
    }
}

pub fn jam_asked(from: &str) -> String {
    format!("Asked by {from}")
}

/// Under a provider's song asked for: accepting it makes the server download it.
pub const JAM_DOWNLOADS: &str = "Downloaded to your server if accepted";

pub fn jam_role(role: nori_core::remote::wire::Role) -> &'static str {
    use nori_core::remote::wire::Role;
    match role {
        Role::Host => "Host",
        Role::Admin => "Admin",
        Role::Guest => "Guest",
    }
}

/// Why a guest asking to listen along does not, if it does not.
pub fn jam_along(l: nori_core::remote::Listening) -> &'static str {
    use nori_core::remote::Listening;
    match l {
        Listening::Watching | Listening::Playing => "",
        Listening::HostOff => "The host doesn't let guests listen along right now. You can still ask for songs.",
        Listening::ServerOff => "This server doesn't let guests listen along. You can still ask for songs.",
        Listening::Refused => "The host's songs don't play on this device: it's on another network. You can still ask for songs.",
    }
}

pub const JAM_UNSUPPORTED: &str = "Your server doesn't support jams yet. They need octo-fiesta with nori support in front of it.";
pub fn jam_failed(e: &nori_core::remote::JamError, hosting: bool) -> String {
    use nori_core::remote::JamError;
    let action = if hosting { "start" } else { "join" };
    let help = match e {
        JamError::UnsupportedRelay => return JAM_UNSUPPORTED.into(),
        JamError::InvalidInvite => return NOT_AN_INVITE.into(),
        JamError::BrowserLan => "Use the nori app on the host's local network.".into(),
        JamError::InvalidReply => "The relay sent an unexpected reply. Check the relay and try again.".into(),
        JamError::Local { reason } => format!("{}. Check your local network and try again.", reason.trim_end_matches('.')),
        JamError::Request { error } => match error {
            NetError::Transport { kind: FailureKind::Timeout, .. } => "The request timed out. Check the connection and try again.".into(),
            NetError::Transport { kind: FailureKind::Tls, .. } => "The server's certificate was not accepted. Check the server address and certificate.".into(),
            NetError::Transport { .. } if hosting => "Could not reach the server. Check your connection and server address.".into(),
            NetError::Transport { .. } => "Could not reach the host. Check your connection and ask the host if the jam is still open.".into(),
            NetError::Http { status: 401 | 403 } if hosting => "The server denied access. Check your server sign-in.".into(),
            NetError::Http { status: 401 | 403 } if !hosting => "The host refused the invite. Ask for a fresh link.".into(),
            NetError::Http { status: 404 } if !hosting => "The host could not find the jam. Ask for a fresh link.".into(),
            NetError::Http { status } => format!("The request failed (HTTP {status}). Try again later."),
            _ => "The request failed. Check the connection and try again.".into(),
        },
    };
    format!("Could not {action} the jam. {help}")
}
/// Under the invite, when the server's address is a home network's.
pub fn jam_home_only(address: &str) -> String {
    format!("This invite only works on your home network ({address}). Set a public address in the server settings for guests elsewhere.")
}

/// The undo pill after a song is taken out of the queue.
/// Where the offered song stands in its queue, on Home's Continue card: "Artist · 3 of 12".
pub fn offer_place(artist: &str, at: usize, of: usize) -> String {
    format!("{artist} · {at} of {of}")
}

pub fn removed(title: &str) -> String {
    format!("Removed “{title}”")
}

/// The undo pill after the queue is cleared.
pub fn cleared(songs: usize) -> String {
    match songs {
        1 => "Cleared 1 song".into(),
        n => format!("Cleared {n} songs"),
    }
}

pub const LINK_COPIED: &str = "Link copied";

pub fn paired_with(name: &str) -> String {
    format!("Paired with {name}")
}

/// A paired device's row: whether it answers now, or when it was last nearby.
pub fn paired_row(d: &nori_core::remote::PairedDevice) -> crate::PairedRow {
    use nori_core::remote::PairedReach;
    let line = match (d.reach, d.seen_days) {
        (PairedReach::Answers, _) => "Nearby".to_string(),
        (PairedReach::Silent, _) => "Can’t reach it".into(),
        (PairedReach::Away, 0) => "Not nearby · seen today".into(),
        (PairedReach::Away, 1) => "Not nearby · seen yesterday".into(),
        (PairedReach::Away, n) => format!("Not nearby · seen {n} days ago"),
    };
    let reachable = d.reach == PairedReach::Answers;
    crate::PairedRow { id: d.id.clone().into(), name: d.name.clone().into(), line: line.into(), kind: device_glyph(d.kind), reachable, active: d.active }
}

/// Why pairing with the device `name` (when its code says it) failed.
pub fn pair_failed(e: nori_core::remote::PairError, name: Option<&str>) -> String {
    use nori_core::remote::PairError;
    let (who, at_start) = name.map_or(("the other device", "The other device"), |n| (n, n));
    match e {
        PairError::NotACode => "That is not a pairing link. Copy the whole link from the other device.".into(),
        PairError::Own => "That is this computer’s own code.".into(),
        PairError::Unavailable => "This profile doesn’t pair: devices signed in to one server find each other.".into(),
        PairError::Incompatible => format!("{at_start} uses an incompatible pairing version. Update nori on both devices and copy a new link."),
        PairError::Unreachable => format!("Can’t reach {who}. Is it on this network, with remote control on?"),
        PairError::TimedOut => format!("{at_start} didn’t answer in time."),
        PairError::Refused => format!("{at_start} turned the code down. Paste the one it shows now."),
    }
}

/// Why pasted cookies did not sign the account in.
pub fn sign_in_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::SignedIn { name } => format!("Signed in as {name}"),
        R::NoSession => "These aren’t a signed-in session’s cookies.".into(),
        R::Refused => "These cookies weren’t accepted. Sign in again in a private window and copy them anew.".into(),
        R::Unreachable { reason } => format!("Couldn’t be reached ({reason})."),
    }
}

/// Why a profile was not added: the form's gap, or the refusal as worded when it came.
pub fn add_failure(f: &nori_core::providers::flow::AddFailure) -> &str {
    match f {
        nori_core::providers::flow::AddFailure::Missing => "The server's address and a user name, please.",
        nori_core::providers::flow::AddFailure::Refused { said } => said,
    }
}

/// A sign-in form option's title, the line under it where its name doesn't say enough, and what an
/// empty text shows.
pub fn form_option(what: nori_core::providers::FormField) -> [&'static str; 3] {
    use nori_core::providers::FormField::*;
    match what {
        Name => ["Name", "", "Optional"],
        Address => ["Server address", "", ""],
        User => ["User name", "", ""],
        Password => ["Password", "", ""],
        SecondAddress => ["Second address", "Used when the first one does not answer, for example away from home.", "https://"],
        ApiKey => ["API key", "Instead of a password (OpenSubsonic).", "Optional"],
        Headers => ["Extra HTTP headers", "One per line, Name: value. For reverse proxies, basic auth, Cloudflare Access.", "Name: value"],
        LegacyAuth => ["Legacy authentication", "For old servers without token auth. Detected automatically when the server says so.", ""],
        SelfSigned => ["Accept self-signed certificate", "Only for your own server.", ""],
        WifiOnly => ["Wi-Fi only", "Never contact this server over mobile data.", ""],
        ClientCert => ["Client certificate", "", ""],
        Proxy => ["Proxy", "", ""],
        Folders => ["Music folders", "", ""],
    }
}

/// What an entry of the sign-in form says when nothing is set, and a client certificate when one is.
pub const NOTHING_SET: &str = "None";
pub const CERT_SET: &str = "Imported";

/// Why a client certificate was not taken.
pub fn cert_error(e: nori_core::cert::CertError) -> &'static str {
    use nori_core::cert::CertError;
    match e {
        CertError::WriteFile => "Could not save the client certificate. Check free space and try again.",
        CertError::ReadFile => "Could not read the certificate file. Check that you can open it.",
        CertError::ReadIdentity => "Could not read the saved client certificate. Import it again.",
        CertError::Password => "The password doesn’t open this certificate.",
        CertError::NotPkcs12 => "This isn’t a .p12 certificate with its key.",
        CertError::Unsupported => "This certificate is encrypted in a way nori doesn’t read.",
    }
}

/// What the certificate's sheet asks for before Save.
pub const CERT_FILE_MISSING: &str = "Type the path of a .p12 file.";

/// Why the proxy's fields are not a proxy.
pub fn proxy_error(e: nori_core::proxy::ProxyError) -> &'static str {
    use nori_core::proxy::ProxyError;
    match e {
        ProxyError::NotSocks5 => "Only SOCKS5 proxies work here.",
        ProxyError::Host => "The proxy needs a host: a name or an IP address.",
        ProxyError::Port => "The proxy’s port is a number from 1 to 65535.",
        ProxyError::Login => "The proxy’s login goes in its user and password fields, and a password needs a user.",
    }
}

/// Why a code did not sign the account in.
pub fn code_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::Unreachable { reason } => format!("Couldn’t be reached ({reason})."),
        _ => "It wasn’t allowed. Get a new code and try again.".into(),
    }
}

/// The account sheet's code step, for the service called `service`.
pub fn code_words(service: &str) -> crate::CodeWords {
    crate::CodeWords {
        with_code: "Sign in with a code".into(),
        window_instead: "Sign in in a window instead".into(),
        how: format!("Open the page in a browser where you’re signed in to {service}, check the code, and allow nori.").into(),
        asking: "Getting a code…".into(),
        copy: "Copy code".into(),
        waiting: "Waiting for you to allow it…".into(),
        expired: "This code expired.".into(),
        renew: "Get a new code".into(),
    }
}

pub const OPEN_IN_BROWSER: &str = "Open in browser";
pub const COPY_LINK: &str = "Copy link";
pub const CODE_COPIED: &str = "Code copied";
pub const BROWSER_UNAVAILABLE: &str = "Couldn’t open the browser. Copy the link to open it yourself.";
pub const COPY_LINK_FAILED: &str = "Couldn’t copy the link";

/// Why the sign-in window did not open, over the pasting it falls back to.
pub fn no_sign_in_window(why: nori_sign_in_window::NoWindow) -> &'static str {
    match why {
        nori_sign_in_window::NoWindow::Unavailable => "The sign-in window could not open here. Paste cookies from a browser instead.",
        nori_sign_in_window::NoWindow::ProxyUnsupported => "On macOS, a profile with a proxy signs in by pasting. Paste cookies from a browser instead.",
    }
}

/// A song's title as shown: "Untitled" for one that has none (some uploads have a blank one).
pub fn title(t: &str) -> &str {
    if t.trim().is_empty() { "Untitled" } else { t }
}

/// What a profile is called: its name or address, else its provider's name.
pub fn profile_label(p: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::label(&p.name, &p.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_of(kinds, &p.kind).name)
}

/// What a profile's icon is called on its picker: its provider's mark by the provider's name (`provider`), the
/// letter by the picture that stands in its place when the profile has one.
pub fn profile_icon_name(icon: nori_core::settings::ProfileIcon, provider: &str, picture: bool) -> String {
    use nori_core::settings::ProfileIcon;
    match icon {
        ProfileIcon::Letter if picture => "Picture",
        ProfileIcon::Letter => "Letter",
        ProfileIcon::Provider => provider,
        ProfileIcon::Sing => "Singing",
        ProfileIcon::Surprise => "Surprised",
        ProfileIcon::Talking => "Talking",
        ProfileIcon::LookUp => "Looking up",
        ProfileIcon::Satisfied => "Smiling",
        ProfileIcon::Think => "Thinking",
    }
    .into()
}

/// The profile in use as the settings menu heads it: who (the account, else the profile's name, else its
/// service), then where in grey (the server's address, or the service, or that no one is signed in).
pub fn profile_lines(p: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> (String, String) {
    let service = provider_of(kinds, &p.kind).name;
    let place = nori_core::settings::label(&p.name, &p.url);
    let signs_in = kinds.providers().iter().any(|i| i.kind == p.kind && !i.sign_in.is_empty());
    match (p.user.is_empty(), signs_in) {
        (false, true) => (p.user.clone(), service),
        (true, true) => (if place.is_empty() { service } else { place }, "Not signed in".into()),
        (false, false) => (p.user.clone(), place),
        (true, false) => (if place.is_empty() { service } else { place }, String::new()),
    }
}

/// The AutoEQ search field's placeholder, with how many headphones the list has.
pub fn autoeq_search(count: u32) -> String {
    format!("Search {count} headphones")
}

/// An AutoEQ curve's line under its name: who measured it, the form and the target, whichever are known.
pub fn autoeq_caption(e: &nori_core::AutoEqEntry) -> String {
    [e.source.as_str(), e.form.as_str(), e.target.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn autoeq_applied(name: &str) -> String {
    format!("The equalizer is now {name}’s AutoEQ curve.")
}

/// Over the curves suggested for the output playing.
pub fn autoeq_for(output: &str) -> String {
    format!("For {output}")
}

pub const AUTOEQ_NO_CURVE: &str = "AutoEQ has no curve for these headphones.";

/// A saved profile's line: the devices it is used on by itself.
pub fn profile_use(outputs: &[String]) -> String {
    if outputs.is_empty() { String::new() } else { format!("Used on {}", outputs.join(", ")) }
}

/// The dialog offering downloaded songs an analysis: its title, why, and how long it takes.
pub fn analysis_offer(o: &nori_core::automix::AnalysisOffer) -> (String, &'static str, String) {
    use nori_core::automix::AnalysisReason;
    let title = format!("Analyze {} downloaded {}?", o.songs, if o.songs == 1 { "song" } else { "songs" });
    let why = match o.reason {
        AnalysisReason::TurnedOn => "AutoMix mixes songs best once they're analyzed. Otherwise each is analyzed when it plays.",
        AnalysisReason::Changed => "AutoMix's analysis changed in this update. Otherwise each is analyzed again when it plays.",
    };
    (title, why, about(o.minutes))
}

/// "About 5 min", "About 1 h 20 min".
fn about(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => "Under a minute".into(),
        (0, m) => format!("About {m} min"),
        (h, 0) => format!("About {h} h"),
        (h, m) => format!("About {h} h {m} min"),
    }
}

/// What the account sheet calls those an account may act as, over their list.
pub fn identities_title(kind: nori_core::providers::IdentityKind) -> &'static str {
    match kind {
        nori_core::providers::IdentityKind::Channel => "CHANNEL",
    }
}

pub const IDENTITY_FAILED: &str = "Could not switch";

/// The downloads' progress card in words: its title, the line under it, and how long and how fast.
pub fn progress(p: &nori_core::transfers::Progress) -> [String; 3] {
    use nori_core::transfers::{NoticeKind, Progress};
    let join = |parts: &[String]| parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
    match p {
        Progress::Fetching(n) => {
            let of = format!("{} of {}", n.position, n.total);
            let title = match n.kind {
                NoticeKind::Waiting => "Waiting for a network".to_string(),
                NoticeKind::OneNamed => format!("Downloading “{}”", n.current),
                NoticeKind::One => "Downloading 1 song".into(),
                NoticeKind::Many if !n.label.is_empty() => format!("Downloading “{}”", n.label),
                NoticeKind::Many => format!("Downloading {of}"),
            };
            let counted = n.kind == NoticeKind::Waiting || (n.kind == NoticeKind::Many && !n.label.is_empty());
            let current = if n.kind == NoticeKind::OneNamed { String::new() } else { n.current.clone() };
            let speed = if n.kind == NoticeKind::Waiting { String::new() } else { numbers::speed(n.speed_bps, ".") };
            [title, join(&[if counted { of } else { String::new() }, current, n.artist.clone()]), join(&[time_left(n.eta_s), speed])]
        }
        Progress::Processing { work: w, .. } => {
            let title = if w.lyrics > 0 {
                format!("Finding lyrics for {}…", songs(w.lyrics as usize))
            } else if w.analysing > 0 {
                format!("Analyzing {}…", songs(w.analysing as usize))
            } else {
                format!("Detecting beats for {}…", songs(w.beats as usize))
            };
            let analysing = if w.lyrics > 0 && w.analysing > 0 { format!("{} to analyze", w.analysing) } else { String::new() };
            let beats = if (w.lyrics > 0 || w.analysing > 0) && w.beats > 0 { format!("{} for beat detection", w.beats) } else { String::new() };
            [title, join(&[analysing, beats]), time_left(w.eta_s)]
        }
    }
}

/// "12 s left", "1:30 left"; empty when not known.
fn time_left(seconds: i64) -> String {
    match seconds {
        ..0 => String::new(),
        0..60 => format!("{seconds} s left"),
        _ => format!("{} left", numbers::clock(seconds, false)),
    }
}

/// The Support page's Give button: what is chosen comes to `amount`, every month or once; nothing payable, none.
pub fn support_give(amount: Option<&str>, monthly: bool) -> String {
    match amount {
        None => "Choose an amount".into(),
        Some(a) if monthly => format!("Give {a} a month"),
        Some(a) => format!("Give {a}"),
    }
}

/// What is typed for Other says once it is past a limit; empty while it is not.
pub fn support_limit(c: &nori_core::support::SupportChoice) -> String {
    use nori_core::support::TypedAmount;
    match c.typed {
        Some(TypedAmount::TooLittle { least }) => format!("At least {}", nori_host::support::money(least, &c.currency)),
        Some(TypedAmount::TooMuch { most }) => format!("At most {}", nori_host::support::money(most, &c.currency)),
        _ => String::new(),
    }
}

/// When a monthly payment set to stop ends, on `day`.
pub fn support_ends(day: &str) -> String {
    format!("Ends {day}")
}

/// The thanks for the `n` months a monthly payment that just stopped paid for.
pub fn support_thanks_months(n: u32) -> String {
    if n == 1 { "Thank you for a month of support.".into() } else { format!("Thank you for {n} months of support.") }
}

/// Why the support service could not start a payment, stop or keep the monthly one, or open its page.
pub fn support_failed(e: &NetError) -> String {
    match e {
        NetError::Http { status: 409 } => "Your monthly support is in another currency".into(),
        e => format!("The support service didn't answer. {}", net_error(e)),
    }
}

// Settings › About, as Android's: what this is and what it is built out of; the first row copies it all.
pub const SUPPORT_TITLE: &str = "Support nori";
pub const COPY_IT: &str = "Copy";
pub const REPORT_COPIED: &str = "Copied";
pub const UNDER_THE_HOOD: &str = "Under the hood";
pub const OPEN_SOURCE: &str = "Open source";
pub const FREE_SOFTWARE: &str = "nori is free software";
pub const LICENCE_LINE: &str = "AGPL-3.0 license · Copyright (c) 2026 norifm";
pub const LICENCES: &str = "Licenses";
pub const LICENCES_DETAIL: &str = "The libraries, fonts and data this app is made of, and their terms";
pub const NO_LICENCE_TEXT: &str = "No license text to reproduce.";
pub const CLOSE: &str = "Close";

/// A group of the licenses page, by what its credits are part of.
pub fn credit_group(g: crate::settings::CreditGroup) -> &'static str {
    use crate::settings::CreditGroup;
    match g {
        CreditGroup::Core => "Rust core",
        CreditGroup::Desktop => "Desktop",
        CreditGroup::Data => "Fonts and data",
    }
}

/// What About says this build is: its title, the line under it, each part under the hood (what, how),
/// and all of it together for a bug report.
pub struct AboutFacts {
    pub title: String,
    pub build: String,
    pub parts: [(&'static str, &'static str); 4],
    pub report: String,
}

/// About's facts for nori `version`, a `debug` build or not, on system `os` and processor `arch` (Rust's
/// `std::env::consts` names).
pub fn about_facts(version: &str, debug: bool, os: &str, arch: &str) -> AboutFacts {
    let os = match os {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    };
    let title = format!("nori {version}");
    let build = format!("Desktop {} · {os} {arch}", if debug { "debug" } else { "release" });
    let parts = [
        ("Playback", "Symphonia decodes, cpal plays · equalizer, crossfeed and limiter in the Rust core"),
        ("Library and search", "SQLite with full-text search through rusqlite · the Rust core, built in"),
        ("AutoMix", "Beat and key analysis on this computer with RustFFT · tempo changes by Signalsmith Stretch, ported to Rust"),
        ("Interface", "Slint, drawn by Skia on wgpu · covers fetched, kept and decoded by the Rust core"),
    ];
    let report = std::iter::once(format!("{title} ({build})")).chain(parts.iter().map(|(what, line)| format!("{what}: {line}"))).collect::<Vec<_>>().join("\n");
    AboutFacts { title, build, parts, report }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_point_to_the_failed_operation() {
        use nori_core::backup::{RestoreWarning, Restored};
        use nori_core::remote::{JamError, PairError};
        use nori_host::desktop::BackupFailure;
        use nori_plugins::{PluginRestored, PluginReturn};

        let error = NetError::Http { status: 503 };
        assert!(playlist_load_failed(&error).contains("load playlists (HTTP 503)"));
        assert!(update_failed(&error).contains("check for updates (HTTP 503)"));
        assert!(jam_failed(&JamError::Request { error }, true).contains("HTTP 503"));
        assert!(!jam_failed(&JamError::Local { reason: "No local network address is available".into() }, true).contains("octo-fiesta"));
        assert!(jam_join_failed(&nori_host::JoinError::Failed(JamError::UnsupportedRelay)).contains("octo-fiesta"));
        assert!(pair_failed(PairError::Incompatible, Some("Desk")).contains("Update nori on both devices"));
        assert!(backup_failed(&BackupFailure::ReadFile("os error 2".into())).contains("read the backup file"));
        assert!(!backup_failed(&BackupFailure::WriteFile("os error 28".into())).contains("os error"));
        assert!(restored(&Restored {
            warning: Some(RestoreWarning::Favorites),
            settings: nori_core::settings::SettingChange { prefs: Default::default(), effect: 0, server: false },
            plugins: vec![PluginRestored { id: "fm.nori.test".into(), version: "1.0".into(), outcome: PluginReturn::Unavailable { reason: "Repository denied access".into() } }],
        }).contains("Some favorites could not be saved. · fm.nori.test could not be restored. Repository denied access"));
        let sound_db = sound_error(&nori_core::settings::SoundError::Db("sqlite busy".into()));
        assert!(sound_db.contains("save the sound settings") && !sound_db.contains("Db") && !sound_db.contains("sqlite"));
        assert!(playback_error(nori_core::model::PlaybackError::Output).contains("audio output"));
        assert!(playback_error(nori_core::model::PlaybackError::Network).contains("music server"));
    }


    #[test]
    fn progress_names_the_song_then_the_work_after_it() {
        use nori_core::transfers::{Notice, NoticeKind, Processing, Progress};
        let one = Notice { kind: NoticeKind::OneNamed, position: 1, total: 1, current: "Blue".into(), artist: "Ada".into(), eta_s: 90, speed_bps: 1_200_000, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(one)), ["Downloading “Blue”", "Ada", "1:30 left · 1.2 MB/s"]);
        let album = Notice { kind: NoticeKind::Many, position: 3, total: 12, current: "Blue".into(), label: "Kind".into(), eta_s: -1, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(album)), ["Downloading “Kind”", "3 of 12 · Blue", ""]);
        let waiting = Notice { kind: NoticeKind::Waiting, position: 0, total: 4, speed_bps: 500, eta_s: -1, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(waiting)), ["Waiting for a network", "0 of 4", ""]);
        let work = Processing { lyrics: 2, analysing: 3, beats: 0, eta_s: 12, permille: 400 };
        assert_eq!(progress(&Progress::Processing { work, after_fetching: true }), ["Finding lyrics for 2 songs…", "3 to analyze", "12 s left"]);
    }

    #[test]
    fn an_analysis_offer_says_how_long_it_takes() {
        use nori_core::automix::{AnalysisOffer, AnalysisReason};
        let (title, why, time) = analysis_offer(&AnalysisOffer { songs: 1, reason: AnalysisReason::TurnedOn, minutes: 80 });
        assert_eq!((title.as_str(), time.as_str()), ("Analyze 1 downloaded song?", "About 1 h 20 min"));
        assert!(why.starts_with("AutoMix mixes"));
        assert_eq!([about(0), about(5), about(60)], ["Under a minute", "About 5 min", "About 1 h"]);
        assert_eq!([known_caption(0, 2019, 12, 2890), known_caption(0, 0, 0, 0), known_caption(1, 0, 14, 0), known_caption(2, 0, 3, 0)], ["2019 · 12 songs · 48:10", "", "14 releases", "3 songs"]);
    }

    #[test]
    fn about_names_the_build_and_reports_every_part() {
        let f = about_facts("1.2.0", false, "linux", "x86_64");
        assert_eq!((f.title.as_str(), f.build.as_str()), ("nori 1.2.0", "Desktop release · Linux x86_64"));
        let lines: Vec<&str> = f.report.lines().collect();
        assert_eq!(lines[0], "nori 1.2.0 (Desktop release · Linux x86_64)");
        assert_eq!(lines[1..].iter().map(|l| l.split(": ").next().unwrap()).collect::<Vec<_>>(), ["Playback", "Library and search", "AutoMix", "Interface"]);
        assert_eq!(about_facts("1.2.0", true, "macos", "aarch64").build, "Desktop debug · macOS aarch64");
    }

    #[test]
    fn the_settings_menu_names_who_and_where() {
        use nori_core::settings::SavedServer;
        let p = |kind, name: &str, url: &str, user: &str| SavedServer { kind, name: name.into(), url: url.into(), user: user.into(), ..Default::default() };
        let lines = |s: SavedServer| profile_lines(&s, &nori_core::providers::Kinds::builtin());
        assert_eq!(lines(p(ServerKind::Subsonic, "", "https://music.example.com/x", "ann")), ("ann".into(), "music.example.com".into()));
        assert_eq!(lines(p(ServerKind::Plugin { id: "dev.example.music".into() }, "", "", "")), ("dev.example.music".into(), "".into()), "a plugin's not here is named by its id");
        assert_eq!(lines(p(ServerKind::Subsonic, "Home", "http://h", "")), ("Home".into(), "".into()));
    }

    #[test]
    fn lyrics_name_their_service() {
        use nori_core::lyrics_sources::LyricsOrigin;
        let named = |id: &str| if id == "fm.nori.test" { "Test".to_string() } else { id.to_string() };
        assert_eq!(lyrics_from(&LyricsOrigin::Lrclib, true, false, &named), "From LRCLIB · timed line by line");
        assert_eq!(lyrics_from(&LyricsOrigin::Plugin { id: "fm.nori.test".into() }, false, false, &named), "From Test · not timed", "a plugin by its name");
    }

    #[test]
    fn the_install_sheet_says_what_a_plugin_is_and_may_reach() {
        let card = nori_plugins::PluginCard {
            id: "a.one".into(),
            version: "1.0.0".into(),
            name: "One".into(),
            about: Some("Counts letters".into()),
            enabled: false,
            repo: None,
            held: false,
            stopped: None,
            points: vec!["slots".into()],
            overrides: Vec::new(),
            net: vec!["a.example".into()],
            lan: true,
            bluetooth: false,
            permissions: Vec::new(),
            hooks: vec![nori_plugins::Hook::LyricLine],
            wakes: Vec::new(),
            commands: Vec::new(),
            cache_bytes: 0,
            asset_bytes: 3 << 20,
            rows: Vec::new(),
        };
        let mut p = nori_plugins::PluginPreview { card, file: String::new(), repo: Some(nori_plugins::OFFICIAL.into()), key: Some("ab".into()) };
        assert_eq!(preview_note(&p, false, &[]), ["Counts letters", "It’s a playback helper.", "Connects to a.example and devices on your network. Wakes at each lyric line while music plays. Downloads 3 MB of files.", "From nori’s own"]);
        p.key = None;
        assert!(preview_note(&p, false, &[]).contains(&"Unsigned".to_string()));
        let last = |turns_on| preview_note(&p, turns_on, &[]).last().cloned();
        assert_eq!((last(false).as_deref(), last(true).as_deref()), (Some("Unsigned"), Some(INSTALLED_ON)), "only what turns on says so");
    }

    #[test]
    fn stats_say_when_and_how_long() {
        use nori_core::browse::{StatsPage, StatsSource};
        let mut hours = vec![0; 24];
        hours[21] = 3;
        let stats = nori_core::ListeningStats { listened_ms: 3_723_000, plays_per_hour: hours, plays_per_weekday: vec![0, 0, 0, 0, 2, 0, 0], ..Default::default() };
        let device = StatsPage::new(StatsSource::Device, stats.clone());
        assert_eq!((stats_headline(&device), stats_habit(&device).as_deref()), ("plays · 1:02:03 listened".into(), Some("Most around 21:00, mostly on Fridays")));
        let nothing = StatsPage::new(StatsSource::ServerAccount, nori_core::ListeningStats { plays_per_hour: vec![0; 24], plays_per_weekday: vec![0; 7], ..Default::default() });
        assert_eq!((stats_headline(&nothing).as_str(), stats_habit(&nothing)), ("plays on your server account", None));
    }

    #[test]
    fn formats_counts() {
        assert_eq!((songs(1), songs_caption(2, 200)), ("1 song".into(), "2 songs · 3:20".into()));
    }
}
