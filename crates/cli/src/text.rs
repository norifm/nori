//! The terminal client's English: formatted times, sizes, decibels, counts, captions and messages.

use nori_core::lyrics_sources::LyricsOrigin;
use nori_core::numbers::{self, POINT};
use nori_core::profiles::CurveNotice;
use nori_core::providers::SignInResult;
use nori_core::settings::{BandMark, EqBypass, ServerKind};
use nori_core::transport::{FailureKind, NetError};
use nori_core::remote::wire::{DeviceKind, Refusal, Role};
use nori_core::remote::{KindWords, Listening, RemoteDevice};
use nori_core::{AlbumDetail, Playlist, PlaylistDetail, PresetKind, Song};

/// What the terminal says of a kind of profile (nori-core's providers): the only words a provider
/// needs here.
pub struct ProviderWords {
    /// What a profile of the kind is called without a name of its own.
    pub name: String,
    /// Under a profile that names no user.
    pub no_user: &'static str,
}

/// The words of `kind`; `plugin_name` is a plugin kind's name in its own words.
pub fn provider(kind: &ServerKind, plugin_name: Option<String>) -> ProviderWords {
    match kind {
        ServerKind::Subsonic => ProviderWords { name: "OpenSubsonic".into(), no_user: "API key" },
        ServerKind::Plugin { id } => ProviderWords { name: plugin_name.unwrap_or_else(|| id.clone()), no_user: "no account" },
        ServerKind::Local => ProviderWords { name: "Local files".into(), no_user: "on this computer" },
    }
}

/// The words of `kind`, a plugin's named in its own words.
pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    provider(kind, kinds.plugin_name(kind.clone(), "en".into()))
}

/// What a saved profile is called: its name or address, else its provider's name.
pub fn profile_label(sv: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::label(&sv.name, &sv.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_of(kinds, &sv.kind).name)
}

/// What the profile's source `source` is called (None: the profile's own).
pub fn source_name(prefs: &nori_core::settings::StoredPrefs, kinds: &nori_core::providers::Kinds, source: &Option<String>) -> String {
    nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), source.clone()).map(|sv| profile_label(&sv, kinds)).unwrap_or_default()
}

/// A row's tag for the profile's source `source` (None: the profile's own): its profile's letter.
pub fn source_tag(prefs: &nori_core::settings::StoredPrefs, kinds: &nori_core::providers::Kinds, source: &Option<String>) -> String {
    let letter = nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), source.clone()).map(|sv| {
        let label = profile_label(&sv, kinds);
        nori_core::settings::profile_letter(sv, label)
    });
    format!("‹{}›", letter.unwrap_or_default())
}

/// Why a playlist did not take some songs.
pub fn playlist_refused(name: &str, why: &nori_core::menus::PlaylistRefusal, source_name: impl Fn(&Option<String>) -> String) -> String {
    match why {
        nori_core::menus::PlaylistRefusal::OtherSource { source } => format!("{name} is on {}, so it takes only songs from there", source_name(source)),
    }
}

/// How a sign-in to a profile of the kind called `name` went.
pub fn sign_in(name: &str, r: &SignInResult) -> String {
    match r {
        SignInResult::SignedIn { name: user } => format!("Signed in to {name} as {user}"),
        SignInResult::NoSession => "That isn't a signed-in session".into(),
        SignInResult::Refused => format!("{name} didn't accept this sign-in"),
        SignInResult::Unreachable { reason } => format!("Couldn't reach {name} ({reason}); nothing changed"),
    }
}

pub const INSTALL_FROM_FILE: &str = "Install from a file";
pub const LOGIN_MISSING: &str = "Fill in what's asked first";

/// Why a profile was not added: the form's gap, or the refusal as worded when it came.
pub fn add_failure(f: &nori_core::providers::flow::AddFailure) -> &str {
    match f {
        nori_core::providers::flow::AddFailure::Missing => LOGIN_MISSING,
        nori_core::providers::flow::AddFailure::Refused { said } => said,
    }
}
/// Why the proxy's fields are not a proxy.
pub fn proxy_error(e: nori_core::proxy::ProxyError) -> &'static str {
    use nori_core::proxy::ProxyError;
    match e {
        ProxyError::NotSocks5 => "Only SOCKS5 proxies work here.",
        ProxyError::Host => "The proxy needs a host: a name or an IP address.",
        ProxyError::Port => "The proxy's port is a number from 1 to 65535.",
        ProxyError::Login => "The proxy's login goes in its user and password fields, and a password needs a user.",
    }
}
pub const LOGIN_KEYS: &str = "tab next field · enter connect · esc choose again";
pub const ADVANCED: &str = "Advanced settings";
pub const ADVANCED_KEYS: &str = "tab next · enter show or hide · esc choose again";
pub const PROXY: &str = "Proxy";
pub const PROXY_NONE: &str = "none";
pub const PROXY_HINT: &str = "host:port";
pub const PROXY_LINE_KEYS: &str = "tab next · enter set the proxy · esc choose again";

/// A login field's name on its line.
pub fn login_label(what: nori_core::providers::FormField) -> &'static str {
    use nori_core::providers::FormField::*;
    match what {
        Name => "Name (optional)",
        Address => "Server address",
        User => "User",
        Password => "Password",
        SecondAddress => "Second address",
        ApiKey => "API key",
        Headers => "HTTP headers",
        LegacyAuth => "Legacy auth",
        SelfSigned => "Accept self-signed",
        WifiOnly => "Wi-Fi only",
        ClientCert => "Client certificate",
        Proxy => PROXY,
        Folders => "Music folders",
    }
}

/// What a login field's name doesn't say, shown while it has the keys.
pub fn login_hint(what: nori_core::providers::FormField) -> &'static str {
    use nori_core::providers::FormField::*;
    match what {
        SecondAddress => "Used when the first one does not answer, for example away from home",
        ApiKey => "Instead of a password (OpenSubsonic)",
        Headers => "One per line, Name: value: for reverse proxies, basic auth, Cloudflare Access",
        LegacyAuth => "For old servers without token auth",
        SelfSigned => "Only for your own server",
        WifiOnly => "Never over mobile data",
        Name | Address | User | Password | ClientCert | Proxy | Folders => "",
    }
}

/// The keys of a login field's line.
pub fn login_keys(what: nori_core::providers::FormField) -> &'static str {
    use crate::app::LoginOption;
    match (crate::app::login_option(what), what) {
        (LoginOption::Text { .. }, _) => LOGIN_KEYS,
        (LoginOption::Lines, _) => "tab next field · enter new line · esc choose again",
        (LoginOption::Switch, _) => "tab next · enter or space switch · esc choose again",
        (LoginOption::Entry, nori_core::providers::FormField::Proxy) => PROXY_LINE_KEYS,
        (LoginOption::Entry, _) => "tab next · enter set the certificate · esc choose again",
    }
}

/// A client certificate set, on its line.
pub const CERT_SET: &str = "imported";

/// Why the certificate's popup did not take what was typed.
pub fn cert_wrong(e: crate::app::CertWrong) -> &'static str {
    use nori_core::cert::CertError;
    match e {
        crate::app::CertWrong::NoFile => "Type the path of a .p12 file.",
        crate::app::CertWrong::Refused(CertError::WriteFile) => "Could not save the client certificate. Check free space and try again.",
        crate::app::CertWrong::Refused(CertError::ReadFile) => "Could not read the certificate file. Check that you can open it.",
        crate::app::CertWrong::Refused(CertError::ReadIdentity) => "Could not read the saved client certificate. Import it again.",
        crate::app::CertWrong::Refused(CertError::Password) => "The password doesn't open this certificate.",
        crate::app::CertWrong::Refused(CertError::NotPkcs12) => "This isn't a .p12 certificate with its key.",
        crate::app::CertWrong::Refused(CertError::Unsupported) => "This certificate is encrypted in a way nori doesn't read.",
    }
}
pub const PROXY_KEYS: &str = "tab next field · enter save · esc cancel";
pub const PROXY_KEYS_SET: &str = "tab next field · enter save · esc cancel · ctrl+d remove";
pub const PROVIDER_CHOOSE: &str = "Choose a provider";
pub const CONTINUE_AS_GUEST: &str = "Continue as guest";
pub const ACCOUNT_KEYS: &str = "enter sign in · g continue as guest · esc choose again";
/// The button that adds a provider and opens its sign-in.
pub fn provider_sign_in(name: &str) -> String {
    format!("Sign in to {name}")
}
pub const PROVIDER_SUBSONIC_ABOUT: &str = "Navidrome and other servers";
pub const PROVIDER_LOCAL_ABOUT: &str = "Music in folders on this computer";

/// What a row offering nori's own `kind` says under its name; a plugin's says nothing there.
pub fn provider_about(kind: &ServerKind) -> Option<&'static str> {
    match kind {
        ServerKind::Subsonic => Some(PROVIDER_SUBSONIC_ABOUT),
        ServerKind::Local => Some(PROVIDER_LOCAL_ABOUT),
        ServerKind::Plugin { .. } => None,
    }
}
pub const WELCOME_TITLE: &str = "Welcome to nori";
pub const WELCOME_WHERE: &str = "Where's your music?";
pub const WELCOME_KEYS: &str = "↑ ↓ choose · enter pick · c continue · r restore · q quit";
pub const WELCOME_SIGN_IN: &str = "Sign in";
pub const WELCOME_CONNECT: &str = "Connect";
pub const WELCOME_SIGN_IN_KEYS: &str = "↑ ↓ choose · enter connect · c continue · esc back";
pub const INSTALLING: &str = "Installing…";

/// The plugins picked on the welcome that would not install, by name.
pub fn welcome_refused(names: &[String]) -> String {
    format!("Couldn't install {}", names.join(", "))
}
pub const SETUP_BACK: &str = "Back";
pub const SETUP_SKIP: &str = "Skip";
pub const SETUP_CONTINUE: &str = "Continue";
/// The albums the AutoMix preview plays (the core's `setup_covers` are their sleeves).
pub const SETUP_ALBUMS: [&str; 4] = ["The Miseducation of Lauryn Hill", "1992 Deluxe", "channel ORANGE", "CASIOPEA"];
pub const SETUP_START: &str = "Start listening";

/// A first-run page's title.
pub fn setup_step(step: nori_core::setup::SetupStep) -> &'static str {
    use nori_core::setup::SetupStep as S;
    match step {
        S::Listening => "Between songs",
        S::Data => "On mobile data",
        S::Look => "Make it yours",
    }
}

/// An answer's name and what it does.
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

/// A first-run page's keys: the look's move and pick, a question's pick, continue and skip; back where
/// there is a page before.
pub fn setup_keys(look: bool, back: bool) -> String {
    let mut keys = vec![if look { "↑ ↓ ← → move · enter pick" } else { "↑ ↓ choose · enter pick · c continue · s skip" }];
    if back {
        keys.push("esc back");
    }
    keys.join(" · ")
}
pub const PROVIDER_SAVED_KEYS: &str = "↑ ↓ choose · enter open · tab saved profiles · p plugins · esc back · q quit";
pub const PLUGINS: &str = "Plugins";
pub const FROM_A_PLUGIN: &str = "From a plugin";
pub const PLUGIN_PATH: &str = "A .noriplugin file or a plugin folder";
pub const NO_PLUGINS: &str = "No plugins installed.";
pub const SECRET_SET: &str = "Set";
/// The device a speaker is reached through.
pub fn through(device: &str) -> String {
    format!("through {device}")
}

pub const PLUGIN_INSTALLED: &str = "Plugin installed";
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
pub const GET_PLUGINS: &str = "Get plugins";
pub const SEARCH_PLUGINS: &str = "Search plugins";
pub const ALL: &str = "All";
pub const OFFERED: &str = "Offered";
pub const NONE_FOUND: &str = "No plugins found";
pub const UPDATES: &str = "Updates";
pub const INSTALLED_LIST: &str = "Installed";
pub const SHOW: &str = "Show";

/// A category of plugins, as its page is called.
pub fn category(c: nori_plugins::Category) -> &'static str {
    match c {
        nori_plugins::Category::Service => "Services",
        nori_plugins::Category::Device => "Devices",
        nori_plugins::Category::Playback => "Playback",
        nori_plugins::Category::Other => "More",
    }
}
pub const ABOUT: &str = "About";
pub const SIMILAR_ARTISTS: &str = "Similar artists";
pub const LESS: &str = "Less";
/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";
pub const PLUGIN_MAY: &str = "What it may do";
pub const PLUGIN_ON: &str = "On";
pub const RESTART: &str = "Restart";

/// Why safe mode keeps a plugin from running.
pub fn plugin_stopped(stopped: nori_plugins::Stopped) -> &'static str {
    match stopped {
        nori_plugins::Stopped::Crashed => "Off: nori stopped while it ran",
        nori_plugins::Stopped::ThisStart => "Off until nori starts again",
    }
}
pub const FROM_A_FILE: &str = "From a file";
pub const MOVE_UP: &str = "Move up";
pub const MOVE_DOWN: &str = "Move down";
pub const LOOK_AGAIN: &str = "Look again";
pub const LOOKING: &str = "Looking…";
pub const INSTALL: &str = "Install";
pub const UPDATE: &str = "Update";
pub const INSTALLED: &str = "Installed";
pub const REPOS: &str = "Repos";
pub const KEEP_VERSION: &str = "Keep this version";
pub const VERSIONS: &str = "Versions";
pub const SOURCE: &str = "Source";

/// Plugins updated on their own: each one's name and new version.
pub fn update_to(version: &str) -> String {
    format!("Update to {version}")
}

pub fn update_line(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

pub fn plugin_count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "plugin" } else { "plugins" })
}

/// `text` in lines of at most `width` columns, broken between words; a word wider stays whole. Its own
/// line breaks stay. No width, no wrapping.
pub fn wrapped(text: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    if width == 0 {
        return text.lines().map(str::to_string).collect();
    }
    let mut out = Vec::new();
    for given in text.lines() {
        let mut line = String::new();
        for word in given.split_whitespace() {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

pub fn plugins_updated(updated: &[(String, String)]) -> String {
    let each: Vec<String> = updated.iter().map(|(name, to)| format!("{name} to {to}")).collect();
    format!("Updated {}", each.join(", "))
}
pub const BACK_UP: &str = "Back up";
pub const BACK_UP_DETAIL: &str = "Settings, sound profiles and plugins, server passwords included, locked with a password.";
pub const RESTORE: &str = "Restore a backup";
pub const RESTORE_DETAIL: &str = "Its settings replace these. Your profiles stay.";
pub const BACKUP_SAVED: &str = "Backup saved";
pub const BACKUP_PASSWORD: &str = "The backup's password";

// About's license, as Android's.
pub const FREE_SOFTWARE: &str = "nori is free software";
pub const LICENCE_LINE: &str = "AGPL-3.0 license · Copyright (c) 2026 norifm";
// About's credits, by what they are part of.
pub const CORE_CREDITS: &str = "The core";
pub const TERMINAL_CREDITS: &str = "The terminal client";
pub const DATA_CREDITS: &str = "Data";

// The Support page.
pub const SUPPORT_TITLE: &str = "Support nori";
pub const SUPPORT_LINE: &str = "nori is and always will be free.";
pub const SUPPORT_AMOUNT: &str = "Amount";
pub const SUPPORT_OTHER: &str = "Other";
pub const SUPPORT_EVERY_MONTH: &str = "Every month";
pub const SUPPORT_CURRENCY: &str = "Currency";
pub const SUPPORT_MONTHLY: &str = "Monthly support";
pub const SUPPORT_CARD: &str = "Card and receipts";
pub const SUPPORT_STOP: &str = "Stop";
pub const SUPPORT_KEEP: &str = "Keep going";
pub const SUPPORT_THANKS: &str = "Thank you";
pub const SUPPORT_IN_BROWSER: &str = "Finish in your browser, or open this link:";
pub const SUPPORT_OTHER_CURRENCY: &str = "Your monthly support is in another currency";

/// The Give button: what `choice` comes to, or that nothing payable is chosen.
pub fn support_give(choice: &nori_core::support::SupportChoice) -> String {
    match choice.amount {
        None => "Choose an amount".into(),
        Some(a) if choice.cadence == nori_core::support::Cadence::Monthly => format!("Give {} a month", nori_host::support::money(a, &choice.currency)),
        Some(a) => format!("Give {}", nori_host::support::money(a, &choice.currency)),
    }
}

/// What is typed for Other says of itself once it is past a limit.
pub fn support_limit(choice: &nori_core::support::SupportChoice) -> Option<String> {
    use nori_core::support::TypedAmount;
    match choice.typed? {
        TypedAmount::TooLittle { least } => Some(format!("At least {}", nori_host::support::money(least, &choice.currency))),
        TypedAmount::TooMuch { most } => Some(format!("At most {}", nori_host::support::money(most, &choice.currency))),
        _ => None,
    }
}

/// What a monthly payment is doing: on, or ending on a day (Unix seconds `ends`).
pub fn support_monthly(ends: Option<i64>) -> String {
    match ends {
        Some(e) => format!("Ends {}", nori_host::support::day(e)),
        None => "On".into(),
    }
}

/// The thanks for the `n` months a monthly payment that just stopped paid for.
pub fn support_thanks_months(n: u32) -> String {
    if n == 1 { "Thank you for a month of support.".into() } else { format!("Thank you for {n} months of support.") }
}

/// Why the support service could not be reached or refused.
pub fn support_failed(e: &nori_core::transport::NetError) -> String {
    match e {
        nori_core::transport::NetError::Http { status: 409 } => SUPPORT_OTHER_CURRENCY.into(),
        e => format!("The support service didn't answer ({e})"),
    }
}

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

pub const ADD_REPO: &str = "Add repo";
pub const REPO_HINT: &str = "user/repo or https://…/index.json";
pub const RENAME_REPO: &str = "Rename repo";
pub const TRUST_REPO: &str = "This repo isn't nori's. Its plugins can do what their pages say; add it only if you trust it.";

/// A question's keys: enter does `yes`.
pub fn confirm_keys(yes: &str) -> String {
    format!("enter {} · esc cancel", yes.to_lowercase())
}

pub const REMOVE: &str = "Remove";

/// Asks before removing plugin `name`.
pub fn remove_plugin(name: &str) -> String {
    format!("Remove {name}?")
}
pub const REMOVE_PLUGIN_NOTE: &str = "Its settings go with it.";

/// Asks before removing `n` downloads, and what that does.
pub fn remove_downloads(n: usize) -> (String, &'static str) {
    if n == 1 { ("Remove the download?".into(), "It no longer plays offline.") } else { (format!("Remove {n} downloads?"), "They no longer play offline.") }
}

/// Asks before installing `name` at `version`.
pub fn install_version(name: &str, version: &str) -> String {
    format!("Install {name} {version}?")
}

/// A line plugin `name` adds to a song's info, with where its link goes.
pub fn info_line(name: &str, l: &nori_plugins::InfoLine) -> String {
    match &l.link {
        Some(url) => format!("{name} · {} · {url}", l.words),
        None => format!("{name} · {}", l.words),
    }
}

/// Where a plugin to install comes from: the repo at `url` among `repos`, which will update it.
pub fn from_repo(url: &str, repos: &[nori_plugins::Repo]) -> String {
    match nori_plugins::repo_called(url.into(), repos.to_vec()) {
        Some(name) => format!("From {name}, which keeps it up to date."),
        None => "From nori's own repo, which keeps it up to date.".into(),
    }
}
pub const INSTALLED_ON: &str = "It turns on once installed.";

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
    let mut said = match is.len() {
        0 => String::new(),
        _ => format!("It's {}.", is.join(", ")),
    };
    if overrides {
        said.push_str(if said.is_empty() { "It changes playback values." } else { " It changes playback values." });
    }
    said
}

/// What a plugin may reach and do: the hosts it sends to, nori's values it changes, the session, what
/// wakes it or nori for it, and the room it takes.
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

pub const OFFICIAL_REPO: &str = "nori's own";

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| OFFICIAL_REPO.into())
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
pub const NOT_SET: &str = "Not set";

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

pub const ALL_PLUGINS: &str = "All plugins";
pub const UNSIGNED: &str = "Unsigned";

/// Why plugins are off at this start: the `names` of those nori stopped in, or none for a start that
/// didn't finish.
pub fn plugins_safe(safe: &nori_plugins::SafeStart, names: &[String]) -> String {
    match safe {
        nori_plugins::SafeStart::Crashed { .. } => format!("nori stopped while {} was running. It's off now.", names.join(", ")),
        nori_plugins::SafeStart::AllOff => "nori didn't finish starting last time. Plugins are off until it starts again.".into(),
    }
}

/// A plugin's level with `decimals` digits, its unit after it.
pub fn level(v: f64, decimals: u8, unit: Option<&str>) -> String {
    let places = decimals as usize;
    match unit {
        Some(u) => format!("{v:.places$} {u}"),
        None => format!("{v:.places$}"),
    }
}

/// A plugin's status row's value.
pub fn plugin_value(v: &nori_plugins::Value, r: &nori_plugins::PluginRow) -> String {
    use nori_plugins::Value;
    match v {
        Value::Switch(on) => on_off(*on).into(),
        Value::Choice(i) => r.options.get(*i as usize).cloned().unwrap_or_default(),
        Value::Flags(f) => format!("{f:#x}"),
        Value::Level(l) => level(*l, r.decimals, r.unit.as_deref()),
        Value::Text(t) => t.clone(),
    }
}

/// One shelf of a feed: its title and what it holds.
pub fn feed_shelf(f: &nori_core::FeedShelf) -> String {
    let mut parts = Vec::new();
    for (n, one, many) in [(f.songs.len(), "song", "songs"), (f.albums.len(), "album", "albums"), (f.playlists.len(), "playlist", "playlists"), (f.artists.len(), "artist", "artists")] {
        if n > 0 {
            parts.push(count(n as u64, one, many));
        }
    }
    format!("{}: {}", f.title, parts.join(", "))
}

/// A Home shelf's title.
pub fn home_row(row: nori_core::settings::HomeRow) -> &'static str {
    use nori_core::settings::HomeRow;
    match row {
        HomeRow::Recent => "Recently played",
        HomeRow::Newest => "Recently added",
        HomeRow::Frequent => "Most played albums",
        HomeRow::Starred => "Favorite albums",
        HomeRow::Random => "Random",
        HomeRow::Playlists => "Playlists",
        HomeRow::Pinned => "Favorite playlists",
        HomeRow::TopSongs => "Most played songs",
    }
}

/// The repeat mode `mode` as said when it is chosen.
pub fn repeat(mode: u8) -> &'static str {
    match mode {
        nori_core::rules::REPEAT_ONE => "Repeat one",
        nori_core::rules::REPEAT_ALL => "Repeat all",
        _ => "Repeat off",
    }
}

/// A playback position or length in ms: "3:07".
pub fn clock(ms: i64) -> String {
    numbers::clock(ms / 1000, false)
}

pub const RENAME_PROFILE: &str = "Rename profile";

pub fn scrobbler(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => "ListenBrainz",
        nori_core::settings::ScrobblerKind::LibreFm => "Libre.fm",
        nori_core::settings::ScrobblerKind::LastFm => "Last.fm",
    }
}

/// A scrobbling account: its service, and who, where not the kind's own service.
pub fn scrobbler_name(a: &nori_core::settings::SavedScrobbler) -> String {
    [scrobbler(a.kind).to_string(), a.user.clone(), nori_core::settings::label("", &a.url)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// The profile's server's line, first in its scrobbling list: picking it switches it.
pub fn scrobbler_itself_line(name: &str, on: bool) -> String {
    format!("{name} · built in · {}", if on { "on" } else { "off" })
}

/// A scrobbling account's line in its profile's list: picking it switches it.
pub fn scrobbler_line(a: &nori_core::settings::SavedScrobbler) -> String {
    format!("{} · {}", scrobbler_name(a), if a.on { "on" } else { "off" })
}

/// What field `field` of a `kind` account being added asks.
fn scrobbler_prompt(kind: nori_core::settings::ScrobblerKind, field: nori_core::scrobblers::ScrobblerField) -> &'static str {
    use nori_core::scrobblers::ScrobblerField;
    use nori_core::settings::ScrobblerKind;
    match (field, kind) {
        (ScrobblerField::Token, _) => "ListenBrainz user token (from listenbrainz.org/settings)",
        (ScrobblerField::ApiKey, _) => "Last.fm API key (from last.fm/api/account/create)",
        (ScrobblerField::Secret, _) => "Shared secret",
        (ScrobblerField::User, _) => "User",
        (ScrobblerField::Password, _) => "Password (signs in once; only the session is kept)",
        (ScrobblerField::Address, ScrobblerKind::LibreFm) => "Address (enter for Libre.fm; another GNU FM server: its API address)",
        (ScrobblerField::Address, _) => "Address (enter for ListenBrainz; Maloja, Koito: their ListenBrainz API address)",
    }
}

/// What a `kind` account costs, where it does.
fn scrobbler_cost(kind: nori_core::settings::ScrobblerKind) -> Option<&'static str> {
    (kind == nori_core::settings::ScrobblerKind::LastFm).then_some("needs Last.fm Pro")
}

/// The kinds of account `profile` can add, to pick from.
pub fn scrobbler_kinds(profile: String) -> crate::app::Overlay {
    let options = nori_core::scrobblers::scrobbler_kinds()
        .into_iter()
        .map(|k| ([Some(scrobbler(k)), scrobbler_cost(k)].into_iter().flatten().collect::<Vec<_>>().join(" · "), k.id().to_string()))
        .collect();
    crate::app::Overlay::Picker { title: "Add a scrobbler".into(), options, sel: Default::default(), target: crate::app::Target::ScrobblerKind(profile) }
}

/// The prompt for field `step` of the account being added to `profile`.
pub fn scrobbler_field(profile: String, form: Box<nori_core::scrobblers::ScrobblerForm>, step: usize) -> crate::app::Overlay {
    use nori_core::scrobblers::ScrobblerField;
    let field = nori_core::scrobblers::scrobbler_fields(form.kind)[step].field;
    let secret = matches!(field, ScrobblerField::Token | ScrobblerField::Secret | ScrobblerField::Password);
    let title = scrobbler_prompt(form.kind, field).into();
    crate::app::Overlay::Input { title, text: String::new(), secret, target: crate::app::Target::ScrobblerField { profile, form, step } }
}

/// The page to allow nori on for a `kind` account, then Done runs `cmd`, which signs in.
pub fn scrobbler_allow(kind: nori_core::settings::ScrobblerKind, page: &str, cmd: Box<crate::app::Cmd>) -> crate::app::Overlay {
    let lines = vec![format!("Allow nori on {} in your browser, then press enter.", scrobbler(kind))];
    crate::app::Overlay::Confirm { title: format!("Sign in on {}", scrobbler(kind)), lines, yes: "Done".into(), cmd, link: Some(page.into()) }
}

/// Why a scrobbling service gave no page to allow nori on.
pub fn scrobbler_refused(e: &NetError) -> &'static str {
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
        _ => scrobbler_refused(e),
    }
}

/// A scrobbling account added, or why it wasn't.
pub fn scrobbler_added(r: &Result<nori_core::settings::SavedScrobbler, NetError>) -> String {
    match r {
        Ok(a) => format!("{} added", scrobbler_name(a)),
        Err(e) => scrobbler_refused(e).into(),
    }
}

/// What the settings call those an account may act as.
pub fn identities_title(kind: nori_core::providers::IdentityKind) -> &'static str {
    match kind {
        nori_core::providers::IdentityKind::Channel => "Channel",
    }
}

/// One the account may act as: its name, and what tells it apart.
pub fn identity_line(i: &nori_core::providers::Identity) -> String {
    match &i.detail {
        Some(d) if !d.is_empty() => format!("{} · {d}", i.name),
        _ => i.name.clone(),
    }
}

pub fn identity_failed(e: &str) -> String {
    format!("Could not switch: {e}")
}

/// What the downloads are doing, for the line along the bottom: what works on what, and what is left.
pub fn progress(p: &nori_core::transfers::Progress) -> (String, String) {
    use nori_core::transfers::{NoticeKind, Progress};
    let left = |s: i64| match s {
        ..0 => String::new(),
        0..60 => format!("{s} s left"),
        _ => format!("{} left", numbers::clock(s, false)),
    };
    match p {
        Progress::Fetching(n) => {
            let what = match n.kind {
                NoticeKind::Waiting => format!("Waiting for a network · {} of {}", n.position, n.total),
                NoticeKind::OneNamed => format!("Downloading “{}”", n.current),
                NoticeKind::One => "Downloading 1 song".into(),
                NoticeKind::Many if !n.label.is_empty() => format!("Downloading “{}” · {} of {}", n.label, n.position, n.total),
                NoticeKind::Many => format!("Downloading {} of {}", n.position, n.total),
            };
            (what, left(n.eta_s))
        }
        Progress::Processing { work: w, .. } => {
            let what = if w.lyrics > 0 {
                format!("Finding lyrics for {}", count(w.lyrics as u64, "song", "songs"))
            } else if w.analysing > 0 {
                format!("Analyzing {}", count(w.analysing as u64, "song", "songs"))
            } else {
                format!("Detecting beats for {}", count(w.beats as u64, "song", "songs"))
            };
            (what, left(w.eta_s))
        }
    }
}

/// "1 song", "12 songs".
pub fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A list's caption: "12 songs · 48:10".
/// Where what plays next comes from.
pub fn queue_from(album: &str) -> String {
    format!("From {album}")
}

pub fn songs_caption(count: u32, seconds: u64) -> String {
    format!("{} · {}", self::count(count as u64, "song", "songs"), numbers::clock(seconds as i64, false))
}

/// A record's format from one of its songs: "FLAC 24/96.0", "MP3 320 kbps".
pub fn quality(s: &Song) -> Option<String> {
    numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate)
}

/// An album page's caption: "2019 · 12 songs · 48:10 · FLAC 16/44.1 · explicit".
/// What an album's or a playlist's entry knew of its songs before the page is read: "2019 · 12 songs ·
/// 48:10", each part only when known.
pub fn known_caption(year: u32, songs: u32, seconds: u32) -> String {
    let mut parts = Vec::with_capacity(3);
    if year > 0 {
        parts.push(year.to_string());
    }
    if songs > 0 {
        parts.push(count(songs as u64, "song", "songs"));
    }
    if seconds > 0 {
        parts.push(numbers::clock(seconds as i64, false));
    }
    parts.join(" · ")
}

pub fn album_caption(d: &AlbumDetail) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if d.album.year > 0 {
        parts.push(d.album.year.to_string());
    }
    parts.push(count(d.songs.len() as u64, "song", "songs"));
    parts.push(numbers::clock(d.seconds as i64, false));
    if let Some(q) = d.songs.first().and_then(quality) {
        parts.push(q);
    }
    if d.album.explicit_status == nori_core::model::ExplicitStatus::Explicit {
        parts.push("explicit".into());
    }
    parts.join(" · ")
}

/// An artist page's caption: "14 releases · 162 songs", or its songs where it lists no albums.
pub fn artist_caption(d: &nori_core::ArtistDetail) -> String {
    let songs = d.release_songs.unwrap_or_default();
    let mut parts = Vec::with_capacity(2);
    if !d.albums.is_empty() {
        parts.push(count(d.albums.len() as u64, "release", "releases"));
    }
    if songs > 0 {
        parts.push(count(songs as u64, "song", "songs"));
    }
    if parts.is_empty() && !d.songs.is_empty() {
        parts.push(count(d.songs.len() as u64, "song", "songs"));
    }
    parts.join(" · ")
}

/// A playlist page's caption: "12 songs · 48:10", and "more on the way" while the rest of its songs come.
pub fn playlist_caption(d: &PlaylistDetail) -> String {
    let caption = songs_caption(d.songs.len() as u32, d.seconds);
    if d.filling { format!("{caption} · more on the way") } else { caption }
}

/// Beside a playlist's name: "12 songs", or its own line (a provider's, who made it) when not counted.
pub fn playlist_line(p: &Playlist) -> String {
    match &p.comment {
        Some(line) if p.song_count == 0 => line.clone(),
        _ => count(p.song_count as u64, "song", "songs"),
    }
}

/// Under an artist's name: "12 albums".
pub fn albums(n: u32) -> String {
    count(n as u64, "album", "albums")
}

/// How far the lyrics are nudged: "+0.5 s".
pub fn nudge(ms: i64) -> String {
    format!("{} s", numbers::nudge(ms, POINT))
}

/// A parametric band's kind.
pub fn band_kind(kind: nori_core::EqKind) -> &'static str {
    use nori_core::EqKind as K;
    match kind {
        K::Peaking => "Peak",
        K::LowShelf => "Low shelf",
        K::HighShelf => "High shelf",
        K::LowPass => "Low pass",
        K::HighPass => "High pass",
        K::BandPass => "Band pass",
        K::Notch => "Notch",
        K::AllPass => "All pass",
        K::LowShelfSlope => "Low shelf (slope)",
        K::HighShelfSlope => "High shelf (slope)",
    }
}

/// Which side a parametric band is heard on.
pub fn band_side(channel: nori_core::settings::BandChannel) -> &'static str {
    use nori_core::settings::BandChannel as C;
    match channel {
        C::Both => "both sides",
        C::Left => "left only",
        C::Right => "right only",
    }
}

/// The band chosen on the curve, in a line: "250  +6.5 dB", or a parametric band's kind, width and side.
pub fn band_line(p: &nori_core::settings::StoredPrefs, band: usize) -> String {
    use nori_core::EqKind as K;
    if p.eq_mode == nori_core::settings::EqMode::Graphic {
        let label = nori_core::dsp::graphic_bands(p.eq_graphic.len() as u32).get(band).map_or(0.0, |b| b.label_hz);
        return format!("{}  {} dB", numbers::iso_band(label, POINT), numbers::signed_db(p.eq_graphic.get(band).copied().unwrap_or(0.0), POINT));
    }
    let Some(b) = p.eq_bands.get(band) else { return String::new() };
    let width = if matches!(b.kind, K::LowShelfSlope | K::HighShelfSlope) { "slope" } else { "Q" };
    let gain = if b.kind.uses_gain() { format!("  {} dB", numbers::signed_db(b.gain_db, POINT)) } else { String::new() };
    format!("{}{gain}  ·  {}  ·  {width} {}  ·  {}", numbers::hz(b.freq, POINT), band_kind(b.kind), numbers::fixed(b.q as f64, 2, false, POINT), band_side(b.channel))
}

/// What the curve's keys and clicks do, under it.
pub fn eq_curve_keys(graphic: bool) -> &'static str {
    if graphic {
        "↑ ↓ level · drag a point"
    } else {
        "↑ ↓ level · [ ] frequency · { } width · t kind · c side · d remove · click the curve to add"
    }
}

/// A band's label: its frequency and its mark ("1k L", "63 low shelf").
pub fn band(freq: f32, mark: BandMark) -> String {
    let mark = match mark {
        BandMark::None => "",
        BandMark::Left => " L",
        BandMark::Right => " R",
        BandMark::LowShelf => " low shelf",
        BandMark::HighShelf => " high shelf",
        BandMark::NoGain => " filter",
    };
    format!("{}{mark}", numbers::hz(freq, POINT))
}

/// "Pre-amp -3.5 dB (automatic)".
pub fn preamp(db: f32, automatic: bool) -> String {
    format!("{} dB{}", numbers::signed_db(db, POINT), if automatic { " (automatic)" } else { "" })
}

/// "center", "L 30%", "R 5%".
pub fn balance(balance: f32) -> String {
    if balance == 0.0 {
        return "center".into();
    }
    format!("{} {}%", if balance < 0.0 { "L" } else { "R" }, numbers::fixed((balance.abs() * 100.0) as f64, 0, false, POINT))
}

/// "-1.0 dB".
pub fn ceiling(db: f32) -> String {
    format!("{} dB", numbers::fixed(db as f64, 1, false, POINT))
}

/// Where lyrics came from, for the credit line: "your server", "LRCLIB"; a plugin by its name.
pub fn lyrics_origin(origin: &LyricsOrigin, plugin_name: &dyn Fn(&str) -> Option<String>) -> String {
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
        LyricsOrigin::Plugin { id } => return plugin_name(id).unwrap_or_else(|| id.clone()),
    };
    said.to_string()
}

/// The credit line for lyrics from a lyrics service: "LRCLIB", "LRCLIB · not timed".
pub fn lyrics_credit(origin: &LyricsOrigin, synced: bool, plugin_name: &dyn Fn(&str) -> Option<String>) -> String {
    let source = lyrics_origin(origin, plugin_name);
    if synced { source } else { format!("{source} · not timed") }
}

/// A built-in equalizer curve's name.
pub fn preset(kind: PresetKind) -> &'static str {
    match kind {
        PresetKind::Flat => "Flat",
        PresetKind::BassBoost => "Bass boost",
        PresetKind::BassCut => "Bass cut",
        PresetKind::TrebleBoost => "Treble boost",
        PresetKind::TrebleCut => "Treble cut",
        PresetKind::VocalBoost => "Vocal boost",
        PresetKind::Loudness => "Loudness",
        PresetKind::SmallSpeakers => "Small speakers",
    }
}

/// Why nothing on the equalizer screen reaches the sound.
pub fn eq_bypass(why: EqBypass) -> &'static str {
    match why {
        EqBypass::BitPerfect => "Bit-perfect USB output is active, so nothing here touches the audio.",
        EqBypass::Output => "No processing on this output: nothing here changes the sound. Turn it off in Settings, under Sound.",
    }
}

pub const ANALYZE: &str = "Analyze";

/// The question when downloaded songs are offered an analysis: its title, and its lines.
pub fn analysis_offer(o: &nori_core::automix::AnalysisOffer) -> (String, Vec<String>) {
    use nori_core::automix::AnalysisReason;
    let title = format!("Analyze {} downloaded {}?", o.songs, if o.songs == 1 { "song" } else { "songs" });
    let why = match o.reason {
        AnalysisReason::TurnedOn => "AutoMix mixes songs best once they are analyzed.",
        AnalysisReason::Changed => "AutoMix's analysis changed in this update.",
    };
    let cost = format!("It takes {} and uses a lot of battery, so it is best while charging.", about(o.minutes));
    (title, vec![why.into(), cost, "Otherwise each is analyzed when it plays.".into()])
}

/// "about 5 min", "about 1 h 20 min".
fn about(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("about {m} min"),
        (h, 0) => format!("about {h} h"),
        (h, m) => format!("about {h} h {m} min"),
    }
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

pub const LOADING_PLAYLISTS: &str = "Loading playlists…";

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

pub fn download_failure(why: nori_core::transfers::DownloadFailure) -> String {
    use nori_core::transfers::DownloadFailure as E;
    match why {
        E::Authentication => "Sign in again",
        E::Forbidden => "Access denied",
        E::NotFound => "Song file missing",
        E::Network => "Could not reach the server",
        E::Timeout => "The server timed out",
        E::Storage => "Could not save the file",
        E::Http { status } => return format!("Server error (HTTP {status})"),
        E::Other => "Download failed",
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

/// A server or network failure in actionable words.
pub fn net_error(e: &NetError) -> String {
    let said = match e {
        NetError::Transport { kind, .. } => match kind {
            FailureKind::Metered => "This server is set to Wi-Fi only",
            FailureKind::UnknownHost => "Server not found. Check the address.",
            FailureKind::Connect => "Nothing is answering at that address. Is the port right, and is the server running?",
            FailureKind::Timeout => "The server did not answer in time.",
            FailureKind::Tls => {
                "The server's certificate was not accepted. If it is self-signed, turn on \"Accept self-signed certificate\"; if it needs a client certificate, import one."
            }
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

/// A section of the search's results, and the chip of its kind.
pub fn search_title(t: crate::app::SearchTitle) -> &'static str {
    use nori_core::search::SearchKind;
    match t {
        crate::app::SearchTitle::Top => "Top result",
        crate::app::SearchTitle::Kind(SearchKind::Songs) => "Songs",
        crate::app::SearchTitle::Kind(SearchKind::Albums) => "Albums",
        crate::app::SearchTitle::Kind(SearchKind::Artists) => "Artists",
        crate::app::SearchTitle::Kind(SearchKind::Playlists) => "Playlists",
        crate::app::SearchTitle::Recent => "Recent searches",
        crate::app::SearchTitle::Genres => "Genres",
        crate::app::SearchTitle::Decades => "Decades",
    }
}

/// A decade by its first year: "1990s".
pub fn decade(start: u32) -> String {
    format!("{start}s")
}

pub const ALL_GENRES: &str = "All genres";

pub const SEARCH_ALL: &str = "All";

/// The server search failed; the offline results stay.
pub fn search_fallback(reason: Option<&str>) -> String {
    match reason {
        Some(r) => format!("Server search failed: {r} — showing offline results"),
        None => "Server search failed — showing offline results".into(),
    }
}

// ---- other devices and jams ----

/// The keys the bottom line shows, as (key, what it does), by what has them.
pub mod hints {
    type Hints = &'static [(&'static str, &'static str)];
    pub const HOME: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play"), ("/", "search"), ("1-9", "go"), ("F", "player"), ("?", "keys")];
    pub const LIBRARY: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play"), ("[ ]", "section"), ("/", "search"), ("F", "player"), ("?", "keys")];
    pub const SORTED: Hints = &[("enter", "open"), ("m", "menu"), ("S", "sort"), ("T", "filter"), ("[ ]", "section"), ("/", "search"), ("F", "player"), ("?", "keys")];
    pub const OFFER: Hints = &[("enter", "resume"), ("d", "close"), ("/", "search"), ("1-9", "go"), ("?", "keys")];
    pub const HISTORY: Hints = &[("enter", "play"), ("m", "menu"), ("#", "listening stats"), ("c", "clear"), ("?", "keys")];
    pub const STATS: Hints = &[("[ ]", "period"), ("*", "this device, all devices"), ("↑ ↓", "scroll"), ("esc", "back"), ("?", "keys")];
    pub const PAGE: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("X", "shuffle"), ("f", "favorite"), ("esc", "back"), ("?", "keys")];
    pub const FILTERED_PAGE: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("/", "filter"), ("esc", "back"), ("?", "keys")];
    pub const ARTISTS: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play"), ("[ ]", "section"), ("/", "filter"), ("?", "keys")];
    pub const FILTERING: Hints = &[("enter", "keep"), ("esc", "clear"), ("ctrl u", "clear text"), ("/", "search, when empty")];
    pub const RESULTS: Hints = &[("enter", "open"), ("m", "menu"), ("/", "type"), ("esc", "back"), ("?", "keys")];
    pub const TYPING: Hints = &[("enter", "results"), ("esc", "stop typing"), ("ctrl u", "clear")];
    pub const PLUGIN_ROW: Hints = &[("enter", "open"), ("← →", "off, on"), ("m", "menu"), ("K J", "move"), ("d", "remove"), ("?", "keys")];
    pub const PLUGIN_PAGE: Hints = &[("enter", "switch or open"), ("← →", "change"), ("m", "move, remove"), ("esc", "back"), ("?", "keys")];
    pub const DEVICE_PAGE: Hints = &[("enter", "switch or open"), ("← →", "change"), ("esc", "back"), ("?", "keys")];
    pub const FLAGS_ROW: Hints = &[("← →", "move"), ("enter", "switch"), ("esc", "back"), ("?", "keys")];
    pub const PLUGIN_BROWSER: Hints = &[("enter", "open"), ("/", "search"), ("← →", "repo"), ("esc", "back"), ("?", "keys")];
    pub const PLUGIN_REPOS: Hints = &[("enter", "add"), ("e", "rename"), ("d", "remove"), ("esc", "back"), ("?", "keys")];
    pub const SETTINGS: Hints = &[("enter", "switch"), ("← →", "change"), ("[ ]", "group"), ("?", "keys")];
    pub const PROFILE_ROW: Hints = &[("enter", "switch"), ("e", "rename"), ("a", "merge"), ("m", "scrobbling"), ("K J", "move"), ("[ ]", "group"), ("?", "keys")];
    pub const PROFILE_ROW_MERGED: Hints = &[("enter", "switch"), ("e", "rename"), ("a", "sources"), ("m", "scrobbling"), ("K J", "move"), ("[ ]", "group"), ("?", "keys")];
    pub const SUPPORT: Hints = &[("↑ ↓", "choose"), ("← →", "change"), ("enter", "type, pick or give"), ("R", "ask again"), ("esc", "back"), ("?", "keys")];
    pub const EQUALIZER: Hints = &[("← →", "choose"), ("↑ ↓", "change"), ("enter", "switch"), ("d", "remove a band"), ("?", "keys")];
    pub const DOWNLOADS: Hints = &[("enter", "play"), ("d", "remove"), ("esc", "back"), ("?", "keys")];
    pub const PLAYING: Hints = &[("space", "play"), ("n p", "next, previous"), ("m", "menu"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const QUEUE: Hints = &[("enter", "play"), ("d", "remove"), ("c", "clear"), ("w", "save"), ("K J", "move"), ("s r", "shuffle, repeat"), ("tab", "panel"), ("esc", "back")];
    pub const LYRICS: Hints = &[("enter", "play from the line"), ("[ ]", "timing"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const DEVICES: Hints = &[("enter", "play there"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
}

pub const LISTEN_NOW: &str = "Listen now";
pub const SHOW_ALL: &str = "Show all";
pub const PLAY: &str = "Play";
pub const SHUFFLE: &str = "Shuffle";
pub const CLEAR: &str = "Clear";
/// In the queue's head: the whole queue into a playlist.
pub const SAVE: &str = "Save";
pub const UP_NEXT: &str = "Playing next";
pub const BACK: &str = "Back";
pub const VOLUME: &str = "Volume";
pub const NOTHING_PLAYING: &str = "Nothing playing";
/// Beside a provider's song: playing it makes the server fetch it.
pub const REMOTE: &str = "remote";
pub const OFFLINE: &str = "offline";
pub const UNREACHABLE: &str = "unreachable";

pub const SORT_BY: &str = "Sort by";
/// Over a list showing only the favorites.
pub const FAVORITES_ONLY: &str = "Favorites only";
pub const FILTER_ALBUMS: &str = "Filter albums";
pub const FILTER_SONGS: &str = "Filter songs";
pub const CLEAR_FILTERS: &str = "Clear filters";
pub const ANY: &str = "Any";
pub const COMPILATIONS: &str = "Compilations";
pub const NOT_COMPILATIONS: &str = "Not compilations";
pub const NO_METADATA_FILTERS: &str = "No metadata filters in this library";

/// Active metadata filter labels for display in the list header.
pub fn filter_chips(f: &nori_core::browse::LibraryFilter) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(g) = &f.genre {
        out.push(g.clone());
    }
    if f.year_from > 0 {
        out.push(if f.year_to > f.year_from { format!("{}–{}", f.year_from, f.year_to) } else { f.year_from.to_string() });
    }
    if let Some(g) = &f.grouping {
        out.push(g.clone());
    }
    if let Some(m) = &f.mood {
        out.push(m.clone());
    }
    if let Some(r) = &f.release_type {
        out.push(r.clone());
    }
    if let Some(c) = f.compilation {
        out.push(if c { COMPILATIONS } else { NOT_COMPILATIONS }.into());
    }
    out
}
pub const FOR_YOU: &str = "For you";
pub const SAVE_AS_PLAYLIST: &str = "Save as playlist";
pub const NEW_PLAYLIST: &str = "New playlist";

/// A playlist the picker offers: its name and what it has of the `asked` songs (its song count when none).
pub fn playlist_choice(c: &nori_core::menus::PlaylistChoice, asked: usize, source_name: impl Fn(&Option<String>) -> String) -> String {
    let asked = asked as u32;
    let holds = match (&c.refused, c.holds) {
        (Some(nori_core::menus::PlaylistRefusal::OtherSource { source }), _) => return format!("{} · only songs from {}", c.playlist.name, source_name(source)),
        (None, holds) => holds,
    };
    let holds = match holds {
        0 => count(c.playlist.song_count as u64, "song", "songs"),
        h if h == asked && asked == 1 => "has it ✓".into(),
        h if h == asked => format!("has all {asked} ✓"),
        h => format!("has {h} of {asked}"),
    };
    format!("{} · {holds}", c.playlist.name)
}
pub const ADD_TO_PLAYLIST: &str = "Add to playlist";
pub const SLEEP_TIMER: &str = "Sleep timer";

/// One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
pub fn sleep_choice(c: &nori_core::menus::SleepChoice) -> String {
    match c {
        c if c.end_of_track => "End of track".into(),
        c if c.songs > 0 => format!("After {} songs", c.songs),
        c if c.minutes > 0 => format!("{} minutes", c.minutes),
        _ => "Off".into(),
    }
}
pub const MORE: &str = "More";

/// Songs added to a playlist: "Added to Road trip".
pub fn added_to(name: &str) -> String {
    format!("Added to {name}")
}

/// A line of the song menu, as the phone words it.
pub fn song_action(a: &nori_core::menus::SongAction) -> String {
    use nori_core::menus::SongAction;
    match a {
        SongAction::Favourite { on: true } => "Add to favorites".into(),
        SongAction::Favourite { on: false } => "Remove from favorites".into(),
        SongAction::PlayNext => "Play next".into(),
        SongAction::AddToQueue => "Add to queue".into(),
        SongAction::AddToPlaylist => ADD_TO_PLAYLIST.into(),
        SongAction::RemoveDownload => "Remove download".into(),
        SongAction::StopDownload => "Stop download".into(),
        SongAction::Download => "Download".into(),
        SongAction::GoToAlbum { .. } => "Go to album".into(),
        SongAction::GoToArtist { name, named: true, .. } => format!("Go to {name}"),
        SongAction::GoToArtist { .. } => "Go to artist".into(),
        SongAction::AddToLibrary => "Add to library".into(),
        SongAction::Lyrics => "Lyrics timing".into(),
        SongAction::SleepTimer => SLEEP_TIMER.into(),
        SongAction::Radio => "Radio".into(),
        SongAction::ExcludeFromMixes { on: true } => "Exclude from mixes".into(),
        SongAction::ExcludeFromMixes { on: false } => "Include in mixes".into(),
        SongAction::Share => "Share link".into(),
        SongAction::Details => "Details".into(),
    }
}

/// A line of a menu that is not the song's own.
pub fn menu_act(a: &crate::menu::MenuAct, missing: usize) -> String {
    use crate::menu::MenuAct;
    match a {
        MenuAct::Song(s) => song_action(s),
        MenuAct::Play | MenuAct::PlayPage => PLAY.into(),
        MenuAct::PlayNext => "Play next".into(),
        MenuAct::AddToQueue => "Add to queue".into(),
        MenuAct::ShufflePage => SHUFFLE.into(),
        MenuAct::SaveMix => SAVE_AS_PLAYLIST.into(),
        MenuAct::Page(p) => page_action(*p, missing),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveUp) => "Move up".into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveDown) => "Move down".into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::Remove) => "Remove from playlist".into(),
        MenuAct::RenamePlaylist => "Rename".into(),
        MenuAct::Plugin(e) => e.label.clone(),
    }
}

pub const RENAME_PLAYLIST: &str = "Rename playlist";
pub const MOVED: &str = "Moved";

/// A song taken out of a playlist: "Removed from Road trip".
pub fn removed_from(name: &str) -> String {
    format!("Removed from {name}")
}

/// A playlist named anew: "Renamed to Road trip".
pub fn playlist_renamed(name: &str) -> String {
    format!("Renamed to {name}")
}

/// A playlist made: "Created nori discover".
pub fn created(name: &str) -> String {
    format!("Created {name}")
}

/// One of a page's head's actions, as the phone words it.
pub fn page_action(a: nori_core::menus::PageAction, missing: usize) -> String {
    use nori_core::menus::{DownloadAct, PageAction};
    match a {
        PageAction::Download { act: DownloadAct::All } => "Download".into(),
        PageAction::Download { act: DownloadAct::Missing } => format!("Download the other {missing}"),
        PageAction::Download { act: DownloadAct::Remove } => "Remove downloads".into(),
        PageAction::DownloadEverything => "Download everything".into(),
        PageAction::AddToQueue => "Add to queue".into(),
        PageAction::Refresh => "New mix".into(),
        PageAction::Edit => "Edit".into(),
    }
}

/// An artist's shelf of releases by kind.
pub fn release_shelf(g: &nori_core::pages::ReleaseGroup) -> String {
    use nori_core::pages::ReleaseKind;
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
pub const CONTINUE: &str = "Continue";
pub const RESUME: &str = "Resume";
pub const CLOSE: &str = "Close";

/// Where the offered queue stands: "Artist · 3 of 12".
pub fn offer_place(artist: &str, at: u32, of: usize) -> String {
    format!("{artist} · {at} of {of}")
}

/// A For you mix's name, as its line and its page say it.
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


/// One of the albums' orders (`browse::album_sorts`).
pub fn album_sort(sort: nori_core::browse::AlbumSort) -> &'static str {
    use nori_core::browse::AlbumSort;
    match sort {
        AlbumSort::Starred => "Favorites",
        AlbumSort::ByName => "Title",
        AlbumSort::ByArtist | AlbumSort::ArtistRows => "Artist",
        AlbumSort::ByYear => "Year",
        AlbumSort::Newest => "Added",
        AlbumSort::Recent => "Played",
        AlbumSort::Frequent => "Most played",
        AlbumSort::Random => "Random",
        AlbumSort::ByGenre => "Genres",
    }
}

/// One of `browse::song_sorts`, by its name.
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

pub const LISTENING_STATS: &str = "Listening stats";
pub const CLEAR_HISTORY: &str = "Clear history";
pub const WHEN_YOU_LISTEN: &str = "When you listen";
pub const TOP_SONGS: &str = "Top songs";
pub const TOP_ARTISTS: &str = "Top artists";
pub const TOP_ALBUMS: &str = "Top albums";
pub const TOP_GENRES: &str = "Top genres";

/// Whose plays the listening stats count, as their choice names it.
pub fn stats_source(s: nori_core::browse::StatsSource) -> &'static str {
    match s {
        nori_core::browse::StatsSource::Device => "This device",
        nori_core::browse::StatsSource::ServerAccount => "All devices",
    }
}

/// How far back the listening stats count.
pub fn stats_period(p: nori_core::browse::StatsPeriod) -> &'static str {
    use nori_core::browse::StatsPeriod;
    match p {
        StatsPeriod::Week => "Week",
        StatsPeriod::Month => "Month",
        StatsPeriod::Year => "Year",
        StatsPeriod::AllTime => "All time",
    }
}

/// After the play count: the time listened; the server knows none.
pub fn stats_headline(p: &nori_core::browse::StatsPage) -> String {
    match p.source {
        nori_core::browse::StatsSource::Device => format!("plays · {} listened", clock(p.stats.listened_ms)),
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

/// What a number of the listening stats counts.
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

/// A place at the top of the library's sections.
pub fn place(p: crate::app::Place) -> &'static str {
    use crate::app::Place;
    match p {
        Place::Favorites => "Favorites",
        Place::Downloads => "Downloads",
        Place::History => "History",
        Place::Shuffle => "Shuffle",
    }
}

/// A switch's state.
pub fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// The repeat mode `mode` as the queue's head and the song playing say it.
pub fn repeat_word(mode: u8) -> &'static str {
    match mode {
        nori_core::rules::REPEAT_ONE => "Repeat one",
        _ => "Repeat",
    }
}

/// The server did not answer: what the page shows instead.
pub fn stored_only(e: &str) -> String {
    format!("{e} · showing what is stored · R tries again")
}

/// Where this computer plays, as the phone names an output (`outputs::output_look`): the device's own name,
/// or what it is; this computer while the system's default is unnamed.
pub fn output_name(output: &str) -> String {
    use nori_core::profiles::OutputPort;
    if output.is_empty() {
        return THIS_COMPUTER.into();
    }
    let look = nori_core::outputs::output_look(output.to_string());
    let name = look.name.filter(|n| !n.is_empty());
    match look.port {
        OutputPort::Speaker => "Phone speaker".into(),
        OutputPort::Wired => "Wired headphones".into(),
        OutputPort::Usb => name.unwrap_or_else(|| "DAC".into()),
        OutputPort::Bluetooth => name.unwrap_or_else(|| "device".into()),
        OutputPort::Other => name.unwrap_or_else(|| "Other output".into()),
    }
}

/// The account's session ended at the source called `name`.
pub fn signed_out_again(name: &str) -> String {
    format!("{name} signed you out. Sign in again to see your library and likes.")
}
pub const SIGN_IN_WHY: &str = "See your own Home, your library and your likes. Music plays without it too.";
pub const SIGN_IN_KEYS: &str = "enter sign in · p paste cookies · esc close";
pub const SIGN_IN_KEYS_ENDED: &str = "enter sign in · p paste cookies · d don't show again · esc close";
pub const SIGNED_IN_KEYS: &str = "enter sign out · esc close";
pub const SIGN_IN_CODE_KEYS: &str = "enter get a code · w sign-in window · p paste cookies · esc close";
pub const SIGN_IN_CODE_KEYS_ENDED: &str = "enter get a code · w sign-in window · p paste cookies · d don't show again · esc close";
pub const CODE_ASKING: &str = "Getting a code…";
/// Where a code is allowed, at the source called `name`.
pub fn code_how(name: &str) -> String {
    format!("Open this page in a browser where you're signed in to {name}, and allow nori:")
}
pub const CODE_WAITING: &str = "Waiting for you to allow it…";
pub const CODE_EXPIRED: &str = "This code expired.";
pub const SCROBBLER_LINK_KEYS: &str = "o open in browser · l copy link";
pub const CODE_KEYS: &str = "o open in browser · l copy link · c copy code · esc close";
pub const PASTE_LINK_KEYS: &str = "ctrl-o open in browser · ctrl-l copy link";
pub const LINK_COPIED: &str = "Link copied";
pub const CODE_COPIED: &str = "Code copied";
pub const COPY_FAILED: &str = "Couldn’t copy to the clipboard";

pub const BROWSER_UNAVAILABLE: &str = "Couldn’t open the browser. Copy the link to open it yourself.";
pub const CODE_AGAIN_KEYS: &str = "enter get a new code · esc close";
pub const SIGNING_IN: &str = "Finish signing in in the window that opened.";
pub const PASTE_COOKIES: &str = "Sign in in a private browser window, copy the Cookie header of any request the page makes from the developer tools, and paste it here. enter signs in · esc back";
/// Why the sign-in window did not open, over the pasting it falls back to.
pub fn no_sign_in_window(why: crate::app::NoWindow) -> &'static str {
    match why {
        crate::app::NoWindow::Unavailable => "The sign-in window couldn't open here. Paste cookies from a browser instead.",
        #[cfg(feature = "sign-in-window")]
        crate::app::NoWindow::ProxyUnsupported => "On macOS, a profile with a proxy signs in by pasting. Paste cookies from a browser instead.",
    }
}
pub const THIS_COMPUTER: &str = "This computer";
pub const NOISE_CONTROL: &str = "Noise control";
pub const DEVICE_SETTINGS: &str = "Device settings";

/// Headphones a plugin controls: their name, battery and noise control.
pub fn headphones_line(d: &nori_plugins::ControlledDevice) -> String {
    let named = d.level.map_or_else(|| d.name.clone(), |l| with_level(&d.name, l));
    d.noise.map_or_else(|| named.clone(), |n| format!("{named} · {}", noise(n)))
}
pub const BATTERY: &str = "Battery";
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
        AssetState::Failed => "Couldn't download".into(),
    }
}
pub const REACHES_BLUETOOTH: &str = "Reaches Bluetooth devices.";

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

/// Each battery a device has: "80%", or "L 80% · R 70% · Case 50%".
pub fn battery(b: &nori_plugins::Battery) -> String {
    if let Some(s) = b.single {
        return format!("{s}%");
    }
    [("L", b.left), ("R", b.right), ("Case", b.case)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v}%"))).collect::<Vec<_>>().join(" · ")
}
pub const REMOTE_OFF: &str = "Remote control and jams are off: switch them on in Settings, under Other devices";

/// What a plugin's cast is, beside its device's name.
pub fn cast_line(c: &nori_plugins::Cast) -> String {
    let what = match c.kind {
        nori_plugins::CastKind::Sink => "Casting",
        nori_plugins::CastKind::Target => "Playing there",
    };
    match c.volume {
        Some(v) => format!("{what} · {v} %"),
        None => what.to_string(),
    }
}

/// The player bar's line while another device plays: "Playing on Desk".
pub fn playing_on(device: &str) -> String {
    format!("Playing on {device}")
}

pub fn device_kind(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Phone => "phone",
        DeviceKind::Desktop => "computer",
        DeviceKind::Terminal => "terminal",
        DeviceKind::Guest => "guest",
    }
}

/// The kinds' words, for telling devices of one name apart.
pub fn kind_words() -> KindWords {
    let word = |k| device_kind(k).to_string();
    KindWords { phone: word(DeviceKind::Phone), desktop: word(DeviceKind::Desktop), terminal: word(DeviceKind::Terminal), guest: word(DeviceKind::Guest) }
}

/// What a device of the account plays, or its answer to the last command when it said no.
pub fn device_line(d: &RemoteDevice) -> String {
    let refused = match d.refused {
        Some(Refusal::Stale) => "The queue changed there. Try again.",
        Some(Refusal::NotAllowed) => "That device said no.",
        Some(Refusal::Unknown) => "That is no longer there.",
        Some(Refusal::TooMany) => "Too many songs waiting.",
        Some(Refusal::OtherSource) => "That device plays from another source.",
        Some(Refusal::DeviceFiles) => "Its songs are files on one device and play only there.",
        None => "",
    };
    if !refused.is_empty() {
        return refused.into();
    }
    match &d.now {
        Some(e) if d.state.as_ref().is_some_and(|s| s.playing) => format!("{} · {}", e.title, e.artist),
        Some(e) => format!("Paused · {}", e.title),
        None => "Idle".into(),
    }
}

pub const JAM_START: &str = "Start a jam";
pub const JAM_END: &str = "End the jam";
pub const JAM_INVITE: &str = "invite";
pub const JAM_DECIDE: &str = "⏎ add · d no";
/// Under a provider's song asked for: accepting it makes the server download it.
pub const JAM_DOWNLOADS: &str = "Downloaded to your server if accepted";
pub const JAMS_OFF: &str = "Jams are off: switch them on in Settings, under Other devices";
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
pub const INVITE_TITLE: &str = " Invite to the jam · any key closes ";
pub const INVITE_HOW: &str = "Scan with a phone's camera, or send the link:";
pub const INVITE_ROOM: &str = "Make the window bigger to show the QR code.";

// A guest's.
pub const JAM_GUEST: &str = "Jam";
pub const JAM_JOIN: &str = "Join a jam";
pub const JOIN_TITLE: &str = " Join a jam · enter joins, esc drops ";
pub const ADD_REPO_TITLE: &str = " Add repo · enter adds, esc drops ";
pub const JOIN_HOW: &str = "Paste the invite link the host sent you:";
pub const JOINING: &str = "Joining…";
pub const NOT_AN_INVITE: &str = "That is not a jam invite. Paste the whole link the host sent you.";
pub const JAM_LEAVE: &str = "Leave the jam";
pub const JAM_LEFT: &str = "You left the jam";

/// What to say about a device's AutoEQ curve, with the key that answers it.
pub fn curve_notice(n: &CurveNotice) -> String {
    match n {
        CurveNotice::Offer { entry, .. } => format!("{} connected. Use its AutoEQ curve? (E: apply)", entry.name),
        CurveNotice::Applied { curve, .. } => format!("Using AutoEQ for {curve} (E: undo)"),
    }
}

pub fn jam_ended(host: Option<&str>) -> String {
    host.map_or("The jam ended".into(), |h| format!("{h} ended the jam"))
}
pub const LISTEN_HERE: &str = "Listen here";
pub const PLAYING_HERE: &str = "Playing here";
pub const LISTEN_KEYS: &str = "⏎ listen";
pub const STOP_KEYS: &str = "⏎ stop";
pub const YOU_ASKED: &str = "You asked for";
/// Beside a song a guest asked for, until the host takes it.
pub const ASKED: &str = "Asked";

/// Under a jam guest's player while it paused its own listening: play joins the jam again.
pub const JAM_PAUSED_HERE: &str = "Paused here · Jam still playing";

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

/// The jam a guest is in, as the player bar and the queue say it: "Jam · Desk · 2 listening".
pub fn jam_guest_strip(host: &str, n: usize) -> String {
    format!("Jam · {host} · {}", jam_listening(n))
}

/// Beside a song a guest asked for: " · waiting for Desk".
pub fn jam_waiting(host: &str) -> String {
    format!(" · waiting for {host}")
}

/// Why a guest who asked to listen along does not.
pub fn jam_along(l: Listening) -> &'static str {
    match l {
        Listening::Watching | Listening::Playing => "",
        Listening::HostOff => "The host doesn't let guests listen along right now. You can still ask for songs.",
        Listening::ServerOff => "This server doesn't let guests listen along. You can still ask for songs.",
        Listening::Refused => "The host's songs don't play on this device: it's on another network. You can still ask for songs.",
    }
}

/// Who listens in the jam: "2 listening".
pub fn jam_listening(n: usize) -> String {
    match n {
        0 => "no one yet".into(),
        n => format!("{n} listening"),
    }
}

/// The jam as the player bar and the devices say it: "Jam · 2 listening".
pub fn jam_strip(n: usize) -> String {
    format!("Jam · {}", jam_listening(n))
}

/// A listener by name, and role when it is more than a guest's.
pub fn jam_member(name: &str, role: Role) -> String {
    match role {
        Role::Admin => format!("{name} (admin)"),
        Role::Host | Role::Guest => name.into(),
    }
}

/// Who asked for a song: " · asked by Gus".
pub fn jam_asked(from: &str) -> String {
    format!(" · asked by {from}")
}

pub const JAM_SETTINGS: &str = "Jam settings";
pub const JAM_SETTINGS_KEY: &str = "s  Jam settings";
pub const JAM_SETTINGS_BACK: &str = "Esc  Back to invite";

pub fn room_settings(along: bool, remote_songs: bool) -> [String; 2] {
    let state = |on| if on { "on" } else { "off" };
    [
        format!("l  Let guests listen along: {}", state(along)),
        format!("r  Allow remote songs: {}", state(remote_songs)),
    ]
}

pub const PAIRED_TITLE: &str = "PAIRED DEVICES";
pub const PAIR_DEVICE: &str = "Pair a device";
pub const PAIR_TITLE: &str = " Pair a device · enter pairs, esc closes ";
pub const PAIR_SHOW: &str = "Scan this code with nori on your other device, or paste its pairing link below.";
pub const PAIR_ROOM: &str = "Make the window bigger to show this computer's code.";
pub const PAIRING: &str = "Pairing…";
pub const FORGET: &str = "Forget";
pub const FORGET_HOW: &str = "It stops controlling this computer, and this computer it. Pair again to undo.";

pub fn forget_title(name: &str) -> String {
    format!("Forget {name}?")
}

pub fn paired_with(name: &str) -> String {
    format!("Paired with {name}")
}

/// A paired device's kind, and whether it answers now or when it was last nearby.
pub fn paired_line(d: &nori_core::remote::PairedDevice) -> String {
    use nori_core::remote::PairedReach;
    let seen = match (d.reach, d.seen_days) {
        (PairedReach::Answers, _) => "nearby".to_string(),
        (PairedReach::Silent, _) => "can't reach it".into(),
        (PairedReach::Away, 0) => "not nearby · seen today".into(),
        (PairedReach::Away, 1) => "not nearby · seen yesterday".into(),
        (PairedReach::Away, n) => format!("not nearby · seen {n} days ago"),
    };
    format!("{} · {seen}", device_kind(d.kind))
}

/// Enter on a paired device that does not answer.
pub fn cant_reach(name: &str) -> String {
    format!("Can't reach {name}. Is it on this network, with remote control on?")
}

/// Why pairing with the device `name` (when its code says it) failed.
pub fn pair_failed(e: nori_core::remote::PairError, name: Option<&str>) -> String {
    use nori_core::remote::PairError;
    let (who, at_start) = name.map_or(("the other device", "The other device"), |n| (n, n));
    match e {
        PairError::NotACode => "That is not a pairing link. Copy the whole link from the other device.".into(),
        PairError::Own => "That is this computer's own code.".into(),
        PairError::Unavailable => "This profile doesn't pair: devices signed in to one server find each other.".into(),
        PairError::Incompatible => format!("{at_start} uses an incompatible pairing version. Update nori on both devices and copy a new link."),
        PairError::Unreachable => format!("Can't reach {who}. Is it on this network, with remote control on?"),
        PairError::TimedOut => format!("{at_start} didn't answer in time."),
        PairError::Refused => format!("{at_start} turned the code down. Paste the one it shows now."),
    }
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
        assert!(playback_error(nori_core::model::PlaybackError::Output).contains("audio output"));
        assert!(playback_error(nori_core::model::PlaybackError::Network).contains("music server"));
    }


    #[test]
    fn progress_names_the_song_then_the_work_after_it() {
        use nori_core::transfers::{Notice, NoticeKind, Processing, Progress};
        let fetching = |n: Notice| progress(&Progress::Fetching(n));
        let one = Notice { kind: NoticeKind::OneNamed, position: 1, total: 1, current: "Blue".into(), eta_s: 90, ..Default::default() };
        assert_eq!(fetching(one), ("Downloading “Blue”".into(), "1:30 left".into()));
        let album = Notice { kind: NoticeKind::Many, position: 3, total: 12, label: "Kind".into(), eta_s: -1, ..Default::default() };
        assert_eq!(fetching(album), ("Downloading “Kind” · 3 of 12".into(), String::new()));
        let waiting = Notice { kind: NoticeKind::Waiting, position: 0, total: 4, eta_s: -1, ..Default::default() };
        assert_eq!(fetching(waiting), ("Waiting for a network · 0 of 4".into(), String::new()));
        let work = Processing { lyrics: 0, analysing: 1, beats: 2, eta_s: 12, permille: 400 };
        assert_eq!(progress(&Progress::Processing { work, after_fetching: true }), ("Analyzing 1 song".into(), "12 s left".into()));
    }

    #[test]
    fn an_analysis_offer_says_how_long_it_takes() {
        use nori_core::automix::{AnalysisOffer, AnalysisReason};
        let (title, lines) = analysis_offer(&AnalysisOffer { songs: 240, reason: AnalysisReason::Changed, minutes: 80 });
        assert_eq!(title, "Analyze 240 downloaded songs?");
        assert_eq!(lines[..2], ["AutoMix's analysis changed in this update.", "It takes about 1 h 20 min and uses a lot of battery, so it is best while charging."]);
        assert_eq!([about(0), about(5), about(60)], ["under a minute", "about 5 min", "about 1 h"]);
    }

    #[test]
    fn words() {
        assert_eq!(band(1000.0, BandMark::LowShelf), "1k low shelf");
        assert_eq!((balance(0.0), balance(-0.3), balance(0.05)), ("center".into(), "L 30%".into(), "R 5%".into()));
        assert_eq!(nudge(-250), "-0.25 s");
        assert_eq!((songs_caption(1, 200), albums(2)), ("1 song · 3:20".into(), "2 albums".into()));

        // Net errors.
        let t = |kind, detail: Option<&str>| net_error(&NetError::Transport { kind, detail: detail.map(str::to_string) });
        assert_eq!(t(FailureKind::Metered, None), "This server is set to Wi-Fi only");
        assert_eq!(t(FailureKind::UnknownHost, Some("x")), "Server not found. Check the address.");
        assert_eq!(t(FailureKind::Io, Some("raw")), "raw");
        assert_eq!(net_error(&NetError::Http { status: 522 }), "HTTP 522");
        assert_eq!(net_error(&NetError::Api { code: 40, reason: "x".into() }), "Wrong user name or password.");
        assert_eq!(net_error(&NetError::Api { code: 70, reason: "gone".into() }), "gone");
        assert!(net_error(&NetError::Parse { reason: "x".into() }).starts_with("That address answered"));

        assert_eq!((jam_strip(0), jam_strip(2)), ("Jam · no one yet".into(), "Jam · 2 listening".into()));
        let state = |playing| nori_core::remote::wire::DeviceState {
            playing,
            index: Some(4),
            entries: vec![nori_core::remote::wire::Entry { index: 4, title: "Wish".into(), artist: "Gus".into(), ..Default::default() }],
            ..Default::default()
        };
        let wish = state(true).entries.pop();
        let mut d = RemoteDevice { id: "d".into(), name: "Desk".into(), kind: DeviceKind::Desktop, state: Some(state(true)), now: wish.clone(), age_ms: 0, nearby: true, refused: None };
        assert_eq!(device_line(&d), "Wish · Gus");
        d.state = Some(state(false));
        assert_eq!(device_line(&d), "Paused · Wish", "the active device, paused");
        d.now = None;
        assert_eq!(device_line(&d), "Idle", "a device another took over from");
        d.now = wish;
        d.refused = Some(Refusal::Stale);
        assert_eq!(device_line(&d), "The queue changed there. Try again.", "a refusal over what it plays");
        d.refused = Some(Refusal::OtherSource);
        assert_eq!(device_line(&d), "That device plays from another source.");

        // Lyrics credit says untimed.
        let named = |id: &str| (id == "fm.nori.test").then(|| "Test".to_string());
        assert_eq!(lyrics_credit(&LyricsOrigin::Lrclib, true, &named), "LRCLIB");
        assert_eq!(lyrics_credit(&LyricsOrigin::Lrclib, false, &named), "LRCLIB · not timed");
        assert_eq!(lyrics_credit(&LyricsOrigin::Plugin { id: "fm.nori.test".into() }, true, &named), "Test", "a plugin by its name");
        assert_eq!(lyrics_credit(&LyricsOrigin::Plugin { id: "fm.nori.gone".into() }, true, &named), "fm.nori.gone", "or its id");

        // The output by what it is, or its own name (`output_look`).
        let outputs = ["", "USB: K3", "USB: ", "Wired headphones", "Bluetooth: Buds", "MacBook Pro Speakers"].map(output_name);
        assert_eq!(outputs, ["This computer", "K3", "DAC", "Wired headphones", "Buds", "MacBook Pro Speakers"]);
    }

}
