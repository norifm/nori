//! User-facing wording for numbers and errors (mirrors the terminal's text.rs).

use crate::i18n_gen::{tr, tr_dyn, tr_plural};
use nori_core::numbers;
use nori_core::pages::{ReleaseGroup, ReleaseKind};
use nori_core::profiles::CurveNotice;
use nori_core::settings::ServerKind;
use nori_core::transport::{FailureKind, NetError, SmartRefusal};
use nori_core::Song;

/// Fills named placeholders in a translated template.
pub(crate) fn message(template: &str, values: &[(&str, String)]) -> String {
    let mut result = String::with_capacity(template.len());
    for part in template.split_inclusive('}') {
        if let Some((prefix, name)) = part.rsplit_once('{') {
            if let Some((_, value)) = values.iter().find(|(key, _)| name.strip_suffix('}') == Some(*key)) {
                result.push_str(prefix);
                result.push_str(value);
                continue;
            }
        }
        result.push_str(part);
    }
    result
}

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
        ServerKind::Subsonic => ProviderWords { name: "OpenSubsonic".into(), note: "", add: tr("Sign In").into(), no_user: tr("API key") },
        ServerKind::Plugin { id } => {
            let name = plugin_name.unwrap_or_else(|| id.clone());
            ProviderWords { add: tr("Add {name}").replace("{name}", &name.to_string()), name, note: tr("From a plugin."), no_user: tr("No account") }
        }
        ServerKind::Local => ProviderWords { name: tr("Local files").into(), note: "", add: tr("Add Local files").into(), no_user: tr("On this computer") },
        ServerKind::Group => ProviderWords { name: tr("Group").into(), note: "", add: tr("New group").into(), no_user: tr("No profiles yet") },
    }
}

/// The words of `kind`, a plugin's named in its own words.
pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    provider(kind, kinds.plugin_name(kind.clone(), crate::i18n_gen::language().into()))
}

/// What repairing the app's damaged data did, said from the start until the user closes it.
pub fn repaired(repair: &nori_core::db::repair::Repair) -> String {
    use nori_core::db::repair::UserData;
    let done = tr(if repair.saved { "nori found its data damaged and repaired it." } else { "nori can't save its data on this device; changes last until it closes." });
    if repair.lost.is_empty() {
        return done.into();
    }
    let lost: Vec<&str> = repair
        .lost
        .iter()
        .map(|d| {
            tr(match d {
                UserData::Settings => "settings",
                UserData::SoundProfiles => "sound profiles",
                UserData::Favorites => "favorites",
                UserData::Playlists => "playlists",
                UserData::Searches => "recent searches",
                UserData::History => "play history",
                UserData::MixExclusions => "songs excluded from mixes",
                UserData::Unsent => "changes not yet sent",
                UserData::Downloads => "downloads",
                UserData::Queue => "the queue",
            })
        })
        .collect();
    message(tr("{done} Some of it was lost: {lost}."), &[("done", done.into()), ("lost", lost.join(", "))])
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
        nori_core::settings::ScrobblerKind::LastFm => tr("Needs Last.fm Pro"),
        nori_core::settings::ScrobblerKind::ListenBrainz | nori_core::settings::ScrobblerKind::LibreFm => "",
    }
}

/// The link to where a `kind` account's form finds what it asks (`scrobbler_help_page`).
pub fn scrobbler_help(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match nori_core::scrobblers::scrobbler_help_page(kind).map(|_| kind) {
        Some(nori_core::settings::ScrobblerKind::LastFm) => tr("Get an API key"),
        Some(_) => tr("Get your token"),
        None => "",
    }
}

/// What a `kind` account's address is for.
pub fn scrobbler_address_hint(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => tr("Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address."),
        nori_core::settings::ScrobblerKind::LibreFm => tr("Empty for Libre.fm. Another GNU FM server: its API address."),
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
        NetError::Transport { kind: FailureKind::Timeout, .. } => tr("The scrobbling service did not answer in time. Try again."),
        NetError::Transport { .. } => tr("Could not reach the scrobbling service. Check your connection."),
        NetError::Api { code: 4, .. } | NetError::Http { status: 401 | 403 } => tr("The service refused the sign-in. Check your token or account credentials."),
        NetError::Api { code: 10 | 13, .. } => tr("Check your Last.fm API key and shared secret."),
        NetError::Api { code: 14, .. } => tr("Allow nori on Last.fm before finishing sign-in."),
        NetError::Api { code: 15, .. } => tr("Your Last.fm approval expired. Start sign-in again."),
        NetError::Api { code: 29, .. } | NetError::Http { status: 429 } => tr("Too many sign-in attempts. Try again later."),
        NetError::Parse { .. } => tr("The service sent an unexpected sign-in response. Check the service address."),
        _ => tr("Could not sign in to the scrobbling service. Try again later."),
    }
}

pub fn scrobbler_approval_failed(e: &NetError) -> &'static str {
    match e {
        NetError::Parse { .. } => tr("Last.fm did not send an approval token. Start sign-in again."),
        _ => scrobbler_failure(e),
    }
}

pub fn show_all() -> &'static str {
    tr("Show all")
}

pub fn plugin_path() -> &'static str {
    tr("A .noriplugin file or a plugin folder")
}
#[cfg(test)]
pub fn no_plugins() -> &'static str {
    tr("No plugins installed.")
}
#[cfg(test)]
pub fn updates() -> &'static str {
    tr("Updates")
}
#[cfg(test)]
pub fn installed_list() -> &'static str {
    tr("Installed")
}
pub fn all() -> &'static str {
    tr("All")
}
#[cfg(test)]
pub fn none_found() -> &'static str {
    tr("No plugins found")
}
/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";
#[cfg(test)]
pub fn restart() -> &'static str {
    tr("Restart")
}
pub fn move_up() -> &'static str {
    tr("Move up")
}

/// A category of plugins, as its page is called.
pub fn category(c: nori_plugins::Category) -> &'static str {
    match c {
        nori_plugins::Category::Service => tr("Services"),
        nori_plugins::Category::Device => tr("Devices"),
        nori_plugins::Category::Playback => tr("Playback"),
        nori_plugins::Category::Other => tr("More"),
    }
}
pub fn move_down() -> &'static str {
    tr("Move down")
}
pub fn remove() -> &'static str {
    tr("Remove")
}
pub fn allow() -> &'static str {
    tr("Allow")
}
// A profile's Edit page, under its form: its account, and where its plays go.
/// What a group is, under its name's field.
pub fn new_group_how() -> &'static str {
    tr("A group combines the libraries of the profiles in it. To add a profile, drag it onto the group in Profiles.")
}

pub fn create_group() -> &'static str {
    tr("Create group")
}

pub fn new_group() -> &'static str {
    tr("New group")
}
#[cfg(test)]
pub fn scrobbling_hint() -> &'static str {
    tr("Plays go to each one that’s on, whatever this profile plays from")
}
pub fn save() -> &'static str {
    tr("Save")
}
pub fn backup_saved() -> &'static str {
    tr("Backup saved")
}
pub fn backup_password() -> &'static str {
    tr("The backup's password")
}

/// Asks for the file a backup is saved to, or restored from.
pub fn backup_path(restore: bool) -> &'static str {
    if restore { tr("Backup file to restore") } else { tr("File to save the backup to") }
}

/// Why a backup couldn't be made or restored.
pub fn backup_failed(f: &nori_host::desktop::BackupFailure) -> String {
    use nori_core::backup::BackupError as E;
    use nori_host::desktop::BackupFailure as F;
    match f {
        F::Backup(E::NoPassword) => tr("Set a password for the backup").into(),
        F::Backup(E::WrongPassword) => tr("Could not unlock the backup. Check the password and file.").into(),
        F::Backup(E::NotABackup) => tr("That isn't a nori backup").into(),
        F::Backup(E::Newer) => tr("Made by a newer nori: update to restore it").into(),
        F::Backup(E::Damaged) => tr("The backup is damaged").into(),
        F::Backup(E::Database) => tr("The settings couldn't be read or saved").into(),
        F::ReadFile(_) => tr("Could not read the backup file. Check that it exists and you can open it.").into(),
        F::WriteFile(_) => tr("Could not save the backup file. Check free space or choose another folder.").into(),
    }
}

/// What a restore brought back, the plugins that didn't come back as they were named.
pub fn restored(r: &nori_core::backup::Restored) -> String {
    use nori_plugins::PluginReturn as P;
    let status = match r.warning {
        Some(nori_core::backup::RestoreWarning::Favorites) => tr("Settings restored. Some favorites could not be saved."),
        None => tr("Restored"),
    };
    let mut said = vec![status.to_string()];
    said.extend(r.plugins.iter().filter_map(|p| match &p.outcome {
        P::AsKept => None,
        P::Other { version } => Some(message(tr("{value} came back at {version}"), &[("value", p.id.to_string()), ("version", version.to_string())])),
        P::FromFile => Some(tr("{value} was installed from a file: install it again").replace("{value}", &p.id.to_string())),
        P::Unavailable { reason } => Some(message(tr("{value} could not be restored. {reason}"), &[("value", p.id.to_string()), ("reason", reason.to_string())])),
    }));
    said.join(" · ")
}
pub fn install() -> &'static str {
    tr("Install")
}
#[cfg(test)]
pub fn update() -> &'static str {
    tr("Update")
}
#[cfg(test)]
pub fn installing() -> &'static str {
    tr("Installing…")
}
pub fn plugin_installed() -> &'static str {
    tr("Plugin installed")
}
#[cfg(test)]
pub fn get_plugins() -> &'static str {
    tr("Get plugins")
}

/// The first run's words: the welcome, its sign-ins, and the questions once a profile is in.
pub fn first_run() -> crate::FirstRunWords {
    crate::FirstRunWords {
        title: tr("Welcome to nori").into(),
        where_music: tr("WHERE'S YOUR MUSIC?").into(),
        restore: tr("Restore a backup").into(),
        sign_in: tr("Sign in").into(),
        connect: tr("Connect").into(),
        installing: tr("Installing…").into(),
        skip: tr("Skip").into(),
        next: tr("Continue").into(),
        start: tr("Start listening").into(),
    }
}

/// The plugins picked on the welcome that would not install, by name.
pub fn welcome_refused(names: &[String]) -> String {
    tr("Couldn't install {value}").replace("{value}", &names.join(", "))
}
pub fn backup_working() -> &'static str {
    tr("Working…")
}

/// A first-run question's title.
pub fn setup_step(step: nori_core::setup::SetupStep) -> &'static str {
    use nori_core::setup::SetupStep as S;
    match step {
        S::Listening => tr("Between songs"),
        S::Data => tr("On mobile data"),
        S::Look => tr("Make it yours"),
    }
}

/// A first-run answer's name and what it does.
pub fn setup_answer(answer: nori_core::setup::SetupAnswer) -> (&'static str, &'static str) {
    use nori_core::setup::SetupAnswer as A;
    match answer {
        A::NoMixing => (tr("No mixing"), tr("Songs play whole, one after another")),
        A::AutoMix => ("AutoMix", tr("Blends each song into the next, on the beat")),
        A::AutoMixDj => ("DJ", tr("Loops, tempo bends and drops, like a DJ")),
        A::Original => (tr("Original quality"), tr("Files as they are on your server")),
        A::High => (tr("High quality"), tr("192 kbps, about 1.4 MB a minute")),
        A::SaveData => (tr("Save data"), tr("128 kbps, about 1 MB a minute")),
    }
}
/// Why a profile of plugin `name`'s kind doesn't open here.
pub fn profile_waits(name: &str, wait: nori_core::providers::ProfileWait) -> String {
    use nori_core::providers::ProfileWait as W;
    match wait {
        W::Install => tr("This profile plays from {name}, a plugin that isn’t installed.").replace("{name}", name),
        W::Update => tr("This profile plays from {name}, a plugin being updated for this version of nori.").replace("{name}", name),
        W::TurnOn => tr("This profile plays from {name}, a plugin that’s off.").replace("{name}", name),
        W::PluginsOn => tr("This profile plays from {name}, a plugin, and plugins are off.").replace("{name}", name),
        W::NoPlugins => tr("This profile plays from {name}, a plugin, which can’t run here.").replace("{name}", name),
    }
}
pub fn continue_as_guest() -> &'static str {
    tr("Continue as guest")
}
/// The button that adds a provider and opens its sign-in; the title of its sign-in window.
pub fn provider_sign_in(name: &str) -> String {
    tr("Sign in to {name}").replace("{name}", name)
}
pub fn looking() -> &'static str {
    tr("Looking…")
}
pub fn add_repo() -> &'static str {
    tr("Add repo")
}
pub fn add() -> &'static str {
    tr("Add")
}
pub const REPO_HINT: &str = "user/repo or https://…/index.json";
pub fn rename_repo() -> &'static str {
    tr("Rename repo")
}
pub fn rename() -> &'static str {
    tr("Rename")
}
pub fn trust_repo() -> &'static str {
    tr("This repo isn’t nori’s. Its plugins can do what their pages say; add it only if you trust it.")
}

pub fn remove_plugin_note() -> &'static str {
    tr("Its settings go with it.")
}
#[cfg(test)]
pub fn installed_on() -> &'static str {
    tr("It turns on once installed.")
}

/// The name the ask sheet sends back when a removal of downloads is confirmed.
pub const REMOVE_DOWNLOADS: &str = "remove-downloads";

/// Asks before removing `n` downloads, and what that does.
pub fn remove_downloads(n: usize) -> (String, &'static str) {
    let title = tr_plural("remove_downloads_title", n as u64, "Remove the download?", "Remove %d downloads?");
    let note = if n == 1 { tr("It no longer plays offline.") } else { tr("They no longer play offline.") };
    (title, note)
}

/// Why a picture picked for a profile's circle wasn't taken.
pub fn picture_error(e: nori_covers::PictureError) -> &'static str {
    match e {
        nori_covers::PictureError::TooLarge => tr("That picture is too large"),
        nori_covers::PictureError::Unreadable => tr("nori can't read that picture"),
        nori_covers::PictureError::NotKept => tr("The picture couldn't be saved"),
    }
}

/// Asks before profile `name` is removed: the question, and what goes with it.
pub fn remove_profile(name: &str) -> (String, &'static str) {
    (tr("Remove {name}?").replace("{name}", name), tr("What nori keeps for it on this computer goes with it."))
}

/// Asks before removing `name`.
pub fn remove_plugin(name: &str) -> String {
    tr("Remove {name}?").replace("{name}", name)
}

/// Asks before plugin `name` opens the pipes it asks for: Discord's, the only ones a plugin may open.
pub fn allow_pipes(name: &str) -> String {
    tr("Let {name} talk to Discord on this computer?").replace("{name}", name)
}

/// What talking to Discord lets a plugin do, under [`allow_pipes`].
pub fn pipes_reach() -> &'static str {
    tr("It sees your Discord name and sets your activity there.")
}

/// Asks before installing `name` at `version`.
pub fn install_version(name: &str, version: &str) -> String {
    message(tr("Install {name} {version}?"), &[("name", name.to_string()), ("version", version.to_string())])
}

/// The install sheet's lines for `p`: what it says of itself, what it is and may reach, where it comes
/// from, and that it turns on (a new one, or one the first screen chose).
pub fn preview_note(p: &nori_plugins::PluginPreview, turns_on: bool, repos: &[nori_plugins::Repo]) -> Vec<String> {
    let c = &p.card;
    let from = p.repo.as_ref().map(|url| tr("From {name}").replace("{name}", &(nori_plugins::repo_called(url.clone(), repos.to_vec()).unwrap_or_else(|| tr("nori’s own").into())).to_string()));
    let unsigned = p.key.is_none().then(|| tr("Unsigned").to_string());
    let bluetooth = c.bluetooth.then(|| tr("Reaches Bluetooth devices.").to_string());
    c.about.iter().cloned().chain([plugin_is(&c.points, !c.overrides.is_empty()), plugin_reach(c)]).chain(bluetooth).chain(from).chain(unsigned).chain(turns_on.then(|| tr("It turns on once installed.").to_string())).filter(|l| !l.is_empty()).collect()
}

/// Where a plugin's asset stands: "12 MB, not downloaded", "Downloading, 40%".
pub fn asset_state(a: &nori_plugins::AssetLine) -> String {
    use nori_plugins::AssetState;
    match a.state {
        AssetState::Missing => tr("{value} MB, not downloaded").replace("{value}", &(a.size.div_ceil(1 << 20)).to_string()),
        AssetState::WaitingForWifi => tr("Waiting for Wi-Fi").into(),
        AssetState::Fetching { done, total } => tr("Downloading, {value}%").replace("{value}", &((done * 100).checked_div(total).unwrap_or(0)).to_string()),
        AssetState::Ready => tr("Downloaded").into(),
        AssetState::Failed => tr("Couldn’t download").into(),
    }
}

pub fn noise(n: nori_plugins::Noise) -> &'static str {
    use nori_plugins::Noise;
    match n {
        Noise::Off => tr("Normal"),
        Noise::Canceling => "ANC",
        Noise::Transparency => tr("Transparent"),
        Noise::Adaptive => tr("Adaptive"),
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
    [(tr("Left"), b.left), (tr("Right"), b.right), (tr("Case"), b.case)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v}%"))).collect::<Vec<_>>().join(" · ")
}

/// What a plugin is, from the extension points it fills and whether it overrides nori's values.
pub fn plugin_is(points: &[String], overrides: bool) -> String {
    let mut is: Vec<&str> = Vec::new();
    for p in points {
        let word = match p.as_str() {
            "provider" => tr("a music source"),
            "sound-stage" => tr("a sound effect"),
            "automix" => tr("a mixer"),
            "lyrics" => tr("a lyrics source"),
            "scrobbler" => tr("a scrobbler"),
            "device-control" => tr("a device control"),
            "notification" => tr("a notification control"),
            "hooks" | "deciders" | "slots" | "preparation" => tr("a playback helper"),
            _ => continue,
        };
        if !is.contains(&word) {
            is.push(word);
        }
    }
    let mut said = if is.is_empty() { String::new() } else { tr("It’s {value}.").replace("{value}", &is.join(", ")) };
    if overrides {
        said.push_str(if said.is_empty() { tr("It changes playback values.") } else { tr(" It changes playback values.") });
    }
    said
}

/// What a plugin may reach and do: the hosts it sends to, nori's values it changes, the session, what
/// wakes it or nori for it, and the room it takes.
pub fn update_to(version: &str) -> String {
    tr("Update to {version}").replace("{version}", version)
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
        (false, false) => said.push(tr("Connects to {value}.").replace("{value}", &(c.net.join(", ")).to_string())),
        (false, true) => said.push(tr("Connects to {value} and devices on your network.").replace("{value}", &(c.net.join(", ")).to_string())),
        (true, true) => said.push(tr("Connects to devices on your network.").into()),
        (true, false) => {}
    }
    if !c.pipes.is_empty() {
        said.push(tr("Talks to Discord on this computer: sees your Discord name and sets your activity.").into());
    }
    if !c.pipes_asked.is_empty() {
        said.push(tr("Asks to talk to Discord on this computer, to see your Discord name and set your activity.").into());
    }
    if !c.overrides.is_empty() {
        said.push(tr("Changes {value}.").replace("{value}", &(c.overrides.join(", ")).to_string()));
    }
    for p in &c.permissions {
        said.push(match p {
            Permission::PlaybackRead => tr("Sees what plays and the queue."),
            Permission::PlaybackControl => tr("Controls playback and the queue."),
            Permission::LibraryRead => tr("Searches your library."),
            Permission::LibraryWrite => tr("Changes favorites and playlists."),
            Permission::Subsonic => tr("Uses your server's API as you."),
            Permission::Schedule => tr("Wakes now and then, never while music plays with the screen off."),
        }
        .into());
    }
    if c.hooks.contains(&Hook::LyricLine) {
        said.push(tr("Wakes at each lyric line while music plays.").into());
    }
    if c.wakes.contains(&WakeEvent::BluetoothConnected) || c.wakes.contains(&WakeEvent::Boot) {
        said.push(tr("Starts nori while it is closed (on a phone).").into());
    }
    if !c.commands.is_empty() {
        said.push(tr("Lets other apps run: {value}.").replace("{value}", &(c.commands.join(", ")).to_string()));
    }
    if c.cache_bytes > 0 {
        said.push(tr("Keeps up to {value} MB of cache.").replace("{value}", &(c.cache_bytes.div_ceil(1 << 20)).to_string()));
    }
    if c.asset_bytes > 0 {
        said.push(tr("Downloads {value} MB of files.").replace("{value}", &(c.asset_bytes.div_ceil(1 << 20)).to_string()));
    }
    said
}

/// Why a plugin wasn't installed.
pub fn plugin_refused(r: &nori_plugins::Refusal) -> String {
    use nori_plugins::Refusal;
    match r {
        Refusal::Unreadable(_) => tr("Could not read the plugin package. Get a fresh copy and try again.").into(),
        Refusal::Api(v) => tr("This plugin requires API version {v}. Check for a compatible version of nori or the plugin.").replace("{v}", &v.to_string()),
        Refusal::Needs(what) => tr("This plugin requires features unavailable in this version of nori ({value}).").replace("{value}", &what.join(", ")),
        Refusal::Id => tr("The plugin ID is invalid.").into(),
        Refusal::UnknownKey(key) => tr("The plugin uses an unknown setting ({key}).").replace("{key}", &key.to_string()),
        Refusal::Signature => tr("Could not verify the plugin's signature.").into(),
        Refusal::OtherKey => tr("The signing key differs from the installed plugin's key. Get a package signed by the original author.").into(),
    }
}

/// Why safe mode keeps a plugin from running.
pub fn plugin_stopped(stopped: nori_plugins::Stopped) -> &'static str {
    match stopped {
        nori_plugins::Stopped::Crashed => tr("Off: nori stopped while it ran"),
        nori_plugins::Stopped::ThisStart => tr("Off until nori starts again"),
    }
}

/// Why plugins are off at this start: the `names` of those nori stopped in, or none for a start that
/// didn't finish.
pub fn plugins_safe(safe: &nori_plugins::SafeStart, names: &[String]) -> String {
    match safe {
        nori_plugins::SafeStart::Crashed { .. } => tr("nori stopped while {value} was running. It’s off now.").replace("{value}", &names.join(", ")),
        nori_plugins::SafeStart::AllOff => tr("nori didn’t finish starting last time. Plugins are off until it starts again.").into(),
    }
}

/// Plugins updated on their own: each one's name and new version.
pub fn plugins_updated(updated: &[(String, String)]) -> String {
    let each: Vec<String> = updated.iter().map(|(name, to)| message(tr("{name} to {to}"), &[("name", name.to_string()), ("to", to.to_string())])).collect();
    tr("Updated {value}").replace("{value}", &each.join(", "))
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
        Value::Switch(on) => (if *on { tr("On") } else { tr("Off") }).into(),
        Value::Choice(i) => options.get(*i as usize).cloned().unwrap_or_default(),
        Value::Flags(f) => format!("{f:#x}"),
        Value::Level(l) => level(*l as f32, 0.01),
        Value::Text(t) => t.clone(),
    }
}

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| tr("nori’s own").into())
}

pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest)
}

/// Why a repo couldn't be read or added.
pub fn repo_problem(p: nori_plugins::RepoProblem) -> &'static str {
    use nori_plugins::RepoProblem as P;
    match p {
        P::Unreachable => tr("Could not reach the repository. Check your connection."),
        P::NotFound => tr("Repository index missing. Check the address."),
        P::Authentication => tr("The repository requires sign-in."),
        P::Forbidden => tr("The repository denied access."),
        P::RateLimited => tr("The repository is busy. Try again later."),
        P::Server => tr("The repository server returned an error. Try again later."),
        P::Http => tr("The repository refused the request."),
        P::NotARepo => tr("Invalid nori repository index. Check the address."),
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
        SearchKind::Songs => tr("SONGS"),
        SearchKind::Albums => tr("ALBUMS"),
        SearchKind::Artists => tr("ARTISTS"),
        SearchKind::Playlists => tr("PLAYLISTS"),
    }
}

/// The top result's head in the search field's preview.
pub fn top_result_group() -> &'static str {
    tr("TOP RESULT")
}

/// A kind's chip on the search page.
pub fn search_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => tr("Songs"),
        SearchKind::Albums => tr("Albums"),
        SearchKind::Artists => tr("Artists"),
        SearchKind::Playlists => tr("Playlists"),
    }
}

/// What the top result is, over its name.
pub fn top_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => tr("SONG"),
        SearchKind::Albums => tr("ALBUM"),
        SearchKind::Artists => tr("ARTIST"),
        SearchKind::Playlists => tr("PLAYLIST"),
    }
}

/// A scope's chip on the search page, as Android's.
pub fn search_scope(scope: nori_core::search::SearchScope) -> &'static str {
    use nori_core::search::SearchScope;
    match scope {
        SearchScope::Everything => tr("Everything"),
        SearchScope::Library => tr("In library"),
        SearchScope::Providers => tr("Not in library yet"),
    }
}

/// The server search failed and the offline answer stays, as Android says it.
pub fn search_fallback(reason: Option<&str>) -> String {
    match reason {
        Some(r) => tr("Server search failed: {r} — showing offline results").replace("{r}", r),
        None => tr("Server search failed — showing offline results").into(),
    }
}

pub fn all_results() -> &'static str {
    tr("All results")
}
/// Home's title.
pub fn listen_now() -> &'static str {
    tr("Listen now")
}
pub fn mixing() -> &'static str {
    tr("MIXING")
}

/// What to say about a device's AutoEQ curve, and the button's word.
pub fn curve_notice(n: &CurveNotice) -> (String, &'static str) {
    match n {
        CurveNotice::Offer { entry, .. } => (tr("{value} connected. Use its AutoEQ curve?").replace("{value}", &entry.name.to_string()), tr("Apply")),
        CurveNotice::Applied { curve, .. } => (tr("Using AutoEQ for {curve}").replace("{curve}", &curve.to_string()), tr("Undo")),
    }
}

pub fn count(n: impl Into<u64>, one: &str, many: &str) -> String {
    let n = n.into();
    match (one, many) {
        ("song", "songs") => tr_plural("songs", n, "1 song", "%d songs"),
        ("album", "albums") => tr_plural("albums", n, "1 album", "%d albums"),
        ("release", "releases") => tr_plural("releases", n, "1 release", "%d releases"),
        ("artist", "artists") => tr_plural("settings_artists", n, "1 artist", "%d artists").replace("%1$d", &n.to_string()),
        ("plugin", "plugins") => tr_plural("plugins_repo_count", n, "1 plugin", "%d plugins").replace("%1$d", &n.to_string()),
        ("download", "downloads") => tr_plural("settings_stored_downloads", n, "1 download", "%d downloads").replace("%1$d", &n.to_string()),
        ("playlist", "playlists") => tr_plural("playlists", n, "1 playlist", "%d playlists"),
        _ => format!("{n} {}", if n == 1 { one } else { many }),
    }
}

/// The lyrics service lyrics came from, by name.
pub fn lyrics_origin(origin: &nori_core::lyrics_sources::LyricsOrigin, plugin_name: &dyn Fn(&str) -> String) -> String {
    use nori_core::lyrics_sources::LyricsOrigin;
    let said = match origin {
        LyricsOrigin::Server => tr("your server"),
        LyricsOrigin::Binilyrics => tr("BiniLyrics"),
        LyricsOrigin::BetterLyrics => tr("BetterLyrics"),
        LyricsOrigin::Paxsenix | LyricsOrigin::PaxsenixMusixmatch | LyricsOrigin::PaxsenixSpotify => "PaxSenix",
        LyricsOrigin::LyricsPlus => tr("LyricsPlus"),
        LyricsOrigin::Unison => "Unison",
        LyricsOrigin::Netease => tr("NetEase"),
        LyricsOrigin::Kugou => tr("KuGou"),
        LyricsOrigin::Lrclib => "LRCLIB",
        LyricsOrigin::YoutubeMusic => "YouTube Music",
        LyricsOrigin::Plugin { id } => return plugin_name(id),
    };
    said.to_string()
}

/// A Home section's title; a playlist's is its name where it is known (`name`), else its kind's.
pub fn home_section(kind: &nori_core::settings::HomeKind, name: Option<&str>) -> String {
    use nori_core::settings::HomeKind;
    match kind {
        HomeKind::ForYou => tr("For you").to_string(),
        HomeKind::Recent => tr("Recently played").to_string(),
        HomeKind::Newest => tr("Recently added").to_string(),
        HomeKind::Frequent => tr("Most played").to_string(),
        HomeKind::Starred => tr("Favorites").to_string(),
        HomeKind::Random => tr("Random").to_string(),
        HomeKind::Playlists => tr("Playlists").to_string(),
        HomeKind::TopSongs => tr("Top songs").to_string(),
        HomeKind::Playlist { .. } => name.unwrap_or(tr("Playlist")).to_string(),
        HomeKind::Genre { name } => name.clone(),
        HomeKind::Decade { start } => decade(*start),
    }
}

/// A song table column's name.
pub fn song_column(column: nori_core::settings::SongColumn) -> &'static str {
    use nori_core::settings::SongColumn;
    match column {
        SongColumn::Title => tr("Title"),
        SongColumn::Artist => tr("Artist"),
        SongColumn::Album => tr("Album"),
        SongColumn::AlbumArtist => tr("Album artist"),
        SongColumn::Year => tr("Year"),
        SongColumn::Genre => tr("Genre"),
        SongColumn::Time => tr("Time"),
        SongColumn::Plays => tr("Plays"),
        SongColumn::Rating => tr("Rating"),
        SongColumn::Format => tr("Format"),
        SongColumn::Added => tr("Added"),
        SongColumn::LastPlayed => tr("Last played"),
        SongColumn::Bpm => tr("BPM"),
        SongColumn::Favorite => tr("Favorite"),
    }
}

/// One of the album grid's orders (`browse::album_sorts`).
/// One of the songs list's orders, by the name the core keeps it under (`browse::song_sorts`).
pub fn song_sort(name: &str) -> &'static str {
    match name {
        "ARTIST" => tr("Artist"),
        "ALBUM" => tr("Album"),
        "YEAR" => tr("Year"),
        "ADDED" => tr("Added"),
        "PLAYS" => tr("Most played"),
        "LONGEST" => tr("Longest"),
        _ => tr("Title"),
    }
}

/// The download queue on the Downloads page: "4 to go · 1 failed", or that nothing is downloading.
pub fn download_queue(waiting: usize, failed: usize) -> String {
    let parts: Vec<String> = [(waiting > 0).then(|| tr("{waiting} to go").replace("{waiting}", &waiting.to_string())), (failed > 0).then(|| tr("{failed} failed").replace("{failed}", &failed.to_string()))].into_iter().flatten().collect();
    if parts.is_empty() { tr("Nothing downloading").into() } else { parts.join(" · ") }
}

/// Whose plays the listening stats count, as their chip names it.
pub fn stats_source(s: nori_core::browse::StatsSource) -> &'static str {
    match s {
        nori_core::browse::StatsSource::Device => tr("This device"),
        nori_core::browse::StatsSource::ServerAccount => tr("All devices"),
    }
}

/// How far back the listening stats count, as their chip names it.
pub fn stats_period(p: nori_core::browse::StatsPeriod) -> &'static str {
    use nori_core::browse::StatsPeriod;
    match p {
        StatsPeriod::Week => tr("Week"),
        StatsPeriod::Month => tr("Month"),
        StatsPeriod::Year => tr("Year"),
        StatsPeriod::AllTime => tr("All time"),
    }
}

/// Under the play count: the time listened; the server knows none.
pub fn stats_headline(p: &nori_core::browse::StatsPage) -> String {
    match p.source {
        nori_core::browse::StatsSource::Device => tr("plays · {value} listened").replace("{value}", &(nori_core::numbers::clock(p.stats.listened_ms / 1000, false)).to_string()),
        nori_core::browse::StatsSource::ServerAccount => tr("plays on your server account").into(),
    }
}

/// What the server account's figures are, or why they are missing or old.
pub fn stats_server_note(h: Option<nori_core::browse::ServerHistory>) -> &'static str {
    use nori_core::browse::ServerHistory;
    match h {
        Some(ServerHistory::Unreached) => tr("Your server didn’t answer. Showing the plays fetched before."),
        Some(ServerHistory::Unavailable) => tr("Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login."),
        Some(ServerHistory::Current) | None => tr("Navidrome counts plays from when it was updated to 0.59, without skips or time listened."),
    }
}

/// "Most around 21:00, mostly on Fridays"; none when nothing was played.
pub fn stats_habit(p: &nori_core::browse::StatsPage) -> Option<String> {
    let hour = p.busiest_hour?;
    let weekdays = [tr("Mondays"), tr("Tuesdays"), tr("Wednesdays"), tr("Thursdays"), tr("Fridays"), tr("Saturdays"), tr("Sundays")];
    Some(match p.busiest_weekday.and_then(|d| weekdays.get(d as usize)) {
        Some(day) => message(tr("Most around {hour}:00, mostly on {day}"), &[("hour", hour.to_string()), ("day", day.to_string())]),
        None => tr("Most around {hour}:00").replace("{hour}", &hour.to_string()),
    })
}

/// What a number under the listening stats' headline counts.
pub fn stat_kind(k: nori_core::browse::StatKind) -> &'static str {
    use nori_core::browse::StatKind;
    match k {
        StatKind::Songs => tr("songs"),
        StatKind::Artists => tr("artists"),
        StatKind::Albums => tr("albums"),
        StatKind::Skips => tr("skips"),
        StatKind::ActiveDays => tr("active days"),
        StatKind::DayStreak => tr("day streak"),
    }
}

pub fn top_songs() -> &'static str {
    tr("Top songs")
}
pub fn top_artists() -> &'static str {
    tr("Top artists")
}
pub fn top_albums() -> &'static str {
    tr("Top albums")
}
pub fn top_genres() -> &'static str {
    tr("Top genres")
}

pub fn album_sort(sort: nori_core::browse::AlbumSort) -> &'static str {
    use nori_core::browse::AlbumSort;
    match sort {
        AlbumSort::ByName => tr("Title"),
        AlbumSort::ByArtist => tr("Artist"),
        AlbumSort::ArtistRows => tr("Artist"),
        AlbumSort::Newest => tr("Added"),
        AlbumSort::Recent => tr("Played"),
        AlbumSort::Frequent => tr("Most played"),
        AlbumSort::Starred => tr("Favorites"),
        AlbumSort::ByYear => tr("Year"),
        AlbumSort::Random => tr("Random"),
        AlbumSort::ByGenre => tr("Genres"),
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
        ReleaseKind::Album => tr("Albums").into(),
        ReleaseKind::Ep => tr("EPs").into(),
        ReleaseKind::Single => tr("Singles").into(),
        ReleaseKind::Live => tr("Live").into(),
        ReleaseKind::Compilation => tr("Compilations").into(),
        ReleaseKind::Soundtrack => tr("Soundtracks").into(),
        ReleaseKind::Remix => tr("Remixes").into(),
        ReleaseKind::Other => tr("Others").into(),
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

/// A table's format: "FLAC 1411", the codec alone when the bit rate is unknown.
pub fn song_format(codec: &str, kbps: u32) -> String {
    let kbps = if kbps > 0 { kbps.to_string() } else { String::new() };
    format!("{} {kbps}", codec.to_uppercase()).trim().to_string()
}

/// A server's date as a cell shows it: its day.
pub fn column_date(raw: &str) -> String {
    raw.chars().take(10).collect()
}

/// A song's rating out of five: "4/5".
pub fn rating(rating: u8) -> String {
    format!("{rating}/5")
}

/// The song waits for the server, which playback keeps asking.
pub fn waiting_for_server() -> &'static str {
    tr("Waiting for the server…")
}

/// The server dropped: the queue goes on with the songs downloaded.
pub fn bridging() -> &'static str {
    tr("Playing downloads until you’re online")
}

pub fn playback_error(kind: nori_core::model::PlaybackError) -> &'static str {
    use nori_core::model::PlaybackError as E;
    match kind {
        E::Output => tr("Could not play through the audio output. Check the device or choose another output."),
        E::Network => tr("Could not reach the music server. Check your connection."),
        E::Source => tr("Could not read the song from its source. Check that you still have access."),
        E::Audio => tr("The audio is unsupported or damaged."),
        E::MissingFile => tr("The song file is missing."),
        E::Other => tr("Playback failed. Try playing the song again."),
    }
}

pub fn playlist_load_failed(e: &NetError) -> String {
    let why = match e {
        NetError::Db { .. } => tr("Could not read the saved playlists."),
        NetError::Http { status: 401 } | NetError::Api { code: 40, .. } => tr("Sign in again."),
        NetError::Http { status: 403 } | NetError::Api { code: 50, .. } => tr("The server denied access."),
        NetError::Http { status } => return tr("Could not load playlists (HTTP {status}).").replace("{status}", &status.to_string()),
        NetError::Parse { .. } => tr("The server sent an unexpected reply."),
        NetError::Transport { kind: FailureKind::Timeout, .. } => tr("The server timed out. Try again."),
        NetError::Transport { .. } => tr("Check your connection and server address."),
        _ => tr("Try again or check your server."),
    };
    tr("Could not load playlists. {why}").replace("{why}", why)
}

pub fn sound_error(e: &nori_core::settings::SoundError) -> &'static str {
    use nori_core::settings::SoundError as E;
    match e {
        E::NoFilters => tr("The preset has no filters."),
        E::Db(_) => tr("Could not save the sound settings."),
    }
}

pub fn plugin_menu_failed(e: nori_plugins::MenuError) -> &'static str {
    match e {
        nori_plugins::MenuError::Unavailable => tr("The plugin is unavailable. Check that it is still installed and on."),
        nori_plugins::MenuError::ActionFailed => tr("The plugin could not complete the action."),
    }
}

pub fn download_failure(why: Option<nori_core::transfers::DownloadFailure>) -> String {
    use nori_core::transfers::DownloadFailure as E;
    match why {
        Some(E::Authentication) => tr("Sign in again"),
        Some(E::Forbidden) => tr("Access denied"),
        Some(E::NotFound) => tr("Song file missing"),
        Some(E::Network) => tr("Could not reach the server"),
        Some(E::Timeout) => tr("The server timed out"),
        Some(E::Storage) => tr("Could not save the file"),
        Some(E::Http { status }) => return tr("Server error (HTTP {status})").replace("{status}", &status.to_string()),
        Some(E::Other) | None => tr("Download failed"),
    }.into()
}

pub fn lyrics_failed() -> &'static str {
    tr("Could not load lyrics.")
}

pub fn update_failed(e: &NetError) -> String {
    let why = match e {
        NetError::Transport { kind: FailureKind::Timeout, .. } => tr("The update service timed out. Try again."),
        NetError::Transport { .. } => tr("Could not reach the update service. Check your connection."),
        NetError::Http { status: 403 | 429 } => tr("The update service limited access. Try again later."),
        NetError::Http { status } => return tr("Could not check for updates (HTTP {status}). Try again later.").replace("{status}", &status.to_string()),
        NetError::Parse { .. } => tr("The update service sent an unexpected reply. Try again later."),
        _ => tr("Try again later."),
    };
    tr("Could not check for updates. {why}").replace("{why}", why)
}

pub fn beat_failure(why: nori_core::beat_model::BeatFailure) -> String {
    use nori_core::beat_model::BeatFailure as E;
    let why = match why {
        E::Network => tr("The download server could not be reached."),
        E::Http => tr("The download server refused the request."),
        E::InvalidResponse => tr("The download server sent an unexpected reply."),
        E::WrongFile => tr("The downloaded file did not pass verification."),
        E::Storage => tr("The file could not be saved."),
    };
    tr("Could not download the AutoMix beat model. {why} nori will try again at the next song.").replace("{why}", why)
}

pub fn net_error(e: &NetError) -> String {
    let said = match e {
        NetError::Transport { kind, .. } => match kind {
            FailureKind::Metered => tr("This server is set to Wi-Fi only"),
            FailureKind::UnknownHost => tr("Server not found. Check the address."),
            FailureKind::Connect => tr("Nothing is answering at that address. Is the port right, and is the server running?"),
            FailureKind::Timeout => tr("The server did not answer in time."),
            FailureKind::Tls => tr("The server's certificate was not accepted."),
            FailureKind::Cleartext => tr("Cleartext HTTP was refused; use https://"),
            FailureKind::ProxyUnreachable => tr("The proxy is not answering. Check its address, and that it is running."),
            FailureKind::ProxyLogin => tr("The proxy did not accept the login. Check its user and password."),
            FailureKind::ProxyNoRoute => tr("The proxy could not reach the server. Check the server's address."),
            _ => "",
        },
        NetError::Http { status } => return tr("HTTP {status}").replace("{status}", &status.to_string()),
        NetError::Api { code: 40, .. } => tr("Wrong user name or password."),
        NetError::Api { code: 41, .. } => tr("This server does not support token authentication."),
        NetError::Api { code: 50, .. } => tr("This user is not allowed to do that."),
        NetError::PlaylistReadOnly => tr("This playlist is read-only for your account."),
        NetError::Smart { refusal } => match refusal {
            SmartRefusal::Unavailable => tr("Smart playlists need a password sign-in"),
            SmartRefusal::SignedOut => tr("Wrong user name or password."),
            SmartRefusal::NotAllowed => tr("This playlist is read-only for your account."),
            SmartRefusal::Missing => tr("This playlist is gone"),
            SmartRefusal::Rules => tr("Navidrome did not accept these rules"),
        },
        NetError::Api { reason, .. } => return reason.clone(),
        NetError::Parse { .. } => tr("That address answered, but not like a Subsonic server. Check the URL (and any reverse-proxy path)."),
        NetError::Db { reason } => return tr("database: {reason}").replace("{reason}", &reason.to_string()),
        NetError::LocalScan { reason } => return reason.clone(),
    };
    if said.is_empty() {
        let NetError::Transport { detail, .. } = e else { return String::new() };
        return detail.clone().unwrap_or_default();
    }
    said.to_string()
}

/// A smart playlist rule's field, in words; a tag the server adds is called by its name.
pub fn smart_field(field: &nori_core::smart::rules::Field) -> String {
    let words = match field.name() {
        "title" => tr("Title"),
        "album" => tr("Album"),
        "artist" => tr("Artist"),
        "albumartist" => tr("Album artist"),
        "genre" => tr("Genre"),
        "year" => tr("Year"),
        "tracknumber" => tr("Track number"),
        "discnumber" => tr("Disc number"),
        "duration" => tr("Length"),
        "loved" => tr("Favorite"),
        "rating" => tr("Rating"),
        "averagerating" => tr("Average rating"),
        "playcount" => tr("Plays"),
        "lastplayed" => tr("Last played"),
        "dateloved" => tr("Date favorited"),
        "daterated" => tr("Date rated"),
        "dateadded" => tr("Date added"),
        "datemodified" => tr("Date modified"),
        "date" => tr("Date"),
        "originaldate" => tr("Original date"),
        "releasedate" => tr("Release date"),
        "originalyear" => tr("Original year"),
        "releaseyear" => tr("Release year"),
        "composer" => tr("Composer"),
        "conductor" => tr("Conductor"),
        "lyricist" => tr("Lyricist"),
        "arranger" => tr("Arranger"),
        "producer" => tr("Producer"),
        "director" => tr("Director"),
        "engineer" => tr("Engineer"),
        "mixer" => tr("Mixer"),
        "remixer" => tr("Remixer"),
        "djmixer" => tr("DJ mixer"),
        "performer" => tr("Performer"),
        "maincredit" => tr("Main credit"),
        "mood" => tr("Mood"),
        "grouping" => tr("Grouping"),
        "releasetype" => tr("Release type"),
        "recordlabel" => tr("Record label"),
        "releasecountry" => tr("Release country"),
        "releasestatus" => tr("Release status"),
        "albumversion" => tr("Album version"),
        "media" => tr("Media"),
        "key" => tr("Key"),
        "language" => tr("Language"),
        "script" => tr("Script"),
        "subtitle" => tr("Subtitle"),
        "work" => tr("Work"),
        "movement" => tr("Movement"),
        "movementname" => tr("Movement name"),
        "movementtotal" => tr("Movements"),
        "tracktotal" => tr("Tracks"),
        "disctotal" => tr("Discs"),
        "isrc" => tr("ISRC"),
        "barcode" => tr("Barcode"),
        "asin" => tr("ASIN"),
        "copyright" => tr("Copyright"),
        "license" => tr("License"),
        "website" => tr("Website"),
        "encodedby" => tr("Encoded by"),
        "encodersettings" => tr("Encoder settings"),
        "comment" => tr("Comment"),
        "lyrics" => tr("Lyrics"),
        "discsubtitle" => tr("Disc subtitle"),
        "albumcomment" => tr("Album comment"),
        "catalognumber" => tr("Catalog number"),
        "explicitstatus" => tr("Explicit"),
        "sorttitle" => tr("Sort title"),
        "sortalbum" => tr("Sort album"),
        "sortartist" => tr("Sort artist"),
        "sortalbumartist" => tr("Sort album artist"),
        "compilation" => tr("Compilation"),
        "hascoverart" => tr("Has cover art"),
        "missing" => tr("Missing file"),
        "bpm" => tr("BPM"),
        "channels" => tr("Channels"),
        "bitrate" => tr("Bit rate"),
        "bitdepth" => tr("Bit depth"),
        "samplerate" => tr("Sample rate"),
        "size" => tr("File size"),
        "filepath" => tr("File path"),
        "filetype" => tr("File type"),
        "codec" => tr("Codec"),
        "library_id" => tr("Library"),
        "rgtrackgain" => tr("Track gain"),
        "rgtrackpeak" => tr("Track peak"),
        "rgalbumgain" => tr("Album gain"),
        "rgalbumpeak" => tr("Album peak"),
        "albumrating" => tr("Album rating"),
        "albumloved" => tr("Album favorite"),
        "albumplaycount" => tr("Album plays"),
        "albumlastplayed" => tr("Album last played"),
        "albumdateloved" => tr("Album date favorited"),
        "albumdaterated" => tr("Album date rated"),
        "albumdateadded" => tr("Album date added"),
        "albumdatemodified" => tr("Album date modified"),
        "albumduration" => tr("Album length"),
        "albumsongcount" => tr("Album songs"),
        "albumsize" => tr("Album size"),
        "artistrating" => tr("Artist rating"),
        "artistloved" => tr("Artist favorite"),
        "artistplaycount" => tr("Artist plays"),
        "artistlastplayed" => tr("Artist last played"),
        "artistdateloved" => tr("Artist date favorited"),
        "artistdaterated" => tr("Artist date rated"),
        "mbz_recording_id" => tr("MusicBrainz recording ID"),
        "mbz_release_track_id" => tr("MusicBrainz track ID"),
        "mbz_album_id" => tr("MusicBrainz release ID"),
        "mbz_release_group_id" => tr("MusicBrainz release group ID"),
        "mbz_artist_id" => tr("MusicBrainz artist ID"),
        "mbz_album_artist_id" => tr("MusicBrainz album artist ID"),
        "playlist" => tr("Playlist"),
        name => return name.to_string(),
    };
    words.to_string()
}

/// What a sort key sorts by, in words.
pub fn smart_sort(by: &nori_core::smart::rules::SortBy) -> String {
    match by {
        nori_core::smart::rules::SortBy::Field(f) => smart_field(f),
        nori_core::smart::rules::SortBy::Random => tr("Random").to_string(),
    }
}

/// A smart playlist rule's comparison, in words.
pub fn smart_op(op: nori_core::smart::rules::Op) -> &'static str {
    use nori_core::smart::rules::Op;
    match op {
        Op::Is => tr("is"),
        Op::IsNot => tr("is not"),
        Op::Gt => tr("is over"),
        Op::Lt => tr("is under"),
        Op::Contains => tr("contains"),
        Op::NotContains => tr("doesn't contain"),
        Op::StartsWith => tr("starts with"),
        Op::EndsWith => tr("ends with"),
        Op::InTheRange => tr("is between"),
        Op::Before => tr("is before"),
        Op::After => tr("is after"),
        Op::InTheLast => tr("in the last"),
        Op::NotInTheLast => tr("not in the last"),
        Op::InPlaylist => tr("is in"),
        Op::NotInPlaylist => tr("is not in"),
        Op::IsMissing => tr("is missing"),
        Op::IsPresent => tr("is present"),
    }
}

/// What a rule's value asks for, before anything is typed.
pub fn smart_value(input: nori_core::smart::rules::draft::Input) -> &'static str {
    use nori_core::smart::rules::draft::Input;
    match input {
        Input::Days => tr("Days"),
        Input::Date => tr("Date, like 2024-05-31"),
        Input::Text | Input::Number | Input::Flag | Input::Playlist => tr("Value"),
    }
}

pub fn smart_flag(on: bool) -> &'static str {
    if on { tr("yes") } else { tr("no") }
}

/// A ready-made smart playlist's name.
pub fn smart_builtin(b: nori_core::model::SmartBuiltin) -> &'static str {
    use nori_core::model::SmartBuiltin::*;
    match b {
        MostPlayed => tr("Most played"),
        RecentlyPlayed => tr("Recently played"),
        RecentlyAdded => tr("Recently added"),
        NeverPlayed => tr("Never played"),
        TopRated => tr("Top rated"),
        ForgottenFavourites => tr("Forgotten favorites"),
        LongTracks => tr("Long tracks"),
    }
}

/// What is wrong with a smart playlist's rules.
pub fn smart_problem(problem: nori_core::SmartProblem) -> &'static str {
    use nori_core::SmartProblem::*;
    match problem {
        NotJson => tr("The playlist definition needs valid JSON."),
        NotObject => tr("The playlist definition needs a JSON object."),
        UnknownKey => tr("The definition contains an unrecognized key."),
        NotRuleOrGroup => tr("Add a rule or a group of rules."),
        SingleRule => tr("Put the rule inside a group."),
        TooDeep => tr("There are too many nested rule groups."),
        NotFlag => tr("A rule needs true or false."),
        NotList => tr("A rule needs a list."),
        NoField => tr("A rule is missing its field."),
        UnknownField => tr("A rule uses an unknown field."),
        NoOperator => tr("A rule is missing its operator."),
        WrongOperator => tr("A rule uses an operator that does not apply to its field."),
        NoValue => tr("A rule is missing its value."),
        TakesNoValue => tr("Remove the value from the rule."),
        NotNumber => tr("A rule needs a whole number."),
        NotDate => tr("A rule needs a date like 2024-05-31."),
        NotText => tr("A rule needs a text value."),
        DaysOutOfRange => tr("Days must be between 0 and 100000."),
        Backwards => tr("A range runs backwards: put the lower end first."),
        CannotSort => tr("The playlist cannot be sorted by that field."),
        Negative => tr("The limit can't be negative."),
        NotDuration => tr("The refresh delay needs a time like 12h or 1d12h."),
    }
}

/// Why a smart playlist was not saved.
pub fn smart_failure(e: &nori_core::smart_form::SaveError) -> String {
    use nori_core::smart_form::SaveError;
    match e {
        SaveError::Rules(nori_core::CoreError::Smart { problem, .. }) => smart_problem(*problem).to_string(),
        SaveError::Rules(_) => tr("Navidrome did not accept these rules").to_string(),
        SaveError::Net(e) => net_error(e),
    }
}

/// A line of a song's menu (menus.rs's `song_menu`).
pub fn song_action(a: &nori_core::menus::SongAction) -> String {
    use nori_core::menus::SongAction as A;
    match a {
        A::Favourite { on: true } => tr("Add to favorites").into(),
        A::Favourite { on: false } => tr("Remove from favorites").into(),
        A::PlayNext => tr("Play next").into(),
        A::AddToQueue => tr("Add to queue").into(),
        A::AddToPlaylist => tr("Add to playlist").into(),
        A::RemoveDownload => tr("Remove download").into(),
        A::StopDownload => tr("Stop download").into(),
        A::Download => tr("Download").into(),
        A::GoToAlbum { .. } => tr("Go to album").into(),
        A::GoToArtist { name, named: true, .. } => tr("Go to {name}").replace("{name}", &name.to_string()),
        A::GoToArtist { named: false, .. } => tr("Go to artist").into(),
        A::AddToLibrary => tr("Add to library").into(),
        A::Lyrics => tr("Lyrics timing").into(),
        A::SleepTimer => tr("Sleep timer").into(),
        A::Radio => tr("Instant mix").into(),
        A::ExcludeFromMixes { on: true } => tr("Exclude from mixes").into(),
        A::ExcludeFromMixes { on: false } => tr("Include in mixes").into(),
        A::Share => tr("Share link").into(),
        A::Details => tr("Details").into(),
    }
}

/// A library filter's field (`genre`, `year`, `grouping`, `mood`, `release_type`, `compilation`), as its
/// dialog names it.
pub fn filter_field(field: &str) -> &'static str {
    match field {
        "genre" => tr("Genre"),
        "year" => tr("Year"),
        "grouping" => tr("Grouping"),
        "mood" => tr("Mood"),
        "release_type" => tr("Release type"),
        "compilation" => tr("Compilation"),
        _ => tr("Filter"),
    }
}

/// A library filter's field set to nothing.
pub fn filter_any() -> &'static str {
    tr("Any")
}

/// The compilation filter's two values.
pub fn compilations(on: bool) -> &'static str {
    if on { tr("Compilations") } else { tr("Not compilations") }
}

/// The library filter dialog's title.
pub fn filter_title(albums: bool) -> &'static str {
    if albums { tr("Filter albums") } else { tr("Filter songs") }
}

/// Under an empty list that the find field `text` left nothing of.
pub fn nothing_has(text: &str) -> String {
    message(tr("Nothing here has “{text}” in its name."), &[("text", text.into())])
}

/// One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
pub fn sleep_choice(c: &nori_core::menus::SleepChoice) -> String {
    match c {
        c if c.end_of_track => tr("End of track").into(),
        c if c.songs > 0 => tr_plural("sleep_songs", c.songs as u64, "After 1 song", "After %d songs"),
        c if c.minutes > 0 => tr_plural("sleep_minutes", c.minutes as u64, "1 minute", "%d minutes"),
        _ => tr("Off").into(),
    }
}

/// Where lyrics came from and how finely they are timed: "From LRCLIB · timed line by line".
pub fn lyrics_from(origin: &nori_core::lyrics_sources::LyricsOrigin, synced: bool, word_timed: bool, plugin_name: &dyn Fn(&str) -> String) -> String {
    let timed = if !synced { tr("not timed") } else if word_timed { tr("timed word by word") } else { tr("timed line by line") };
    message(tr("From {name} · {timed}"), &[("name", (lyrics_origin(origin, plugin_name)).to_string()), ("timed", timed.to_string())])
}

/// Who moved the lyrics' timing, and by how much.
pub fn lyrics_timing(t: nori_core::LyricsTiming) -> String {
    use nori_core::LyricsTiming as T;
    match t {
        T::NotChecked => tr("Not checked against the singing yet").into(),
        T::DoesNotFit => tr("Checked against the singing: does not fit").into(),
        T::Unsure => tr("Checked against the singing: can't tell").into(),
        T::Automatic { ms: 0 } => tr("Checked against the singing: on time").into(),
        T::Automatic { ms } => tr("Adjusted automatically by {ms} ms").replace("{ms}", &format!("{ms:+}")),
        T::Yours { ms, .. } => tr("Adjusted by you: {ms} ms").replace("{ms}", &format!("{ms:+}")),
    }
}

/// The lyrics' shift, "+0.25 s".
pub fn lyrics_shift(ms: i64) -> String {
    format!("{:+.2} s", ms as f64 / 1000.0)
}

pub fn excluded_from_mixes() -> &'static str {
    tr("Left out of mixes")
}
pub fn back_in_mixes() -> &'static str {
    tr("Back in mixes")
}
pub fn share_failed() -> &'static str {
    tr("The server made no link")
}

pub fn added_to_playlist(name: &str) -> String {
    tr("Added to {name}").replace("{name}", name)
}

/// What a playlist the picker offers has of the `asked` songs: its `count` of songs when none, else how many.
pub fn playlist_holds(holds: u32, asked: u32, count: u32) -> String {
    match holds {
        0 => songs(count as usize),
        _ if holds == asked => tr_plural("playlist_has_all", asked as u64, "Has it", "Has all %d"),
        _ => message(tr("Has {holds} of {asked}"), &[("holds", holds.to_string()), ("asked", asked.to_string())]),
    }
}

pub fn playlist_created(name: &str) -> String {
    tr("Made {name}").replace("{name}", name)
}

pub fn removed_from_playlist(name: &str) -> String {
    tr("Removed from {name}").replace("{name}", name)
}

pub fn playlist_renamed(name: &str) -> String {
    tr("Renamed to {name}").replace("{name}", name)
}

pub fn playlist_deleted(name: &str) -> String {
    tr("Deleted {name}").replace("{name}", name)
}

pub fn remove_from_playlist() -> &'static str {
    tr("Remove from playlist")
}
pub fn moved() -> &'static str {
    tr("Moved")
}

/// A playlist of source `source`, which takes only that source's songs.
pub fn takes_only_its_songs(source: &str) -> String {
    tr("On {source}, so it takes only songs from {source}").replace("{source}", source)
}

pub fn playlist_failed(e: &str) -> String {
    tr("The playlist could not be changed: {e}").replace("{e}", e)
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
            g.track_gain.map_or_else(String::new, |v| tr("track {value} dB").replace("{value}", &(fixed(v as f64, 2, true, ".")).to_string())),
            g.album_gain.map_or_else(String::new, |v| tr("album {value} dB").replace("{value}", &(fixed(v as f64, 2, true, ".")).to_string())),
            g.track_peak.map_or_else(String::new, |v| tr("peak {value}").replace("{value}", &(fixed(v as f64, 3, false, ".")).to_string())),
        ], " · ")
    });
    let khz = fixed(s.sampling_rate as f64 / 1000.0, 1, false, ".");
    let khz = khz.strip_suffix(".0").unwrap_or(&khz).to_string();
    let rows = [
        (tr("Title"), s.title.clone()),
        (tr("Artist"), if artists.is_empty() { s.artist.clone() } else { artists }),
        (tr("Album"), s.album.clone()),
        (tr("Track"), join(vec![some(s.disc_number > 0, tr("disc {value}").replace("{value}", &s.disc_number.to_string())), some(s.track > 0, tr("track {value}").replace("{value}", &s.track.to_string()))], ", ")),
        (tr("Year"), some(s.year > 0, s.year.to_string())),
        (tr("Genre"), s.genre.clone().unwrap_or_default()),
        (tr("Duration"), nori_core::numbers::clock(s.duration as i64, false)),
        (tr("Format"), join(vec![s.suffix.to_uppercase(), s.content_type.clone()], " · ")),
        (tr("Quality"), join(vec![
            some(s.bit_rate > 0, format!("{} kbps", s.bit_rate)),
            some(s.sampling_rate > 0, format!("{khz} kHz")),
            some(s.bit_depth > 0, format!("{} bit", s.bit_depth)),
            some(s.channel_count > 0, format!("{} ch", s.channel_count)),
        ], " · ")),
        (tr("Size"), some(s.size > 0, megabytes(s.size as i64, "."))),
        (tr("ReplayGain"), gain),
        ("BPM", some(s.bpm > 0, s.bpm.to_string())),
        (tr("Plays (server)"), some(s.play_count > 0, s.play_count.to_string())),
        (tr("Last played"), s.played.as_deref().map(|p| p.chars().take(16).collect::<String>().replace('T', " ")).unwrap_or_default()),
        (tr("Added"), s.created.as_deref().map(|c| c.chars().take(10).collect()).unwrap_or_default()),
        (tr("Path"), s.path.clone().unwrap_or_default()),
        ("MusicBrainz", s.music_brainz_id.clone().unwrap_or_default()),
        (tr("Comment"), s.comment.clone().unwrap_or_default()),
        (tr("Id"), s.id.clone()),
    ];
    rows.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect()
}

/// A mix's name, as its tile and page say it.
pub fn mix_name(n: nori_core::mixes::board::MixName) -> &'static str {
    use nori_core::mixes::board::MixName as M;
    match n {
        M::Favourites => tr("Favorites"),
        M::QuickPicks => tr("Quick picks"),
        M::Discover => tr("Discover"),
        M::Rewind => tr("Rewind"),
        M::ListenAgain => tr("Listen again"),
        M::Top => tr("Top songs"),
    }
}

/// The devices panel's first row, which brings the music back.
pub fn this_computer() -> &'static str {
    tr("This computer")
}

/// The kinds' words, for telling devices of one name apart.
pub fn kind_words() -> nori_core::remote::KindWords {
    nori_core::remote::KindWords { phone: tr("phone").into(), desktop: tr("computer").into(), terminal: tr("terminal").into(), guest: tr("guest").into() }
}

/// The player's strip while another device plays.
pub fn playing_on(device: &str) -> String {
    tr("Playing on {device}").replace("{device}", device)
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
        OutputPort::Speaker => tr("Speakers").into(),
        OutputPort::Wired => tr("Wired headphones").into(),
        OutputPort::Usb => name.unwrap_or_else(|| "DAC".into()),
        OutputPort::Bluetooth => name.unwrap_or_else(|| tr("device").into()),
        OutputPort::Other => name.unwrap_or_else(|| tr("Other output").into()),
    }
}

/// A place the music can play, as the devices panel lists it: this computer (`d` None) or a device of the
/// account with what it plays and its last refusal; ticked while the music plays there.
/// The id of the devices panel's row for a plugin's cast.
pub const CAST_ROW: &str = "nori-plugin-cast";

/// A plugin's cast as the devices panel lists it: playing there, its volume when it says.
pub fn cast_row(c: &nori_plugins::Cast) -> crate::DeviceRow {
    let what = match c.kind {
        nori_plugins::CastKind::Sink => tr("Casting"),
        nori_plugins::CastKind::Target => tr("Playing there"),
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
    crate::DeviceRow { id: reached_id(r).into(), name: r.output.name.clone().into(), line: tr("Through {device}").replace("{device}", &r.via.to_string()).into(), ..Default::default() }
}

pub fn device_row(d: Option<&nori_core::remote::RemoteDevice>, active: bool) -> crate::DeviceRow {
    use nori_core::remote::wire::Refusal;
    let Some(d) = d else {
        return crate::DeviceRow { name: tr("This computer").into(), active, ..Default::default() };
    };
    let line = d.now.as_ref().map_or_else(|| tr("Idle").to_string(), |e| format!("{} · {}", e.title, e.artist));
    let note = match d.refused {
        Some(Refusal::Stale) => tr("The queue changed there. Try again."),
        Some(Refusal::NotAllowed) => tr("That device said no."),
        Some(Refusal::Unknown) => tr("That is no longer there."),
        Some(Refusal::TooMany) => tr("Too many songs waiting."),
        Some(Refusal::OtherSource) => tr("That device plays from another source."),
        Some(Refusal::DeviceFiles) => tr("Its songs are files on one device and play only there."),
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
        0 => tr("No one yet").into(),
        n => tr("{n} listening").replace("{n}", &n.to_string()),
    }
}

/// The jam as the player's strip says it: "Jam · 2 listening".
pub fn jam_strip(n: usize) -> String {
    tr("Jam · {value}").replace("{value}", &jam_listening(n).to_lowercase())
}

/// A guest's strip: "Jam · Desk · 2 listening".
pub fn jam_guest_strip(host: &str, n: usize) -> String {
    message(tr("Jam · {host} · {value}"), &[("host", host.to_string()), ("value", (jam_listening(n).to_lowercase()).to_string())])
}

/// Under a song a guest asked for.
pub fn jam_waiting(host: &str) -> String {
    tr("Waiting for {host}").replace("{host}", host)
}

/// Beside a song a guest asked for, in the lists.
pub fn asked() -> &'static str {
    tr("Asked")
}
pub fn jam_guest() -> &'static str {
    tr("Jam")
}
pub fn not_an_invite() -> &'static str {
    tr("That is not a jam invite. Paste the whole link the host sent you.")
}
pub fn jam_left() -> &'static str {
    tr("You left the jam")
}
/// Beside a jam guest's song while it paused its own listening: play joins the jam again.
pub fn jam_paused_here() -> &'static str {
    tr("Paused here · Jam still playing")
}

pub fn jam_ended(host: Option<&str>) -> String {
    host.map_or(tr("The jam ended").into(), |h| tr("{h} ended the jam").replace("{h}", h))
}

/// Why a jam was not joined.
pub fn jam_join_failed(e: &nori_host::JoinError) -> String {
    match e {
        nori_host::JoinError::Own => tr("That's your own jam").into(),
        nori_host::JoinError::Ended => tr("This jam has ended. Ask the host for a new invite.").into(),
        nori_host::JoinError::Failed(e) => jam_failed(e, false),
    }
}

pub fn jam_asked(from: &str) -> String {
    tr("Asked by {from}").replace("{from}", from)
}

/// Under a provider's song asked for: accepting it makes the server download it.
pub fn jam_downloads() -> &'static str {
    tr("Downloaded to your server if accepted")
}

pub fn jam_role(role: nori_core::remote::wire::Role) -> &'static str {
    use nori_core::remote::wire::Role;
    match role {
        Role::Host => tr("Host"),
        Role::Admin => tr("Admin"),
        Role::Guest => tr("Guest"),
    }
}

/// Why a guest asking to listen along does not, if it does not.
pub fn jam_along(l: nori_core::remote::Listening) -> &'static str {
    use nori_core::remote::Listening;
    match l {
        Listening::Watching | Listening::Playing => "",
        Listening::HostOff => tr("The host doesn't let guests listen along right now. You can still ask for songs."),
        Listening::ServerOff => tr("This server doesn't let guests listen along. You can still ask for songs."),
        Listening::Refused => tr("The host's songs don't play on this device: it's on another network. You can still ask for songs."),
    }
}

pub fn jam_unsupported() -> &'static str {
    tr("Your server doesn't support jams yet. They need octo-fiesta with nori support in front of it.")
}
pub fn jam_failed(e: &nori_core::remote::JamError, hosting: bool) -> String {
    use nori_core::remote::JamError;
    let action = if hosting { tr("start") } else { tr("join") };
    let help = match e {
        JamError::UnsupportedRelay => return tr("Your server doesn't support jams yet. They need octo-fiesta with nori support in front of it.").into(),
        JamError::InvalidInvite => return tr("That is not a jam invite. Paste the whole link the host sent you.").into(),
        JamError::InvalidReply => tr("The relay sent an unexpected reply. Check the relay and try again.").into(),
        JamError::Local { reason } => tr("{value}. Check your local network and try again.").replace("{value}", reason.trim_end_matches('.')),
        JamError::Request { error } => match error {
            NetError::Transport { kind: FailureKind::Timeout, .. } => tr("The request timed out. Check the connection and try again.").into(),
            NetError::Transport { kind: FailureKind::Tls, .. } => tr("The server's certificate was not accepted. Check the server address and certificate.").into(),
            NetError::Transport { .. } if hosting => tr("Could not reach the server. Check your connection and server address.").into(),
            NetError::Transport { .. } => tr("Could not reach the host. Check your connection and ask the host if the jam is still open.").into(),
            NetError::Http { status: 401 | 403 } if hosting => tr("The server denied access. Check your server sign-in.").into(),
            NetError::Http { status: 401 | 403 } if !hosting => tr("The host refused the invite. Ask for a fresh link.").into(),
            NetError::Http { status: 404 } if !hosting => tr("The host could not find the jam. Ask for a fresh link.").into(),
            NetError::Http { status } => tr("The request failed (HTTP {status}). Try again later.").replace("{status}", &status.to_string()),
            _ => tr("The request failed. Check the connection and try again.").into(),
        },
    };
    message(tr("Could not {action} the jam. {help}"), &[("action", action.to_string()), ("help", help.to_string())])
}
/// Under the invite, when the server's address is a home network's.
pub fn jam_home_only(address: &str) -> String {
    tr("This invite only works on your home network ({address}). Set a public address in the server settings for guests elsewhere.").replace("{address}", address)
}

/// The undo pill after a song is taken out of the queue.
/// Where the offered song stands in its queue, on Home's Continue card: "Artist · 3 of 12".
pub fn offer_place(artist: &str, at: usize, of: usize) -> String {
    message(tr("{artist} · {at} of {of}"), &[("artist", artist.to_string()), ("at", at.to_string()), ("of", of.to_string())])
}

pub fn removed(title: &str) -> String {
    tr("Removed “{title}”").replace("{title}", title)
}

/// The undo pill after the queue is cleared.
pub fn cleared(songs: usize) -> String {
    tr_plural("queue_cleared", songs as u64, "Cleared 1 song", "Cleared %d songs")
        .replace("%1$d", &songs.to_string())
}

pub fn link_copied() -> &'static str {
    tr("Link copied")
}

pub fn paired_with(name: &str) -> String {
    tr("Paired with {name}").replace("{name}", name)
}

/// A paired device's row: whether it answers now, or when it was last nearby.
pub fn paired_row(d: &nori_core::remote::PairedDevice) -> crate::PairedRow {
    use nori_core::remote::PairedReach;
    let line = match (d.reach, d.seen_days) {
        (PairedReach::Answers, _) => tr("Nearby").to_string(),
        (PairedReach::Silent, _) => tr("Can’t reach it").into(),
        (PairedReach::Away, 0) => tr("Not nearby · seen today").into(),
        (PairedReach::Away, 1) => tr("Not nearby · seen yesterday").into(),
        (PairedReach::Away, n) => tr("Not nearby · seen {n} days ago").replace("{n}", &n.to_string()),
    };
    let reachable = d.reach == PairedReach::Answers;
    crate::PairedRow { id: d.id.clone().into(), name: d.name.clone().into(), line: line.into(), kind: device_glyph(d.kind), reachable, active: d.active }
}

/// Why pairing with the device `name` (when its code says it) failed.
pub fn pair_failed(e: nori_core::remote::PairError, name: Option<&str>) -> String {
    use nori_core::remote::PairError;
    let (who, at_start) = name.map_or((tr("the other device"), tr("The other device")), |n| (n, n));
    match e {
        PairError::NotACode => tr("That is not a pairing link. Copy the whole link from the other device.").into(),
        PairError::Own => tr("That is this computer’s own code.").into(),
        PairError::Unavailable => tr("This profile doesn’t pair: devices signed in to one server find each other.").into(),
        PairError::Incompatible => tr("{at_start} uses an incompatible pairing version. Update nori on both devices and copy a new link.").replace("{at_start}", at_start),
        PairError::Unreachable => tr("Can’t reach {who}. Is it on this network, with remote control on?").replace("{who}", who),
        PairError::TimedOut => tr("{at_start} didn’t answer in time.").replace("{at_start}", at_start),
        PairError::Refused => tr("{at_start} turned the code down. Paste the one it shows now.").replace("{at_start}", at_start),
    }
}

/// Why pasted cookies did not sign the account in.
pub fn sign_in_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::SignedIn { name } => tr("Signed in as {name}").replace("{name}", &name.to_string()),
        R::NoSession => tr("These aren’t a signed-in session’s cookies.").into(),
        R::Refused => tr("These cookies weren’t accepted. Sign in again in a private window and copy them anew.").into(),
        R::Unreachable { reason } => tr("Couldn’t be reached ({reason}).").replace("{reason}", &reason.to_string()),
    }
}

/// Why a profile was not added: the form's gap, or the refusal as worded when it came.
pub fn add_failure(f: &nori_core::providers::flow::AddFailure) -> &str {
    match f {
        nori_core::providers::flow::AddFailure::Missing => tr("The server's address and a user name, please."),
        nori_core::providers::flow::AddFailure::Refused { said } => said,
    }
}

/// A sign-in form option's title, the line under it where its name doesn't say enough, and what an
/// empty text shows.
pub fn form_option(what: nori_core::providers::FormField) -> [&'static str; 3] {
    use nori_core::providers::FormField::*;
    match what {
        Name => [tr("Name"), "", tr("Optional")],
        Address => [tr("Server address"), "", ""],
        User => [tr("User name"), "", ""],
        Password => [tr("Password"), "", ""],
        SecondAddress => [tr("Second address"), tr("Used when the first one doesn’t respond."), "https://music.example.com"],
        ApiKey => [tr("API key"), tr("Replaces user and password. OpenSubsonic servers only."), ""],
        Headers => [tr("HTTP headers"), tr("One per line, as Name: value."), "X-Token: abc"],
        LegacyAuth => [tr("Legacy authentication"), tr("Sends the password instead of a token. Set automatically when the server requires it."), ""],
        SelfSigned => [tr("Self-signed certificate"), tr("Accepts this server’s own certificate. Not needed for installed certificates."), ""],
        WifiOnly => [tr("Wi-Fi only"), tr("Not over mobile data."), ""],
        ClientCert => [tr("Client certificate"), "", ""],
        Proxy => [tr("Proxy"), "", ""],
        Folders => [tr("Music folders"), "", ""],
    }
}

/// What a part of a profile's form is called.
pub fn form_group(g: nori_core::providers::FieldGroup) -> String {
    use nori_core::providers::FieldGroup::*;
    match g {
        Profile => tr("Profile"),
        Server => tr("Server"),
        Account => tr("Account"),
        Security => tr("Security"),
        Network => tr("Network"),
    }
    .to_uppercase()
}

/// What an entry of the sign-in form says when nothing is set, and a client certificate when one is.
pub fn nothing_set() -> &'static str {
    tr("None")
}
pub fn cert_set() -> &'static str {
    tr("Imported")
}

/// Why a client certificate was not taken.
pub fn cert_error(e: nori_core::cert::CertError) -> &'static str {
    use nori_core::cert::CertError;
    match e {
        CertError::WriteFile => tr("Could not save the client certificate. Check free space and try again."),
        CertError::ReadFile => tr("Could not read the certificate file. Check that you can open it."),
        CertError::ReadIdentity => tr("Could not read the saved client certificate. Import it again."),
        CertError::Password => tr("The password doesn’t open this certificate."),
        CertError::NotPkcs12 => tr("This isn’t a .p12 certificate with its key."),
        CertError::Unsupported => tr("This certificate is encrypted in a way nori doesn’t read."),
    }
}

/// What the certificate's sheet asks for before Save.
pub fn cert_file_missing() -> &'static str {
    tr("Type the path of a .p12 file.")
}

/// Why the proxy's fields are not a proxy.
pub fn proxy_error(e: nori_core::proxy::ProxyError) -> &'static str {
    use nori_core::proxy::ProxyError;
    match e {
        ProxyError::NotSocks5 => tr("Only SOCKS5 proxies work here."),
        ProxyError::Host => tr("The proxy needs a host: a name or an IP address."),
        ProxyError::Port => tr("The proxy’s port is a number from 1 to 65535."),
        ProxyError::Login => tr("The proxy’s login goes in its user and password fields, and a password needs a user."),
    }
}

/// Why a code did not sign the account in.
pub fn code_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::Unreachable { reason } => tr("Couldn’t be reached ({reason}).").replace("{reason}", &reason.to_string()),
        _ => tr("It wasn’t allowed. Get a new code and try again.").into(),
    }
}

/// The numbered steps, one a line, to copy a signed-in browser's request for the paste sign-in, at the service
/// called `service`.
pub fn paste_steps(service: &str) -> String {
    let steps = [
        tr("In a private browser window, sign in to {service}.").replace("{service}", service),
        tr("Open the developer tools: press F12, or right-click the page and choose Inspect. Then open the Network tab.").into(),
        tr("Choose Doc (HTML in Firefox), then reload with Ctrl+Shift+R (Cmd+Shift+R on a Mac).").into(),
        tr("Right-click the request that appears and choose Copy › Copy as cURL. In Firefox: Copy Value › Copy as cURL.").into(),
        tr("Close the window without signing out, then paste the request here.").into(),
    ];
    steps.iter().enumerate().map(|(n, step)| format!("{}. {step}", n + 1)).collect::<Vec<_>>().join("\n")
}

/// The account sheet's code step, for the service called `service`.
pub fn code_words(service: &str) -> crate::CodeWords {
    crate::CodeWords {
        with_code: tr("Sign in with a code").into(),
        window_instead: tr("Sign in in a window instead").into(),
        how: tr("Open the page in a browser where you’re signed in to {service}, check the code, and allow nori.").replace("{service}", service).into(),
        asking: tr("Getting a code…").into(),
        copy: tr("Copy code").into(),
        waiting: tr("Waiting for you to allow it…").into(),
        expired: tr("This code expired.").into(),
        renew: tr("Get a new code").into(),
    }
}

#[cfg(test)]
pub fn open_in_browser() -> &'static str {
    tr("Open in browser")
}
#[cfg(test)]
pub fn copy_link() -> &'static str {
    tr("Copy link")
}
pub fn code_copied() -> &'static str {
    tr("Code copied")
}
#[cfg(test)]
pub fn browser_unavailable() -> &'static str {
    tr("Couldn’t open the browser. Copy the link to open it yourself.")
}

/// Why the sign-in window did not open, over the pasting it falls back to.
pub fn no_sign_in_window(why: nori_sign_in_window::NoWindow) -> &'static str {
    match why {
        nori_sign_in_window::NoWindow::Unavailable => tr("The sign-in window could not open here. Paste cookies from a browser instead."),
        nori_sign_in_window::NoWindow::ProxyUnsupported => tr("The sign-in window can’t go through this profile’s proxy. Paste cookies from a browser instead."),
        nori_sign_in_window::NoWindow::NoTls => tr("The sign-in window can’t open secure pages here: install glib-networking. Paste cookies from a browser instead."),
    }
}

/// A song's title as shown: "Untitled" for one that has none (some uploads have a blank one).
pub fn title(t: &str) -> &str {
    if t.trim().is_empty() { tr("Untitled") } else { t }
}

/// A song's album as the player names it: "Single" for one that has none but a release to open.
pub fn album<'a>(name: &'a str, id: Option<&str>) -> &'a str {
    if name.is_empty() && id.is_some() { tr("Single") } else { name }
}

/// What a profile is called: its name or address, else its provider's name.
pub fn profile_label(p: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::label(&p.name, &p.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_of(kinds, &p.kind).name)
}

/// What `member` is called among `members`, its group's (the core's `member_label`), else its provider's name.
pub fn member_label(members: &[nori_core::settings::SavedServer], member: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::member_label(members.to_vec(), member.clone())).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_of(kinds, &member.kind).name)
}

/// What a group's members are called, in its order, one after another.
pub fn members_line(members: &[nori_core::settings::SavedServer], kinds: &nori_core::providers::Kinds) -> String {
    members.iter().map(|m| member_label(members, m, kinds)).collect::<Vec<_>>().join(", ")
}

/// What a profile's icon is called on its picker: its provider's mark by the provider's name (`provider`), the
/// letter by the picture that stands in its place when the profile has one.
pub fn profile_icon_name(icon: nori_core::settings::ProfileIcon, provider: &str, picture: bool) -> String {
    use nori_core::settings::ProfileIcon;
    match icon {
        ProfileIcon::Picture => tr("Your picture"),
        ProfileIcon::Letter if picture => tr("Picture"),
        ProfileIcon::Letter => tr("Letter"),
        ProfileIcon::Provider => provider,
        ProfileIcon::Sing => tr("Singing"),
        ProfileIcon::Surprise => tr("Surprised"),
        ProfileIcon::Talking => tr("Talking"),
        ProfileIcon::LookUp => tr("Looking up"),
        ProfileIcon::Satisfied => tr("Smiling"),
        ProfileIcon::Think => tr("Thinking"),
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
        (true, true) => (if place.is_empty() { service } else { place }, tr("Not signed in").into()),
        (false, false) => (p.user.clone(), place),
        (true, false) => (if place.is_empty() { service } else { place }, String::new()),
    }
}

/// The AutoEQ search field's placeholder, with how many headphones the list has.
pub fn autoeq_search(count: u32) -> String {
    tr("Search {count} headphones").replace("{count}", &count.to_string())
}

/// An AutoEQ curve's line under its name: who measured it, the form and the target, whichever are known.
pub fn autoeq_caption(e: &nori_core::AutoEqEntry) -> String {
    [e.source.as_str(), e.form.as_str(), e.target.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn autoeq_applied(name: &str) -> String {
    tr("The equalizer is now {name}’s AutoEQ curve.").replace("{name}", name)
}

/// Over the curves suggested for the output playing.
pub fn autoeq_for(output: &str) -> String {
    tr("For {output}").replace("{output}", output)
}

pub fn autoeq_no_curve() -> &'static str {
    tr("AutoEQ has no curve for these headphones.")
}

/// A saved profile's line: the devices it is used on by itself.
pub fn profile_use(outputs: &[String]) -> String {
    if outputs.is_empty() { String::new() } else { tr("Used on {outputs}").replace("{outputs}", &outputs.join(", ")) }
}

/// The dialog offering downloaded songs an analysis: its title, why, and how long it takes.
pub fn analysis_offer(o: &nori_core::automix::AnalysisOffer) -> (String, &'static str, String) {
    use nori_core::automix::AnalysisReason;
    let title = tr_plural("analysis_offer_title", o.songs as u64, "Analyze %d downloaded song?", "Analyze %d downloaded songs?");
    let why = match o.reason {
        AnalysisReason::TurnedOn => tr("AutoMix mixes songs best once they're analyzed. Otherwise each is analyzed when it plays."),
        AnalysisReason::Changed => tr("AutoMix's analysis changed in this update. Otherwise each is analyzed again when it plays."),
    };
    (title, why, about(o.minutes))
}

/// "About 5 min", "About 1 h 20 min".
fn about(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => tr("Under a minute").into(),
        (0, m) => tr("About {m} min").replace("{m}", &m.to_string()),
        (h, 0) => tr("About {h} h").replace("{h}", &h.to_string()),
        (h, m) => message(tr("About {h} h {m} min"), &[("h", h.to_string()), ("m", m.to_string())]),
    }
}

/// What the account sheet calls those an account may act as, over their list.
pub fn identities_title(kind: nori_core::providers::IdentityKind) -> &'static str {
    match kind {
        nori_core::providers::IdentityKind::Channel => tr("CHANNEL"),
    }
}

pub fn identity_failed() -> &'static str {
    tr("Could not switch")
}

/// The downloads' progress card in words: its title, the line under it, and how long and how fast.
pub fn progress(p: &nori_core::transfers::Progress) -> [String; 3] {
    use nori_core::transfers::{NoticeKind, Progress};
    let join = |parts: &[String]| parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
    match p {
        Progress::Fetching(n) => {
            let of = message(tr("{value1} of {value2}"), &[("value1", n.position.to_string()), ("value2", n.total.to_string())]);
            let title = match n.kind {
                NoticeKind::Waiting => tr("Waiting for a network").to_string(),
                NoticeKind::OneNamed => tr("Downloading “{name}”").replace("{name}", &n.current),
                NoticeKind::One => tr_plural("said_downloading", 1, "Downloading 1 song", "Downloading %d songs"),
                NoticeKind::Many if !n.label.is_empty() => tr("Downloading “{name}”").replace("{name}", &n.label),
                NoticeKind::Many => tr("Downloading {of}").replace("{of}", &of),
            };
            let counted = n.kind == NoticeKind::Waiting || (n.kind == NoticeKind::Many && !n.label.is_empty());
            let current = if n.kind == NoticeKind::OneNamed { String::new() } else { n.current.clone() };
            let speed = if n.kind == NoticeKind::Waiting { String::new() } else { numbers::speed(n.speed_bps, ".") };
            [title, join(&[if counted { of } else { String::new() }, current, n.artist.clone()]), join(&[time_left(n.eta_s), speed])]
        }
        Progress::Processing { work: w, .. } => {
            let title = if w.lyrics > 0 {
                tr("Finding lyrics for {value}…").replace("{value}", &songs(w.lyrics as usize))
            } else if w.analysing > 0 {
                tr("Analyzing {value}…").replace("{value}", &songs(w.analysing as usize))
            } else {
                tr("Detecting beats for {value}…").replace("{value}", &songs(w.beats as usize))
            };
            let analysing = if w.lyrics > 0 && w.analysing > 0 { tr_plural("processing_analysing", w.analysing as u64, "%d to analyze", "%d to analyze") } else { String::new() };
            let beats = if (w.lyrics > 0 || w.analysing > 0) && w.beats > 0 { tr_plural("processing_beats", w.beats as u64, "%d for beat detection", "%d for beat detection") } else { String::new() };
            [title, join(&[analysing, beats]), time_left(w.eta_s)]
        }
    }
}

/// "12 s left", "1:30 left"; empty when not known.
fn time_left(seconds: i64) -> String {
    match seconds {
        ..0 => String::new(),
        0..60 => tr("{seconds} s left").replace("{seconds}", &seconds.to_string()),
        _ => tr("{value} left").replace("{value}", &numbers::clock(seconds, false)),
    }
}

/// The Support page's Give button: what is chosen comes to `amount`, every month or once; nothing payable, none.
pub fn support_give(amount: Option<&str>, monthly: bool) -> String {
    match amount {
        None => tr("Choose an amount").into(),
        Some(a) if monthly => tr("Give {a} a month").replace("{a}", a),
        Some(a) => tr("Give {a}").replace("{a}", a),
    }
}

/// What is typed for Other says once it is past a limit; empty while it is not.
pub fn support_limit(c: &nori_core::support::SupportChoice) -> String {
    use nori_core::support::TypedAmount;
    match c.typed {
        Some(TypedAmount::TooLittle { least }) => tr("At least {amount}").replace("{amount}", &nori_host::support::money(least, &c.currency)),
        Some(TypedAmount::TooMuch { most }) => tr("At most {amount}").replace("{amount}", &nori_host::support::money(most, &c.currency)),
        _ => String::new(),
    }
}

/// When a monthly payment set to stop ends, on `day`.
pub fn support_ends(day: &str) -> String {
    tr("Ends {day}").replace("{day}", day)
}

/// The thanks for the `n` months a monthly payment that just stopped paid for.
pub fn support_thanks_months(n: u32) -> String {
    tr_plural("support_thanks_months", n as u64, "Thank you for a month of support.", "Thank you for %d months of support.")
}

/// Why the support service could not start a payment, stop or keep the monthly one, or open its page.
pub fn support_failed(e: &NetError) -> String {
    match e {
        NetError::Http { status: 409 } => tr("Your monthly support is in another currency").into(),
        e => tr("The support service didn't answer. {value}").replace("{value}", &net_error(e)),
    }
}

// Settings › About, as Android's: what this is and what it is built out of; the first row copies it all.
#[cfg(test)]
pub fn support_title() -> &'static str {
    tr("Support nori")
}
#[cfg(test)]
pub fn copy_it() -> &'static str {
    tr("Copy")
}
pub fn report_copied() -> &'static str {
    tr("Copied")
}
#[cfg(test)]
pub fn under_the_hood() -> &'static str {
    tr("Under the hood")
}
#[cfg(test)]
pub fn open_source() -> &'static str {
    tr("Open source")
}
#[cfg(test)]
pub fn free_software() -> &'static str {
    tr("nori is free software")
}
pub fn licence_line() -> &'static str {
    tr("AGPL-3.0 license · Copyright (c) 2026 norifm")
}
pub fn licences() -> &'static str {
    tr("Licenses")
}
pub fn close() -> &'static str {
    tr("Close")
}

/// A group of the licenses page, by what its credits are part of.
pub fn credit_group(g: crate::settings::CreditGroup) -> &'static str {
    use crate::settings::CreditGroup;
    match g {
        CreditGroup::Core => tr("Rust core"),
        CreditGroup::Desktop => tr("Desktop"),
        CreditGroup::Data => tr("Fonts and data"),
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
    let title = tr("nori {version}").replace("{version}", version);
    let build = message(tr("Desktop {value} · {os} {arch}"), &[("value", (if debug { "debug" } else { "release" }).to_string()), ("os", os.to_string()), ("arch", arch.to_string())]);
    let parts = [
        (tr("Playback"), tr("Symphonia decodes, cpal plays · equalizer, crossfeed and limiter in the Rust core")),
        (tr("Library and search"), tr("SQLite with full-text search through rusqlite · the Rust core, built in")),
        ("AutoMix", tr("Beat and key analysis on this computer with RustFFT · tempo changes by Signalsmith Stretch, ported to Rust")),
        (tr("Interface"), tr("Slint, drawn by Skia on wgpu · covers fetched, kept and decoded by the Rust core")),
    ];
    let report = std::iter::once(format!("{title} ({build})")).chain(parts.iter().map(|(what, line)| format!("{what}: {line}"))).collect::<Vec<_>>().join("\n");
    AboutFacts { title, build, parts, report }
}

/// `template` in the app's language, its one placeholder (`{name}` or `%1$s`) filled with `value`.
pub fn filled(template: &str, value: &str) -> String {
    let t = tr_dyn(template);
    match (t.find('{'), t.find('}')) {
        (Some(a), Some(b)) if a < b => format!("{}{value}{}", &t[..a], &t[b + 1..]),
        _ => android_form(t, value),
    }
}

/// Puts a window's words through the table: `L10n.t`, and `L10n.f` for a sentence around one value.
pub fn bind(l10n: crate::L10n<'_>) {
    l10n.on_tr(|s| tr_dyn(&s).into());
    l10n.on_fill(|s, value| filled(&s, &value).into());
    l10n.set_bound(true);
}

/// An Android string's value filled: its `%1$s` with `value`, its `%%` a percent sign.
pub fn android_form(template: &str, value: &str) -> String {
    template.replace("%1$s", value).replace("%%", "%")
}

/// `n` songs put in the queue: to play next, or at its end (Android's words).
pub fn queued(next: bool, n: u64) -> String {
    if next {
        tr_plural("queued_next", n, "%d song plays next", "%d songs play next")
    } else {
        tr_plural("queued_end", n, "%d song added to the queue", "%d songs added to the queue")
    }
}

/// `n` songs being downloaded (Android's words).
pub fn downloading(n: u64) -> String {
    tr_plural("said_downloading", n, "Downloading %d song", "Downloading %d songs")
}

/// Why nothing on the equalizer page reaches the sound.
pub fn eq_bypass(why: nori_core::settings::EqBypass) -> &'static str {
    match why {
        nori_core::settings::EqBypass::BitPerfect => tr("Bit-perfect USB output is active, so nothing here touches the audio."),
        nori_core::settings::EqBypass::Output => tr("No processing on this output: nothing here changes the sound. Turn it off in Settings, under Sound."),
    }
}

/// Under the lyrics: where they came from (`source`, as [`lyrics_origin`] says it), in Android's words.
pub fn lyrics_credit(source: &str) -> String {
    android_form(tr("From %1$s"), source)
}

pub fn no_lyrics_for_song() -> &'static str {
    tr("No lyrics for this song")
}

/// The monthly support row while a payment runs, and the line its sheet opens on.
pub fn support_monthly_on() -> &'static str {
    tr("On")
}

pub fn support_every_month() -> &'static str {
    tr("Every month")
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
    fn a_tables_cells_are_worded_short() {
        assert_eq!(
            [song_format("flac", 1_411), song_format("flac", 0), song_format("", 320), song_format("", 0)],
            ["FLAC 1411", "FLAC", "320", ""]
        );
        assert_eq!(column_date("2025-01-02T03:04:05Z"), "2025-01-02");
        assert_eq!(rating(4), "4/5");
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
            pipes: vec![nori_plugins::PipeGrant { name: "discord-ipc-".into(), prefix: true }, nori_plugins::PipeGrant { name: "discord-ipc-0".into(), prefix: false }],
            pipes_asked: Vec::new(),
            package_id: None,
            bluetooth: false,
            permissions: Vec::new(),
            hooks: vec![nori_plugins::Hook::LyricLine],
            wakes: Vec::new(),
            commands: Vec::new(),
            cache_bytes: 0,
            asset_bytes: 3 << 20,
            rows: Vec::new(),
        };
        let mut p = nori_plugins::PluginPreview { card, file: String::new(), repo: Some(nori_plugins::OFFICIAL.into()), key: Some("ab".into()), digest: String::new() };
        assert_eq!(preview_note(&p, false, &[]), ["Counts letters", "It’s a playback helper.", "Connects to a.example and devices on your network. Talks to Discord on this computer: sees your Discord name and sets your activity. Wakes at each lyric line while music plays. Downloads 3 MB of files.", "From nori’s own"]);
        p.key = None;
        assert!(preview_note(&p, false, &[]).contains(&"Unsigned".to_string()));
        let last = |turns_on| preview_note(&p, turns_on, &[]).last().cloned();
        assert_eq!((last(false).as_deref(), last(true).as_deref()), (Some("Unsigned"), Some(installed_on())), "only what turns on says so");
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

    #[test]
    fn translations_lookup_and_plurals() {
        use crate::i18n_gen::{lookup_for, plural_for};
        assert_eq!(lookup_for("en", "Albums"), "Albums");
        assert_eq!(lookup_for("es", "Albums"), "Álbumes");
        assert_eq!(lookup_for("pl", "Albums"), "Albumy");
        assert_eq!(lookup_for("es", "untranslated-key"), "untranslated-key");
        assert_eq!(plural_for("es", "songs", 1, "%d song", "%d songs"), "1 canción");
        assert_eq!(plural_for("es", "songs", 3, "%d song", "%d songs"), "3 canciones");
        assert_eq!(plural_for("pl", "songs", 1, "%d song", "%d songs"), "1 utwór");
        assert_eq!(plural_for("pl", "songs", 2, "%d song", "%d songs"), "2 utwory");
        assert_eq!(plural_for("pl", "songs", 5, "%d song", "%d songs"), "5 utworów");
        assert_eq!(plural_for("pl", "songs", 22, "%d song", "%d songs"), "22 utwory");
    }

    /// Every screen drawn in Spanish shows no English the catalog translates. Run in a process of its
    /// own: the language is the process's.
    #[test]
    fn every_screen_reads_in_spanish() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["words::tests::screens_in_spanish", "--exact", "--ignored", "--test-threads=1", "--nocapture"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    #[ignore = "run by every_screen_reads_in_spanish, in a process of its own"]
    fn screens_in_spanish() {
        use crate::{Panel, View};
        use i_slint_backend_testing::{AccessibleRole, ElementQuery};
        use slint::ComponentHandle;
        let es: serde_json::Value = serde_json::from_str(include_str!("../../../i18n/es.json")).unwrap();
        // The English the catalog turns into other words: names it keeps (AutoMix, nori) are no sign.
        let english: std::collections::HashSet<&str> = es["strings"].as_object().unwrap().iter().filter(|(en, tr)| tr.as_str() != Some(en.as_str()) && en.chars().filter(|c| c.is_alphabetic()).count() > 2).map(|(en, _)| en.as_str()).collect();
        // Every word the Spanish catalog uses: a drawn word outside it is a literal no entry translates.
        fn walk(v: &serde_json::Value, out: &mut std::collections::HashSet<String>) {
            match v {
                serde_json::Value::String(s) => out.extend(s.split(|c: char| !c.is_alphabetic()).map(str::to_lowercase)),
                serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
                serde_json::Value::Object(o) => o.values().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut spanish = std::collections::HashSet::new();
        walk(&es, &mut spanish);
        // Names no language changes.
        let names = ["nori"];
        let bare = |text: &str| -> Vec<String> {
            text.split(|c: char| !c.is_alphabetic())
                .filter(|w| w.len() > 2 && w.chars().all(|c| c.is_ascii_alphabetic()) && !spanish.contains(&w.to_lowercase()) && !names.iter().any(|n| n.eq_ignore_ascii_case(w)))
                .map(str::to_string)
                .collect()
        };
        crate::i18n_gen::set_language("es");
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        )))
        .unwrap();
        let ui = crate::app::tests::window();
        crate::eq::fill(&ui, &nori_core::settings::StoredPrefs::default());
        ui.window().set_size(slint::LogicalSize::new(1280.0, 900.0));
        ui.show().unwrap();
        // The pills are windows of their own, each with its words bound.
        let (top, bar) = (crate::TopBar::new().unwrap(), crate::PlayerBar::new().unwrap());
        bind(top.global::<crate::L10n>());
        bind(bar.global::<crate::L10n>());
        top.window().set_size(slint::LogicalSize::new(1000.0, 48.0));
        bar.window().set_size(slint::LogicalSize::new(1000.0, 72.0));
        top.show().unwrap();
        bar.show().unwrap();
        let views = [View::Home, View::Search, View::Albums, View::Artists, View::Playlists, View::Songs, View::Page, View::Login, View::Settings, View::Equalizer, View::Shelf, View::ForYou, View::Favorites, View::Support, View::Genres, View::History, View::Downloads, View::Stats, View::Decades];
        let mut left = Vec::new();
        let mut look = |what: String| {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            let found = [ElementQuery::from_root(&ui), ElementQuery::from_root(&top), ElementQuery::from_root(&bar)].into_iter().flat_map(|q| q.match_descendants().match_accessible_role(AccessibleRole::Text).find_all());
            for t in found {
                let shown = t.computed_opacity() > 0.0 && t.size().width > 0.0;
                let Some(text) = t.accessible_label().filter(|_| shown) else { continue };
                if english.contains(text.trim()) {
                    left.push(format!("{what}: {text}"));
                }
                left.extend(bare(&text).into_iter().map(|w| format!("{what}: {w} (in no catalog entry, in “{text}”)")));
            }
        };
        for v in views {
            ui.set_view(v);
            look(format!("{v:?}"));
        }
        ui.set_full_player(true);
        for p in [Panel::Queue, Panel::Lyrics, Panel::Devices] {
            ui.set_full_panel(p);
            look(format!("Now Playing, {p:?}"));
        }
        left.sort();
        left.dedup();
        assert!(left.is_empty(), "English in Spanish:\n{}", left.join("\n"));
    }
}
