//! Wording shared by the desktop and terminal clients. Each keeps its own controls and shortcuts.

mod catalog;
pub mod filters;
pub mod settings;
mod translate;
pub use translate::{language, set_language, tr, tr_plural};

pub use nori_core::lines::isolate;
use nori_core::numbers::{self, POINT};
use nori_core::transport::{FailureKind, NetError};
use nori_core::providers::Kinds;
use nori_core::settings::{member_label_in_group, member_label_in, SavedServer, ServerKind, StoredPrefs};
use nori_core::{PresetKind, Song};
use nori_host::desktop::folder::Client;

/// A count in a library caption. Each noun selects its own catalog entry and English forms.
#[derive(Clone, Copy)]
pub enum Noun {
    Song,
    Album,
    Release,
    Artist,
    Plugin,
    Download,
    Playlist,
    Folder,
    Genre,
    Entry,
}

impl Noun {
    pub fn count(self, n: impl Into<u64>) -> String {
        let n = n.into();
        match self {
            Self::Song => tr_plural("songs", n, "1 song", "%d songs"),
            Self::Album => tr_plural("albums", n, "1 album", "%d albums"),
            Self::Release => tr_plural("releases", n, "1 release", "%d releases"),
            Self::Artist => tr_plural("settings_artists", n, "1 artist", "%d artists").replace("%1$d", &n.to_string()),
            Self::Plugin => tr_plural("plugins_repo_count", n, "1 plugin", "%d plugins").replace("%1$d", &n.to_string()),
            Self::Download => tr_plural("settings_stored_downloads", n, "1 download", "%d downloads").replace("%1$d", &n.to_string()),
            Self::Playlist => tr_plural("playlists", n, "1 playlist", "%d playlists"),
            Self::Folder => tr_plural("folders", n, "1 folder", "%d folders"),
            Self::Genre => format!("{n} {}", if n == 1 { "genre" } else { "genres" }),
            Self::Entry => format!("{n} {}", if n == 1 { "entry" } else { "entries" }),
        }
    }
}

/// Two names on the same display line. Keep each in its own direction.
pub fn name_pair(first: &str, second: &str) -> String {
    format!("{} · {}", isolate(first), isolate(second))
}

/// Home filter labels may include a source. The raw label travels back with the selection.
pub fn filter_label(label: &str) -> String {
    label.rsplit_once(" · ").map_or_else(|| label.to_owned(), |(filter, source)| name_pair(filter, source))
}

/// Fills named placeholders in a translated template.
pub fn message(template: &str, values: &[(&str, &str)]) -> String {
    let mut result = String::with_capacity(template.len());
    for part in template.split_inclusive('}') {
        if let Some((prefix, name)) = part.strip_suffix('}').and_then(|s| s.rsplit_once('{')) {
            if let Some((_, value)) = values.iter().find(|(key, _)| name == *key) {
                result.push_str(prefix);
                result.push_str(value);
                continue;
            }
        }
        result.push_str(part);
    }
    result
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
    message(tr("{done} Some of it was lost: {lost}."), &[("done", done), ("lost", &lost.join(", "))])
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

/// A scrobbling account's service.
pub fn scrobbler(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => "ListenBrainz",
        nori_core::settings::ScrobblerKind::LibreFm => "Libre.fm",
        nori_core::settings::ScrobblerKind::LastFm => "Last.fm",
    }
}

pub fn show_all() -> &'static str {
    tr("Show all")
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

pub fn remove() -> &'static str {
    tr("Remove")
}

pub fn save() -> &'static str {
    tr("Save")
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
        P::Other { version } => Some(message(tr("{value} came back at {version}"), &[("value", &p.id), ("version", version)])),
        P::FromFile => Some(tr("{value} was installed from a file: install it again").replace("{value}", &p.id)),
        P::Unavailable { reason } => Some(message(tr("{value} could not be restored. {reason}"), &[("value", &p.id), ("reason", reason)])),
    }));
    said.join(" · ")
}

pub fn install() -> &'static str {
    tr("Install")
}

pub fn installing() -> &'static str {
    tr("Installing…")
}

/// The plugins picked on the welcome that would not install, by name.
pub fn welcome_refused(names: &[String]) -> String {
    tr("Couldn't install {value}").replace("{value}", &names.join(", "))
}

/// A first-run question's title.
pub fn setup_step(step: nori_core::setup::SetupStep) -> &'static str {
    use nori_core::setup::SetupStep as S;
    match step {
        S::Listening => tr("Between songs"),
        S::Data => tr("On mobile data"),
        S::Online => tr("Online extras"),
        S::Look => tr("Make it yours"),
        S::Pair => pair_a_device(),
    }
}

/// A first-run answer's name and what it does.
pub fn setup_answer(answer: nori_core::setup::SetupAnswer) -> (&'static str, &'static str) {
    use nori_core::setup::SetupAnswer as A;
    match answer {
        A::NoMixing => (tr("No mixing"), tr("Songs play whole, one after another")),
        A::AutoMix => ("AutoMix", tr("Loops, tempo bends and drops, like a DJ")),
        A::Original => (tr("Original quality"), tr("Files as they are on your server")),
        A::High => (tr("High quality"), tr("192 kbps, about 1.4 MB a minute")),
        A::SaveData => (tr("Save data"), tr("128 kbps, about 1 MB a minute")),
    }
}

/// Why a profile of plugin `name`'s kind doesn't open here.
pub fn profile_waits(name: &str, wait: nori_core::providers::ProfileWait) -> String {
    use nori_core::providers::ProfileWait as W;
    match wait {
        W::Install => tr("This profile plays from {name}, a plugin that isn’t installed.").replace("{name}", &isolate(name)),
        W::Update => tr("This profile plays from {name}, a plugin being updated for this version of nori.").replace("{name}", &isolate(name)),
        W::UpdateByUser => tr("This profile plays from {name}, a plugin with an update for this version of nori in Settings › Plugins.").replace("{name}", &isolate(name)),
        W::TurnOn => tr("This profile plays from {name}, a plugin that’s off.").replace("{name}", &isolate(name)),
        W::PluginsOn => tr("This profile plays from {name}, a plugin, and plugins are off.").replace("{name}", &isolate(name)),
        W::NoPlugins => tr("This profile plays from {name}, a plugin, which can’t run here.").replace("{name}", &isolate(name)),
    }
}

pub fn continue_as_guest() -> &'static str {
    tr("Continue as guest")
}

/// The button that adds a provider and opens its sign-in; the title of its sign-in window.
pub fn provider_sign_in(name: &str) -> String {
    tr("Sign in to {name}").replace("{name}", &isolate(name))
}

/// Asks before stopping `unfinished` downloads, and what that does.
pub fn stop_all(unfinished: u32) -> (&'static str, String) {
    let note = tr_plural(
        "stop_all_text",
        unfinished as u64,
        "%d song that has not finished downloading leaves the queue. Songs already downloaded stay.",
        "%d songs that have not finished downloading leave the queue. Songs already downloaded stay.",
    );
    (tr("Stop all downloads?"), note)
}

/// Asks before downloading many or big songs: how many, what they take and the room for them.
pub fn download_ask(a: &nori_core::transfers::DownloadAsk) -> (String, String) {
    let title = tr_plural("download_ask_title", a.songs as u64, "Download %d song?", "Download %d songs?");
    let bytes = numbers::bytes(a.bytes as i64, POINT);
    let note = match a.free_bytes.map(|f| numbers::bytes(f as i64, POINT)) {
        None => tr("They take about {size}.").replace("{size}", &bytes),
        Some(free) if a.fits => tr("They take about {size}; this computer has {free} free.").replace("{size}", &bytes).replace("{free}", &free),
        Some(free) => tr("They take about {size}, more than the {free} free on this computer.").replace("{size}", &bytes).replace("{free}", &free),
    };
    (title, note)
}

/// Under a list cut short: "380 more".
pub fn downloads_more(n: u32) -> String {
    tr_plural("downloads_more", n as u64, "%d more", "%d more")
}

pub fn share_lasts_choice(l: nori_core::share::ShareLasts) -> &'static str {
    use nori_core::share::ShareLasts;
    match l {
        ShareLasts::Day => tr("A day"),
        ShareLasts::Week => tr("A week"),
        ShareLasts::Month => tr("A month"),
        ShareLasts::Year => tr("A year"),
    }
}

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

/// Asks before a plugin may connect to any website.
pub fn allow_any_host(name: &str) -> String {
    tr("Let {name} connect to any website?").replace("{name}", &isolate(name))
}

/// What connecting to any website lets a plugin do, under [`allow_any_host`].
pub fn any_host_reach() -> &'static str {
    tr("It can send what it sees to any site, not only those it names.")
}

pub fn allow_pipes(name: &str) -> String {
    tr("Let {name} talk to Discord on this computer?").replace("{name}", &isolate(name))
}

/// What talking to Discord lets a plugin do, under [`allow_pipes`].
pub fn pipes_reach() -> &'static str {
    tr("It sees your Discord name and sets your activity there.")
}

/// Asks before installing `name` at `version`.
pub fn install_version(name: &str, version: &str) -> String {
    message(tr("Install {name} {version}?"), &[("name", &isolate(name)), ("version", version)])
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
    format!("{} · {level}%", isolate(name))
}

pub fn update_to(version: &str) -> String {
    tr("Update to {version}").replace("{version}", version)
}

pub fn update_line(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

pub fn plugin_count(n: usize) -> String {
    Noun::Plugin.count(n as u64)
}

/// What a plugin is, from the extension points it fills and whether it overrides nori's values.
pub fn plugin_roles(client: Client, points: &[String], overrides: bool) -> String {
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
    let mut said = if is.is_empty() {
        String::new()
    } else {
        let template = match client {
            Client::Desktop => tr("It’s {value}."),
            Client::Terminal => tr("It's {value}."),
        };
        template.replace("{value}", &is.join(", "))
    };
    if overrides {
        said.push_str(if said.is_empty() { tr("It changes playback values.") } else { tr(" It changes playback values.") });
    }
    said
}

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
    if c.server {
        said.push(tr("Connects to your server.").into());
    }
    match c.any_host {
        Some(true) => said.push(tr("Connects to any website.").into()),
        Some(false) => said.push(tr("Asks to connect to any website.").into()),
        None => {}
    }
    if c.usb {
        said.push(tr("Reaches USB audio devices.").into());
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
        nori_plugins::Stopped::Incompatible => tr("This plugin is made for another version of nori."),
    }
}

/// Plugins updated on their own: each one's name and new version.
pub fn plugins_updated(updated: &[(String, String)]) -> String {
    let each: Vec<String> = updated.iter().map(|(name, to)| message(tr("{name} to {to}"), &[("name", &isolate(name)), ("to", to)])).collect();
    tr("Updated {value}").replace("{value}", &each.join(", "))
}

/// Plugins whose updates wait for the user, by name.
pub fn plugins_waiting(names: &[String]) -> String {
    tr("Updates waiting in Settings › Plugins: {value}").replace("{value}", &names.join(", "))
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

/// A kind's chip on the downloads page.
pub fn download_kind(kind: nori_core::library::DownloadKind) -> &'static str {
    use nori_core::library::DownloadKind;
    match kind {
        DownloadKind::Albums => tr("Albums"),
        DownloadKind::Artists => tr("Artists"),
        DownloadKind::Songs => tr("Songs"),
        DownloadKind::Playlists => tr("Playlists"),
    }
}

/// The server search failed and the offline answer stays, as Android says it.
pub fn search_fallback(reason: Option<&str>) -> String {
    match reason {
        Some(r) => tr("Server search failed: {r} — showing offline results").replace("{r}", r),
        None => tr("Server search failed — showing offline results").into(),
    }
}

/// Home's title.
pub fn listen_now() -> &'static str {
    tr("Listen now")
}

pub fn song_sort(sort: nori_core::browse::SongSort) -> &'static str {
    use nori_core::browse::SongSort;
    match sort {
        SongSort::Title => tr("Title"),
        SongSort::Artist => tr("Artist"),
        SongSort::Album => tr("Album"),
        SongSort::Year => tr("Year"),
        SongSort::Added => tr("Added"),
        SongSort::Recent => tr("Played"),
        SongSort::Plays => tr("Most played"),
        SongSort::Longest => tr("Longest"),
    }
}

pub fn artist_sort(sort: nori_core::browse::ArtistSort) -> &'static str {
    use nori_core::browse::ArtistSort;
    match sort {
        ArtistSort::ByName => tr("Name"),
        ArtistSort::Recent => tr("Played"),
        ArtistSort::Frequent => tr("Most played"),
        ArtistSort::Favorite => tr("Favorites"),
    }
}

pub fn playlist_sort(sort: nori_core::browse::PlaylistSort) -> &'static str {
    use nori_core::browse::PlaylistSort;
    match sort {
        PlaylistSort::ByName => tr("Name"),
        PlaylistSort::Recent => tr("Played"),
        PlaylistSort::Favorite => tr("Favorites"),
    }
}

/// One of a playlist's own songs' orders (`browse::playlist_songs_in_order`).
pub fn playlist_song_sort(sort: nori_core::browse::PlaylistSongSort) -> &'static str {
    use nori_core::browse::PlaylistSongSort;
    match sort {
        PlaylistSongSort::Custom => tr("Custom order"),
        PlaylistSongSort::Title => tr("Title"),
        PlaylistSongSort::Artist => tr("Artist"),
        PlaylistSongSort::Album => tr("Album"),
        PlaylistSongSort::Added => tr("Added"),
        PlaylistSongSort::Favorite => tr("Favorites"),
        PlaylistSongSort::Length => tr("Length"),
    }
}

/// The Library's All page's order, as its sort menu names it.
pub fn library_sort(sort: nori_core::browse::LibrarySort) -> &'static str {
    use nori_core::browse::LibrarySort;
    match sort {
        LibrarySort::Favorite => tr("Favorites"),
        LibrarySort::Recent => tr("Played"),
        LibrarySort::Frequent => tr("Most played"),
        LibrarySort::ByName => tr("Name"),
        LibrarySort::Random => tr("Random"),
    }
}

/// Whose plays the listening stats count.
pub fn stats_source(s: nori_core::browse::StatsSource) -> &'static str {
    match s {
        nori_core::browse::StatsSource::Device => tr("This device"),
        nori_core::browse::StatsSource::ServerAccount => tr("All devices"),
    }
}

/// How far back the listening stats count.
pub fn stats_period(p: nori_core::browse::StatsPeriod) -> &'static str {
    use nori_core::browse::StatsPeriod;
    match p {
        StatsPeriod::Week => tr("Week"),
        StatsPeriod::Month => tr("Month"),
        StatsPeriod::Year => tr("Year"),
        StatsPeriod::AllTime => tr("All time"),
    }
}

pub fn stats_duration(ms: i64, estimated: bool) -> String {
    if estimated && ms <= 0 {
        return String::new();
    }
    let seconds = ms.max(0) / 1000;
    let time = match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => tr("%ds").replace("%d", &seconds.to_string()),
        (0, m) => tr("%1$dm").replace("%1$d", &m.to_string()),
        (h, 0) => tr("%1$dh").replace("%1$d", &h.to_string()),
        (h, m) => tr("%1$dh %2$dm").replace("%1$d", &h.to_string()).replace("%2$d", &m.to_string()),
    };
    if estimated { format!("≈{time}") } else { time }
}

/// What the server account's figures are, or why they are missing or old.
pub fn stats_server_note(h: Option<nori_core::browse::ServerHistory>) -> &'static str {
    use nori_core::browse::ServerHistory;
    match h {
        Some(ServerHistory::Recent) => tr("Only recent account history is available. Time is estimated from known song lengths."),
        Some(ServerHistory::SignInRequired) => tr("Sign in to see listening history across devices."),
        Some(ServerHistory::Unsupported) => tr("This source doesn’t share listening history across devices."),
        Some(ServerHistory::Failed) => tr("Couldn’t load your account’s listening history."),
        Some(ServerHistory::Unreached) => tr("Your server didn’t answer. Showing the plays fetched before."),
        Some(ServerHistory::Unavailable) => tr("Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login."),
        Some(ServerHistory::Current) | None => tr("Navidrome counts plays since version 0.59. Time is estimated from known song lengths."),
    }
}

/// One of the albums' orders (`browse::album_sorts`).
pub fn album_sort(sort: nori_core::browse::AlbumSort) -> &'static str {
    use nori_core::browse::AlbumSort;
    match sort {
        AlbumSort::Starred => tr("Favorites"),
        AlbumSort::ByName => tr("Title"),
        AlbumSort::ByArtist | AlbumSort::ArtistRows => tr("Artist"),
        AlbumSort::ByYear => tr("Year"),
        AlbumSort::NewReleases => tr("New releases"),
        AlbumSort::Newest => tr("Added"),
        AlbumSort::Recent => tr("Played"),
        AlbumSort::Frequent => tr("Most played"),
        AlbumSort::Random => tr("Random"),
        AlbumSort::ByGenre => tr("Genres"),
    }
}

/// A decade by its first year: "1990s".
pub fn decade(start: u32) -> String {
    tr("%1$ds").replace("%1$d", &start.to_string())
}

/// Under an artist's name: "12 albums".
pub fn albums(n: u32) -> String {
    Noun::Album.count(n)
}

/// An artist's shelf of releases by kind.
pub fn release_shelf(g: &nori_core::pages::ReleaseGroup) -> String {
    use nori_core::pages::ReleaseKind;
    match g.kind {
        ReleaseKind::Album => tr("Albums").into(),
        ReleaseKind::Ep => tr("EPs").into(),
        ReleaseKind::Single => tr("Singles").into(),
        ReleaseKind::Live => tr("Live").into(),
        ReleaseKind::Compilation => tr("Compilations").into(),
        ReleaseKind::Soundtrack => tr("Soundtracks").into(),
        ReleaseKind::Remix => tr("Remixes").into(),
        ReleaseKind::Other => tr("Others").into(),
    }
}

/// What plays next in the queue: "8 songs · 32:10", the length only when known; nothing for no songs.
pub fn queue_next(songs: u32, seconds: u64) -> String {
    match (songs, seconds) {
        (0, _) => String::new(),
        (n, 0) => Noun::Song.count(n),
        (n, s) => songs_caption(n as usize, s),
    }
}

pub fn songs_caption(count: usize, seconds: u64) -> String {
    format!("{} · {}", Noun::Song.count(count as u64), numbers::clock(seconds as i64, false))
}

/// A folder's title: its name, or "Folder" for one the server did not name.
pub fn folder_title(name: &str) -> String {
    if name.trim().is_empty() { tr("Folder").into() } else { name.to_string() }
}

pub fn folder_caption(folders: usize, songs: usize, seconds: u64) -> String {
    let mut parts = Vec::new();
    if folders > 0 {
        parts.push(Noun::Folder.count(folders as u64));
    }
    if songs > 0 {
        parts.push(Noun::Song.count(songs as u64));
        if seconds > 0 {
            parts.push(numbers::clock(seconds as i64, false));
        }
    }
    parts.join(" · ")
}

/// "FLAC 24/96.0", "MP3 320 kbps".
pub fn quality(s: &Song) -> Option<String> {
    numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate)
}

/// Show live progress during a scan and the stored counts at other times.
pub fn offline_index((songs, albums, artists): (u32, u32, u32), progress: Option<nori_core::providers::local::SyncProgress>) -> String {
    if let Some(progress) = progress {
        return sync_line(progress);
    }
    message(tr("{value1} · {value2} · {value3} on this device"), &[
        ("value1", &Noun::Song.count(songs)), ("value2", &Noun::Album.count(albums)), ("value3", &Noun::Artist.count(artists)),
    ])
}

/// How far a sync of the library is: "Reading files: 21250 of 92925 (23%)" for a library of files,
/// "Updating the offline index: 12500 of 87431 songs (14%)" for a server's, "Updating the offline
/// index: 12500 songs" for one that can't say how many it has.
pub fn sync_line(p: nori_core::providers::local::SyncProgress) -> String {
    use nori_core::providers::local::SyncUnit;
    let (Some(of), Some(percent)) = (p.of, p.percent()) else {
        return match p.unit {
            SyncUnit::Files => tr("Reading files: {read}").replace("{read}", &p.read.to_string()),
            SyncUnit::Songs => tr("Updating the offline index: {songs}").replace("{songs}", &Noun::Song.count(p.read)),
        };
    };
    let template = match p.unit {
        SyncUnit::Files => tr("Reading files: {read} of {of} ({percent}%)"),
        SyncUnit::Songs => tr("Updating the offline index: {read} of {of} songs ({percent}%)"),
    };
    message(template, &[("read", &p.read.to_string()), ("of", &of.to_string()), ("percent", &percent.to_string())])
}

/// The song waits for the server, which playback keeps asking.
pub fn waiting_for_server() -> &'static str {
    tr("Waiting for the server…")
}

pub fn playback_error(kind: nori_core::model::PlaybackError) -> &'static str {
    use nori_core::model::PlaybackError as E;
    match kind {
        E::Output => tr("Could not play through the audio output. Check the device or choose another output."),
        E::Network => tr("Could not reach the music server. Check your connection."),
        E::Source => tr("Could not read the song from its source. Check that you still have access."),
        E::Audio => tr("The audio is unsupported or damaged."),
        E::MissingFile => tr("The song file is missing."),
        E::SignIn => tr("Sign in to play."),
        E::Blocked => tr("Blocked by the music service."),
        E::Other => tr("Playback failed. Try playing the song again."),
    }
}

/// A server or network failure in actionable words.
pub fn server_error(client: Client, e: &NetError) -> String {
    let said = match e {
        NetError::Transport { kind, detail } => match kind {
            FailureKind::Metered => tr("This server is set to Wi-Fi only"),
            FailureKind::UnknownHost => tr("Server not found. Check the address."),
            FailureKind::Connect => tr("Nothing is answering at that address. Is the port right, and is the server running?"),
            FailureKind::Timeout => tr("The server did not answer in time."),
            FailureKind::Tls if client == Client::Desktop => tr("The server's certificate was not accepted."),
            FailureKind::Tls => {
                tr("The server's certificate was not accepted. If it is self-signed, turn on \"Self-signed certificate\"; if it needs a client certificate, import one.")
            }
            FailureKind::Cleartext => tr("Cleartext HTTP was refused; use https://"),
            FailureKind::ProxyUnreachable => tr("The proxy is not answering. Check its address, and that it is running."),
            FailureKind::ProxyLogin => tr("The proxy did not accept the login. Check its user and password."),
            FailureKind::ProxyNoRoute => tr("The proxy could not reach the server. Check the server's address."),
            FailureKind::Io | FailureKind::NoRoute | FailureKind::Interrupted | FailureKind::Other => return detail.clone().unwrap_or_default(),
        },
        NetError::Http { status } => return tr("HTTP {status}").replace("{status}", &status.to_string()),
        NetError::Api { code: 40, .. } => tr("Wrong user name or password."),
        NetError::Api { code: 41, .. } => tr("This server does not support token authentication."),
        NetError::Api { code: 50, .. } => tr("This user is not allowed to do that."),
        NetError::PlaylistReadOnly => tr("This playlist is read-only for your account."),
        NetError::PlaylistChanged => tr("This playlist changed. Reopen it and try again."),
        NetError::LibraryUnconfirmed => tr("The device with the files didn’t confirm the change."),
        NetError::Parse { .. } => tr("That address answered, but not as expected. Check the URL (and any reverse-proxy path)."),
        NetError::Db { reason } => return tr("database: {reason}").replace("{reason}", reason),
        NetError::Api { reason, .. } | NetError::LocalScan { reason } => return reason.clone(),
    };
    said.into()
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

/// A line of a song's menu (menus.rs's `song_menu`).
pub fn song_action(a: &nori_core::menus::SongAction) -> String {
    use nori_core::menus::SongAction as A;
    match a {
        A::Favourite { on: true } => tr("Add to favorites").into(),
        A::Favourite { on: false } => tr("Remove from favorites").into(),
        A::PlayNext => tr("Play next").into(),
        A::PlayOriginal => tr("Play original").into(),
        A::AddToQueue => tr("Add to queue").into(),
        A::AddToPlaylist => tr("Add to playlist").into(),
        A::RemoveDownload => tr("Remove download").into(),
        A::StopDownload => tr("Stop download").into(),
        A::Download => tr("Download").into(),
        A::GoToAlbum { .. } => tr("Go to album").into(),
        A::GoToArtist { name, named: true, .. } => tr("Go to {name}").replace("{name}", &isolate(name)),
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

/// One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
pub fn sleep_choice(c: &nori_core::menus::SleepChoice) -> String {
    match c {
        c if c.end_of_track => tr("End of track").into(),
        c if c.songs > 0 => tr_plural("sleep_songs", c.songs as u64, "After 1 song", "After %d songs"),
        c if c.minutes > 0 => tr_plural("sleep_minutes", c.minutes as u64, "1 minute", "%d minutes"),
        _ => tr("Off").into(),
    }
}

/// A nori link opened to what this library does not hold.
pub fn shared_elsewhere(name: &str) -> String {
    tr("“{name}” isn’t in this library").replace("{name}", &isolate(name))
}

/// The same, its public link opened in the browser instead.
pub fn shared_in_browser(name: &str) -> String {
    tr("“{name}” isn’t in this library. Opened in the browser.").replace("{name}", &isolate(name))
}

/// Why a link gave no list to import (`Client::playlist_link_read`).
pub fn link_unread(read: &nori_core::m3u::LinkRead) -> &'static str {
    match read {
        nori_core::m3u::LinkRead::Unreadable => tr("Spotify doesn’t show this. A playlist may be private."),
        _ => tr("Not a Spotify playlist or album link"),
    }
}

/// An import list's name: a Spotify export's liked songs have none.
pub fn import_name(list: &nori_core::m3u::ImportList) -> String {
    list.name.clone().unwrap_or_else(|| tr("Liked Songs").into())
}

pub fn left_out() -> &'static str {
    tr("Left out")
}

/// What syncing an imported playlist changed: "3 added · 1 removed", or that nothing did.
pub fn synced(added: u32, removed: u32) -> String {
    let added = (added > 0).then(|| tr("{n} added").replace("{n}", &added.to_string()));
    let removed = (removed > 0).then(|| tr("{n} removed").replace("{n}", &removed.to_string()));
    match (added, removed) {
        (None, None) => tr("Already in sync").into(),
        (a, r) => a.into_iter().chain(r).collect::<Vec<_>>().join(" · "),
    }
}

pub fn sync_failed(e: &str) -> String {
    tr("The playlist could not be synced: {e}").replace("{e}", e)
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

pub fn playing_song(title: &str) -> String {
    tr("Playing {title}").replace("{title}", &isolate(title))
}

pub fn device_line(d: &nori_core::remote::RemoteDevice, detail: nori_core::places::PlaceDetail) -> String {
    use nori_core::remote::wire::Refusal;
    use nori_core::places::PlaceDetail;
    match detail {
        PlaceDetail::Playing => return playing_song(d.now.as_ref().map_or("", |e| &e.title)),
        PlaceDetail::Offline => return tr("Offline").into(),
        PlaceDetail::Refused => {}
        _ => return String::new(),
    }
    let note = match d.refused {
        Some(Refusal::Stale) => tr("The queue changed there. Try again."),
        Some(Refusal::NotAllowed) => tr("That device doesn’t allow this."),
        Some(Refusal::Unknown) => tr("That is no longer there."),
        Some(Refusal::TooMany) => tr("Too many songs waiting."),
        Some(Refusal::OtherSource) => tr("That device plays from another source."),
        Some(Refusal::DeviceFiles) => tr("Connect both devices to the same network"),
        Some(Refusal::JamNeedsUpdate) => tr("That device needs a newer nori for the jam."),
        Some(Refusal::JamStaysHere) => tr("A jam on your own network can’t move to another device."),
        Some(Refusal::HostsAJam) => tr("That device hosts another jam."),
        None => "",
    };
    note.into()
}

/// The player's strip while another device plays.
pub fn playing_on(device: &str) -> String {
    tr("Playing on {device}").replace("{device}", &isolate(device))
}

/// Guests in the jam, including those only watching.
pub fn jam_listening(n: usize) -> String {
    match n {
        0 => tr("No one yet").into(),
        n => tr("{n} joined").replace("{n}", &n.to_string()),
    }
}

/// The jam as the player's strip says it: "Jam · 2 joined".
pub fn jam_strip(n: usize) -> String {
    tr("Jam · {value}").replace("{value}", &jam_listening(n))
}

/// A guest's strip: "Jam · Desk · 2 joined".
pub fn jam_guest_strip(host: &str, listening: &str) -> String {
    message(tr("Jam · {host} · {value}"), &[("host", &isolate(host)), ("value", listening)])
}

pub fn jam_people(n: usize) -> String {
    tr_plural("jam_people", n as u64, "%1$d person", "%1$d people").replace("%1$d", &n.to_string())
}

pub fn jam_route(route: nori_core::remote::JamRoute) -> &'static str {
    use nori_core::remote::JamRoute;
    match route {
        JamRoute::Playlist => tr("Guests can use a shared playlist if sharing is enabled."),
        JamRoute::Track => tr("Guests can use individual song links if sharing is enabled."),
        JamRoute::Dedicated => tr("If sharing fails, guests can use the dedicated guest account."),
        JamRoute::Account => tr("Guests can use their own account on this server."),
        JamRoute::Device => tr("Guests on your network can stream from this device."),
        JamRoute::Plugin => tr("This plugin determines how guests listen."),
        JamRoute::Unknown => tr("nori checks for share links when a listener needs one."),
    }
}

/// The strip of a guest who is not in yet: whether it `waits` to be let in, or has yet to hear the host.
pub fn jam_outside(waits: bool) -> String {
    if waits { tr("Jam · {value}").replace("{value}", tr("Waiting for the host")) } else { tr("Jam").into() }
}

/// Beside a jam guest's song while it paused its own listening: play joins the jam again.
pub fn jam_paused_here() -> &'static str {
    tr("Paused here · Jam still playing")
}

pub fn jam_ended(host: Option<&str>) -> String {
    host.map_or(tr("The Jam ended").into(), |h| tr("{h} ended the Jam").replace("{h}", &isolate(h)))
}

/// Why a jam was not joined.
pub fn jam_join_failed(e: &nori_host::JoinError) -> String {
    match e {
        nori_host::JoinError::Own => tr("That’s your own Jam").into(),
        nori_host::JoinError::Ended => tr("This Jam has ended").into(),
        nori_host::JoinError::Failed(e) => jam_failed(e, false),
    }
}

/// Under a provider's song asked for: accepting it makes the server download it.
pub fn jam_downloads() -> &'static str {
    tr("Downloaded to your server if accepted")
}

/// Why a guest asking to listen along does not, if it does not.
pub fn jam_along(l: nori_core::remote::Listening) -> &'static str {
    use nori_core::remote::Listening;
    match l {
        Listening::Watching | Listening::Playing => "",
        Listening::HostOff => tr("The host turned off listening along"),
        Listening::Refused => tr("You can only listen on the host’s network"),
    }
}

/// A jam shown to people nearby, by its host's name: "Pixel's jam".
pub fn nearby_jam(host: &str) -> String {
    tr("{host}’s Jam").replace("{host}", &isolate(host))
}

pub fn jam_unsupported() -> &'static str {
    tr("This library can’t play for guests")
}

pub fn jam_failed(e: &nori_core::remote::JamError, hosting: bool) -> String {
    use nori_core::remote::JamError;
    let action = if hosting { tr("start") } else { tr("join") };
    let help = match e {
        JamError::NoSyncServer => return tr("To start a Jam, turn on “Use a sync server”.").into(),
        JamError::InvalidInvite => return tr("Not a Jam invite").into(),
        JamError::BrowserLan => tr("Use the nori app on the host’s local network.").into(),
        JamError::Local { reason } => tr("{value}. Check your local network and try again.").replace("{value}", reason.trim_end_matches('.')),
        JamError::Request { error } => match error {
            NetError::Transport { kind: FailureKind::Timeout, .. } => tr("The request timed out. Check the connection and try again.").into(),
            NetError::Transport { kind: FailureKind::Tls, .. } => tr("The server's certificate was not accepted. Check the server address and certificate.").into(),
            NetError::Transport { .. } if hosting => tr("Could not reach the server. Check your connection and server address.").into(),
            NetError::Transport { .. } => tr("Couldn’t reach the host").into(),
            NetError::Http { status: 401 | 403 } if hosting => tr("The server denied access. Check your server sign-in.").into(),
            NetError::Http { status: 401 | 403 } if !hosting => tr("The host refused the invite. Ask for a fresh link.").into(),
            NetError::Http { status: 404 } if !hosting => tr("Jam not found. Ask for a new link.").into(),
            NetError::Http { status } => tr("The request failed (HTTP {status}). Try again later.").replace("{status}", &status.to_string()),
            _ => tr("The request failed. Check the connection and try again.").into(),
        },
    };
    message(tr("Could not {action} the Jam. {help}"), &[("action", action), ("help", &help)])
}

/// Who knocks under Ask me first: "Ana wants to join".
pub fn jam_knocking(name: &str) -> String {
    tr("{name} wants to join").replace("{name}", &isolate(name))
}

/// Who waits for this computer to decide in its jam: someone at the door, or a song asked for.
pub fn jam_call(call: &nori_core::remote::JamCall) -> String {
    use nori_core::remote::JamCall;
    match call {
        JamCall::Knock { name, .. } => jam_knocking(name),
        JamCall::Song { name, title, .. } => message(tr("{name} asked for “{title}”"), &[("name", &isolate(name)), ("title", &isolate(title))]),
    }
}

/// The line under the jam's header ([`nori_core::remote::JamView::note`]).
pub fn jam_note(note: &nori_core::remote::JamNote) -> String {
    use nori_core::remote::{wire::Unreachable, JamNote};
    match note {
        JamNote::Waiting => tr("Waiting for the host to let you in").into(),
        JamNote::HostGone => tr("The host left. The Jam ends in 5 minutes.").into(),
        JamNote::Paused { host } => tr("Paused by {host}").replace("{host}", &isolate(host)),
        JamNote::RequestsOnly => tr("Guests can request songs, but not listen").into(),
        JamNote::Unreachable { why: Unreachable::HomeOnly } => tr("Guests can only listen on your home network").into(),
        JamNote::Unreachable { why: Unreachable::SharingOff } => tr("Turn on sharing in Navidrome so guests can listen").into(),
        JamNote::Unreachable { why: Unreachable::NoAnswer } => tr("Your server didn’t answer a guest").into(),
        JamNote::Unreachable { why: Unreachable::SameNetworkOnly } => tr("Guests can only listen on your network").into(),
        JamNote::Unreachable { why: Unreachable::NoPlugin } => tr("A guest needs this library’s plugin to listen").into(),
        JamNote::NeedsPlugin { plugin } => tr("Install {plugin} to listen from another network").replace("{plugin}", &isolate(plugin)),
    }
}

/// The dialog after the update that made devices pair: its title and why.
pub fn moved_notice() -> (&'static str, &'static str) {
    (tr("Pair your devices"), tr("Your devices now need to be paired once"))
}

pub fn link_copied() -> &'static str {
    tr("Link copied")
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

/// A song's album as the player names it: "Single" for one that has none but a release to open.
pub fn album<'a>(name: &'a str, id: Option<&str>) -> &'a str {
    if name.is_empty() && id.is_some() { tr("Single") } else { name }
}

/// The name shown for profiles without their own label.
pub fn provider_kind(kinds: &Kinds, kind: &ServerKind) -> String {
    match kind {
        ServerKind::Jellyfin => "Jellyfin".into(),
        ServerKind::Subsonic => "OpenSubsonic".into(),
        ServerKind::Plugin { id } => kinds.plugin_name(kind.clone(), language().into()).unwrap_or_else(|| id.clone()),
        ServerKind::Local => tr("Local files").into(),
        ServerKind::Group => tr("Group").into(),
    }
}

/// A paired device can supply the name of a plugin that isn't installed here.
pub fn provider_name(kinds: &Kinds, profile: &SavedServer) -> String {
    if let ServerKind::Plugin { id } = &profile.kind {
        return kinds.plugin_name(profile.kind.clone(), language().into())
            .or_else(|| nori_core::settings::plugin_called_ref(profile))
            .unwrap_or_else(|| id.clone());
    }
    provider_kind(kinds, &profile.kind)
}

pub fn server_called(profile: &SavedServer, kinds: &Kinds) -> String {
    let name = nori_core::settings::server_called_ref(profile);
    if name.is_empty() { provider_kind(kinds, &profile.kind) } else { name }
}

pub fn profile_label(profile: &SavedServer, kinds: &Kinds) -> String {
    let name = nori_core::settings::label(&profile.name, &profile.url);
    if name.is_empty() { provider_name(kinds, profile) } else { name }
}

pub fn member_label(members: &[&SavedServer], member: &SavedServer, kinds: &Kinds) -> String {
    let name = member_label_in(members.iter().copied(), member);
    if name.is_empty() { provider_name(kinds, member) } else { name }
}

/// What a group's members are called, in its order, one after another.
pub fn members_line(members: &[&SavedServer], kinds: &Kinds) -> String {
    members.iter().map(|m| member_label(members, m, kinds)).collect::<Vec<_>>().join(", ")
}

/// What a profile's icon is called on its picker: its provider's mark by the provider's name (`provider`), the
/// letter by the picture that stands in its place when the profile has one.
pub fn profile_icon_name(icon: nori_core::settings::ProfileIcon, provider: &str, picture: bool, letter: Option<&str>) -> String {
    use nori_core::settings::ProfileIcon;
    match icon {
        ProfileIcon::Picture => tr("Your picture"),
        ProfileIcon::Letter if picture => tr("Picture"),
        ProfileIcon::Letter => return match letter {
            Some(letter) => format!("{} · {}", tr("Letter"), isolate(letter)),
            None => tr("Letter").into(),
        },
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

/// A source is named as a member of the active group, including its host for duplicate accounts.
pub fn source_name(prefs: &StoredPrefs, kinds: &Kinds, source: Option<&str>) -> String {
    let Some(server) = prefs.source_profile(source) else { return String::new() };
    let name = member_label_in_group(&prefs.servers, prefs.active_server(), server);
    if name.is_empty() { provider_name(kinds, server) } else { name }
}

/// The thanks for the `n` months a monthly payment that just stopped paid for.
pub fn support_thanks_months(n: u32) -> String {
    tr_plural("support_thanks_months", n as u64, "Thank you for a month of support.", "Thank you for %d months of support.")
}

pub fn support_title() -> &'static str {
    tr("Support nori")
}

pub fn licence_line() -> &'static str {
    tr("AGPL-3.0 license · Copyright (c) 2026 norifm")
}

pub fn close() -> &'static str {
    tr("Close")
}

/// An Android string's value filled: its `%1$s` with `value`, its `%%` a percent sign.
pub fn android_form(template: &str, value: &str) -> String {
    template.replace("%1$s", value).replace("%%", "%")
}

/// The undo pill after a song is taken out of the queue.
/// Where the offered song stands in its queue, on Home's Continue card: "Artist · 3 of 12".
pub fn offer_place(artist: &str, at: usize, of: usize) -> String {
    message(tr("{artist} · {at} of {of}"), &[("artist", &isolate(artist)), ("at", &at.to_string()), ("of", &of.to_string())])
}

/// The song in flight of the batch's: "34 of 412".
pub fn done_of(position: i32, total: i32) -> String {
    message(tr("{value1} of {value2}"), &[("value1", &position.to_string()), ("value2", &total.to_string())])
}

/// `n` songs put in the queue: to play next, or at its end (Android's words).
pub fn queued(next: bool, n: u64) -> String {
    if next {
        tr_plural("queued_next", n, "%d song plays next", "%d songs play next")
    } else {
        tr_plural("queued_end", n, "%d song added to the queue", "%d songs added to the queue")
    }
}

pub fn download_failure(why: nori_core::transfers::DownloadFailure) -> String {
    use nori_core::transfers::DownloadFailure as E;
    match why {
        E::Authentication => tr("Sign in again"),
        E::Forbidden => tr("Access denied"),
        E::NotFound => tr("Song file missing"),
        E::Network => tr("Could not reach the server"),
        E::Timeout => tr("The server timed out"),
        E::Storage => tr("Could not save the file"),
        E::Http { status } => return tr("Server error (HTTP {status})").replace("{status}", &status.to_string()),
        E::Other => tr("Download failed"),
    }.into()
}

/// `n` songs being downloaded (Android's words).
pub fn downloading(n: u64) -> String {
    if n == 0 {
        return tr("No new songs to download.").into();
    }
    tr_plural("said_downloading", n, "Downloading %d song", "Downloading %d songs")
}

/// A parametric band's kind.
pub fn band_kind(kind: nori_core::EqKind) -> &'static str {
    use nori_core::EqKind as K;
    match kind {
        K::Peaking => tr("Peak"),
        K::LowShelf => tr("Low shelf"),
        K::HighShelf => tr("High shelf"),
        K::LowPass => tr("Low pass"),
        K::HighPass => tr("High pass"),
        K::BandPass => tr("Band pass"),
        K::Notch => tr("Notch"),
        K::AllPass => tr("All pass"),
        K::LowShelfSlope => tr("Low shelf (slope)"),
        K::HighShelfSlope => tr("High shelf (slope)"),
    }
}

/// A built-in equalizer curve's name.
pub fn preset(kind: PresetKind) -> &'static str {
    match kind {
        PresetKind::Flat => tr("Flat"),
        PresetKind::BassBoost => tr("Bass boost"),
        PresetKind::BassCut => tr("Bass cut"),
        PresetKind::TrebleBoost => tr("Treble boost"),
        PresetKind::TrebleCut => tr("Treble cut"),
        PresetKind::VocalBoost => tr("Vocal boost"),
        PresetKind::Loudness => tr("Loudness"),
        PresetKind::SmallSpeakers => tr("Small speakers"),
    }
}

/// Why nothing on the equalizer page reaches the sound.
pub fn eq_bypass(why: nori_core::settings::EqBypass) -> &'static str {
    match why {
        nori_core::settings::EqBypass::BitPerfect => tr("Bit-perfect USB output is active, so nothing here touches the audio."),
        nori_core::settings::EqBypass::Output => tr("EQ and effects are bypassed. Turn off bypass in Settings › Sound › Advanced."),
    }
}

pub fn your_devices() -> &'static str {
    tr("Your devices")
}

pub fn pair_a_device() -> &'static str {
    tr("Pair a device")
}

pub fn unpair_this_device() -> &'static str {
    tr("Unpair this device")
}

pub fn unpair() -> &'static str {
    tr("Unpair")
}

pub fn unpair_device(name: &str) -> String {
    tr("Unpair {name}?").replace("{name}", &isolate(name))
}

pub fn unpair_note() -> &'static str {
    tr("It keeps your sign-ins. If it’s lost, change your passwords.")
}

/// [`unpair_note`] with an auth key, which a lost device could still get in with.
pub fn unpair_note_auth_key() -> &'static str {
    tr("It keeps your sign-ins. If it’s lost, change the auth key, then your passwords.")
}

pub fn unpair_failed() -> &'static str {
    tr("Couldn’t unpair. Check your connection and update nori.")
}

pub fn devices_section() -> &'static str {
    tr("Devices")
}

pub fn sync_server_section() -> &'static str {
    tr("Sync server")
}

pub fn use_sync_server() -> &'static str {
    tr("Use a sync server")
}

pub fn sync_address() -> &'static str {
    tr("Sync server address")
}

pub fn server_nori() -> &'static str {
    tr("nori’s server")
}

pub fn server_nori_detail() -> &'static str {
    tr("End-to-end encrypted")
}

pub fn server_own() -> &'static str {
    tr("Your own server")
}

pub fn server_fixed() -> &'static str {
    tr("Unpair to use another server")
}

pub fn server_bad() -> &'static str {
    tr("Not a server address")
}

pub fn auth_key() -> &'static str {
    tr("Auth key")
}

pub fn auth_key_placeholder() -> &'static str {
    tr("If your server has one")
}

pub fn auth_key_wrong() -> &'static str {
    tr("Not a valid auth key")
}

pub fn keep_copy() -> &'static str {
    tr("Keep an encrypted copy")
}

pub fn keep_copy_detail() -> &'static str {
    tr("Only your devices can read it")
}

pub fn not_paired() -> &'static str {
    tr("Share profiles and control playback")
}

pub fn pairing_not_restored() -> &'static str {
    tr("Pairing wasn’t restored.")
}

pub fn sync_this_profile() -> &'static str {
    tr("Sync this profile")
}

pub fn merge() -> &'static str {
    tr("Merge")
}

pub fn keep_both() -> &'static str {
    tr("Keep both")
}

pub fn merge_groups(name: &str) -> String {
    tr("Merge device groups with %1$s?").replace("%1$s", &isolate(name))
}

pub fn merge_title() -> &'static str {
    tr("The same account?")
}

pub fn remove_there() -> &'static str {
    tr("Remove there")
}

pub fn keep_there() -> &'static str {
    tr("Keep there")
}

pub fn plugins_needed() -> &'static str {
    tr("Plugins your profiles need")
}

pub fn installed_from_file() -> &'static str {
    tr("Installed from a file on your other device")
}

/// A sign-in to another account than the one profile sync holds, `name`d when known.
pub fn other_account(name: Option<&str>) -> String {
    match name {
        Some(name) => tr("This profile syncs with %1$s. Sign in to that account.").replace("%1$s", &isolate(name)),
        None => tr("This profile syncs with another account. Sign in to that one.").into(),
    }
}

pub fn pair_reaching_server() -> &'static str {
    tr("Reaching the sync server…")
}

pub fn paired() -> &'static str {
    tr("Paired")
}

pub fn new_code() -> &'static str {
    tr("New code")
}

/// The device with the profiles asks before it gives them to `name`.
pub fn give_sign_ins(name: &str, profiles: u32) -> String {
    match profiles {
        // A device with no profile yet gives none: the question names only the device.
        0 => format!("{} · {}", pair_a_device(), isolate(name)),
        n => named_count(&tr_plural("sync_confirm_title", n.into(), "Give %1$s your sign-ins for %2$d profile?", "Give %1$s your sign-ins for %2$d profiles?"), name, n),
    }
}

/// The new device asks before it joins the devices of `name`, which took its code.
pub fn join_devices(name: &str) -> String {
    tr("Join %1$s’s devices?").replace("%1$s", &isolate(name))
}

/// This side said yes; `name` has yet to.
pub fn waiting_for(name: &str) -> String {
    tr("Waiting for %1$s to confirm…").replace("%1$s", &isolate(name))
}

/// The new device `name` leaves its group of `others` other devices.
pub fn leaves_group(name: &str, others: u32) -> String {
    named_count(&tr_plural("sync_confirm_leaves", others.into(), "%1$s will stop syncing with its %2$d other device.", "%1$s will stop syncing with its %2$d other devices."), name, others)
}

/// An Android plural's value filled: its `%2$d` with `n`, its `%1$s` with `name`.
fn named_count(template: &str, name: &str, n: u32) -> String {
    template.replace("%2$d", &n.to_string()).replace("%1$s", &isolate(name))
}

/// Why pairing stopped or refused a code; `showing` on the device that shows its code, whose code ran out.
pub fn pairing_refused(reason: &nori_core::sync::PairingRefused, showing: bool) -> String {
    use nori_core::sync::PairingRefused as R;
    match reason {
        R::NotACode => tr("This isn’t a nori pairing code.").into(),
        R::Newer => tr("Update nori to pair.").into(),
        R::MissingKey { name } => tr("Update nori on %1$s and reconnect it before merging.").replace("%1$s", &isolate(name)),
        R::MergeUnconfirmed => tr("Merge not confirmed. Check your devices before trying again.").into(),
        R::Older => tr("Update nori on the other device.").into(),
        R::Expired if showing => tr("This code expired.").into(),
        R::Expired => tr("This code expired. Make a new one.").into(),
        R::AlreadyPaired => tr("Already paired.").into(),
        R::Gone => tr("This code no longer works.").into(),
        R::Tampered => tr("That didn’t match. Still waiting.").into(),
        R::Spent => tr("This code was already used.").into(),
        R::Server { reason } => sync_refused(*reason),
        R::SyncOff => tr("To pair, turn on “Use a sync server”.").into(),
        R::NoDevice { server } => tr("Not found on %1$s. Use the same server on both.").replace("%1$s", server),
        R::WrongCode => tr("Wrong code. Try the new one.").into(),
    }
}

/// A local time of day for Unix ms `at`, with the local time's offset from UTC `offset_s`.
fn time_of_day(at: i64, offset_s: i64) -> String {
    let t = (at.div_euclid(1000) + offset_s).rem_euclid(86_400);
    format!("{:02}:{:02}", t / 3600, t % 3600 / 60)
}

/// What happened in the group, as a notice.
pub fn sync_notice(e: &nori_core::sync::SyncEvent) -> String {
    use nori_core::sync::SyncEvent as E;
    match e {
        E::NewDevice { name } => tr("New device paired: %1$s").replace("%1$s", &isolate(name)),
        E::DeviceLeft { name } => tr("%1$s stopped syncing with this computer.").replace("%1$s", &isolate(name)),
        E::Unpaired { name } => tr("%1$s unpaired this computer.").replace("%1$s", &isolate(name)),
        E::UpdateThis => tr("Update nori to keep syncing.").into(),
        E::UpdateOther { name } => tr("Update nori on %1$s to keep syncing.").replace("%1$s", &isolate(name)),
        E::Refused { reason } => sync_refused(*reason),
        E::Conflict { profile, kept, other, .. } => tr("“%1$s” was changed on %2$s and %3$s. Kept %3$s’s.").replace("%3$s", &isolate(kept)).replace("%2$s", &isolate(other)).replace("%1$s", &isolate(profile)),
        E::RemovedWhileChanged { profile, removed, changed, .. } => tr("“%1$s” was removed on %2$s while %3$s changed it.").replace("%3$s", &isolate(changed)).replace("%2$s", &isolate(removed)).replace("%1$s", &isolate(profile)),
        E::CertificateDropped { profile } => tr("“%1$s” moved to another server. Choose its certificate again.").replace("%1$s", &isolate(profile)),
        E::CopyTooLarge => tr("Your profiles are too large for the encrypted copy.").into(),
    }
}

/// Why the sync server refused, in one sentence.
pub fn sync_refused(r: nori_core::sync::Refusal) -> String {
    use nori_core::sync::Refusal as R;
    match r {
        R::Limit => tr("The sync server is busy."),
        R::DailyWall => tr("The sync server reached its daily limit."),
        R::Version => tr("Update nori to use this sync server."),
        R::WrongSecret => tr("Couldn’t save the encrypted copy."),
        R::Unavailable => tr("The sync server is down."),
        R::Invalid => tr("Sync failed. Restart nori."),
        R::AuthKey => tr("Check the sync server’s auth key."),
    }
    .into()
}

/// Where sync stands, in one line; nothing while it does not run.
pub fn sync_state(state: nori_core::sync::SyncState, offset_s: i64) -> String {
    use nori_core::sync::SyncState as S;
    match state {
        S::Idle => String::new(),
        S::Connecting => tr("Connecting").into(),
        S::Connected => tr("Connected").into(),
        S::Offline { .. } => tr("Offline").into(),
        S::Refused { refused: r, retry_ms } => format!("{} {}", sync_refused(r), tr("Trying again at %1$s.").replace("%1$s", &time_of_day(retry_ms, offset_s))),
        S::Stopped { refused: r } => sync_refused(r),
        S::Resting => tr("Paused in the background").into(),
    }
}

/// When another device of the group was last seen.
pub fn last_seen(d: &nori_core::sync::Seen, now_ms: i64) -> String {
    if d.online {
        return tr("Online").into();
    }
    let minutes = (now_ms - d.last_ms).max(0) as u64 / 60_000;
    match minutes {
        0 => tr("Seen just now").into(),
        m if m < 60 => tr_plural("sync_seen_minutes", m, "Seen %d minute ago", "Seen %d minutes ago"),
        m if m < 24 * 60 => tr_plural("sync_seen_hours", m / 60, "Seen %d hour ago", "Seen %d hours ago"),
        m if m < 48 * 60 => tr("Seen yesterday").into(),
        m => tr_plural("sync_seen_days", m / (24 * 60), "Seen %d day ago", "Seen %d days ago"),
    }
}

/// Settings' line to Your devices: whether this computer is paired, and with how many.
pub fn your_devices_count(paired: bool, others: usize) -> String {
    if !paired {
        return tr("Not paired").into();
    }
    tr_plural("sync_devices", others as u64 + 1, "%d device", "%d devices")
}

/// Asks before Sync this profile goes off on a profile that syncs.
pub fn stop_syncing(name: &str) -> (String, &'static str) {
    (tr("Stop syncing %1$s?").replace("%1$s", &isolate(name)), tr("Keep it on your other devices?"))
}

/// Asks which devices use another address given to a profile that syncs: the question, its line, then all
/// devices and this one only.
pub fn address_asked() -> (&'static str, &'static str, &'static str, &'static str) {
    (tr("Use this address on all devices?"), tr("Otherwise they keep their own."), tr("All devices"), tr("This device only"))
}
