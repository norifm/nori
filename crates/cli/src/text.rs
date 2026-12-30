//! The terminal client's wording: formatted times, sizes, decibels, counts, captions and messages.

use crate::i18n_gen::{tr, tr_plural};
use nori_core::lyrics_sources::LyricsOrigin;
use nori_core::numbers::{self, POINT};
use nori_core::profiles::CurveNotice;
use nori_core::providers::SignInResult;
use nori_core::settings::{BandMark, EqBypass, ServerKind};
use nori_core::transport::{FailureKind, NetError};
use nori_core::remote::wire::{DeviceKind, Refusal, Role};
use nori_host::desktop::folder::{Client, FolderError};
use nori_core::remote::{KindWords, Listening, RemoteDevice};
use nori_core::{AlbumDetail, Playlist, PlaylistDetail, PresetKind, Song};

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

/// Why the terminal ends as it starts, without a data folder to run on.
pub fn no_folder(e: &FolderError) -> String {
    match e {
        FolderError::Running(Client::Terminal) => tr("nori is already running in another terminal").into(),
        FolderError::Running(Client::Desktop) => tr("nori is already running in the desktop app").into(),
        FolderError::Io(e) => format!("nori: {e}"),
    }
}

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
        ServerKind::Jellyfin => ProviderWords { name: "Jellyfin".into(), no_user: tr("Not signed in") },
        ServerKind::Subsonic => ProviderWords { name: "OpenSubsonic".into(), no_user: tr("API key") },
        ServerKind::Plugin { id } => ProviderWords { name: plugin_name.unwrap_or_else(|| id.clone()), no_user: tr("no account") },
        ServerKind::Local => ProviderWords { name: tr("Local files").into(), no_user: tr("on this computer") },
        ServerKind::Group => ProviderWords { name: tr("Group").into(), no_user: tr("no profiles yet") },
    }
}

/// What `profile`'s provider is called: a plugin that isn't installed here as another device says.
pub fn provider_name(kinds: &nori_core::providers::Kinds, profile: &nori_core::settings::SavedServer) -> String {
    let own = kinds.plugin_name(profile.kind.clone(), crate::i18n_gen::language().into());
    provider(&profile.kind, own.or_else(|| nori_core::settings::plugin_called(profile.clone()))).name
}

/// The words of `kind`, a plugin's named in its own words.
pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    provider(kind, kinds.plugin_name(kind.clone(), crate::i18n_gen::language().into()))
}

/// What a saved profile is called: its name or address, else its provider's name.
pub fn profile_label(sv: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::label(&sv.name, &sv.url)).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_name(kinds, sv))
}

/// What `sv`'s server is called where the server is meant (the core's `server_called`), else its provider's name.
pub fn server_called(sv: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::server_called(sv.clone())).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_of(kinds, &sv.kind).name)
}

/// What `member` is called among `members`, its group's (the core's `member_label`), else its provider's name.
pub fn member_label(members: &[nori_core::settings::SavedServer], member: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> String {
    Some(nori_core::settings::member_label(members.to_vec(), member.clone())).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_name(kinds, member))
}

/// What the profile's source `source` is called (None: the profile's own): as a member of the group in use.
pub fn source_name(prefs: &nori_core::settings::StoredPrefs, kinds: &nori_core::providers::Kinds, source: &Option<String>) -> String {
    let members = prefs.active_server().map(|g| nori_core::settings::group_members(prefs.servers.clone(), g.clone())).unwrap_or_default();
    nori_core::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), source.clone()).map(|sv| member_label(&members, &sv, kinds)).unwrap_or_default()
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
        nori_core::menus::PlaylistRefusal::OtherSource { source } => message(tr("{name} is on {value}, so it takes only songs from there"), &[("name", name.to_string()), ("value", (source_name(source)).to_string())]),
    }
}

/// How a sign-in to a profile of the kind called `name` went.
pub fn sign_in(name: &str, r: &SignInResult) -> String {
    match r {
        SignInResult::SignedIn { name: user } => message(tr("Signed in to {name} as {user}"), &[("name", name.to_string()), ("user", user.to_string())]),
        SignInResult::NoSession => tr("That isn't a signed-in session").into(),
        SignInResult::Refused => tr("{name} didn't accept this sign-in").replace("{name}", name),
        SignInResult::Unreachable { reason } => message(tr("Couldn't reach {name} ({reason}); nothing changed"), &[("name", name.to_string()), ("reason", reason.to_string())]),
    }
}


/// Why a profile was not added: the form's gap, or the refusal as worded when it came.
pub fn add_failure(f: &nori_core::providers::flow::AddFailure) -> &str {
    match f {
        nori_core::providers::flow::AddFailure::Missing => tr("Fill in what's asked first"),
        nori_core::providers::flow::AddFailure::Refused { said } => said,
    }
}
/// Why the proxy's fields are not a proxy.
pub fn proxy_error(e: nori_core::proxy::ProxyError) -> &'static str {
    use nori_core::proxy::ProxyError;
    match e {
        ProxyError::NotSocks5 => tr("Only SOCKS5 proxies work here."),
        ProxyError::Host => tr("The proxy needs a host: a name or an IP address."),
        ProxyError::Port => tr("The proxy's port is a number from 1 to 65535."),
        ProxyError::Login => tr("The proxy's login goes in its user and password fields, and a password needs a user."),
    }
}
pub fn advanced() -> &'static str {
    tr("Advanced settings")
}
pub fn advanced_keys() -> &'static str {
    tr("tab next · enter show or hide · esc choose again")
}
/// [`advanced_keys`] on a saved profile's form.
pub fn advanced_edit_keys() -> &'static str {
    tr("tab next · enter show or hide · esc back")
}
pub fn proxy() -> &'static str {
    tr("Proxy")
}
pub fn proxy_none() -> &'static str {
    tr("none")
}
pub const PROXY_HINT: &str = "host:port";

/// A login field's name on its line.
pub fn login_label(what: nori_core::providers::FormField) -> &'static str {
    use nori_core::providers::FormField::*;
    match what {
        Name => tr("Name (optional)"),
        Address => tr("Server address"),
        User => tr("User"),
        Password => tr("Password"),
        JamUser => tr("Jam guest username"),
        JamPassword => tr("Jam guest password"),
        SecondAddress => tr("Second address"),
        ApiKey => tr("API key"),
        Headers => tr("HTTP headers"),
        LegacyAuth => tr("Legacy authentication"),
        SelfSigned => tr("Self-signed certificate"),
        WifiOnly => tr("Wi-Fi only"),
        ClientCert => tr("Client certificate"),
        Proxy => tr("Proxy"),
        Folders => tr("Music folders"),
    }
}

/// What a login field's name doesn't say, shown while it has the keys.
pub fn login_hint(what: nori_core::providers::FormField) -> &'static str {
    use nori_core::providers::FormField::*;
    match what {
        SecondAddress => tr("Used when the first one doesn’t respond."),
        ApiKey => tr("Replaces user and password. OpenSubsonic servers only."),
        Headers => tr("One per line, as Name: value."),
        LegacyAuth => tr("Sends the password instead of a token. Set automatically when the server requires it."),
        SelfSigned => tr("Accepts this server’s own certificate. Not needed for installed certificates."),
        WifiOnly => tr("Not over mobile data."),
        Name | Address | User | Password | JamUser | JamPassword | ClientCert | Proxy | Folders => "",
    }
}

pub fn jam_guest_warning() -> &'static str {
    tr("Use a separate, restricted account. Requires HTTPS. Anyone admitted to a Jam can reuse its access after leaving. Revoke the guest account on your server to end access.")
}

/// The keys of a login field's line; a saved profile's form (`editing`) saves, and Esc leaves it.
pub fn login_keys(what: nori_core::providers::FormField, editing: bool) -> &'static str {
    use crate::app::LoginOption;
    match (crate::app::login_option(what), what, editing) {
        (LoginOption::Text { .. }, _, false) => tr("tab next field · enter connect · esc choose again"),
        (LoginOption::Text { .. }, _, true) => tr("tab next field · enter save · esc back"),
        (LoginOption::Lines, _, false) => tr("tab next field · enter new line · esc choose again"),
        (LoginOption::Lines, _, true) => tr("tab next field · enter new line · esc back"),
        (LoginOption::Switch, _, false) => tr("tab next · enter or space switch · esc choose again"),
        (LoginOption::Switch, _, true) => tr("tab next · enter or space switch · esc back"),
        (LoginOption::Entry, nori_core::providers::FormField::Proxy, false) => tr("tab next · enter set the proxy · esc choose again"),
        (LoginOption::Entry, nori_core::providers::FormField::Proxy, true) => tr("tab next · enter set the proxy · esc back"),
        (LoginOption::Entry, _, false) => tr("tab next · enter set the certificate · esc choose again"),
        (LoginOption::Entry, _, true) => tr("tab next · enter set the certificate · esc back"),
    }
}

/// A client certificate set, on its line.
pub fn cert_set() -> &'static str {
    tr("imported")
}

/// Why the certificate's popup did not take what was typed.
pub fn cert_wrong(e: crate::app::CertWrong) -> &'static str {
    use nori_core::cert::CertError;
    match e {
        crate::app::CertWrong::NoFile => tr("Type the path of a .p12 file."),
        crate::app::CertWrong::Refused(CertError::WriteFile) => tr("Could not save the client certificate. Check free space and try again."),
        crate::app::CertWrong::Refused(CertError::ReadFile) => tr("Could not read the certificate file. Check that you can open it."),
        crate::app::CertWrong::Refused(CertError::ReadIdentity) => tr("Could not read the saved client certificate. Import it again."),
        crate::app::CertWrong::Refused(CertError::Password) => tr("The password doesn't open this certificate."),
        crate::app::CertWrong::Refused(CertError::NotPkcs12) => tr("This isn't a .p12 certificate with its key."),
        crate::app::CertWrong::Refused(CertError::Unsupported) => tr("This certificate is encrypted in a way nori doesn't read."),
    }
}
pub fn proxy_keys() -> &'static str {
    tr("tab next field · enter save · esc cancel")
}
pub fn proxy_keys_set() -> &'static str {
    tr("tab next field · enter save · esc cancel · ctrl+d remove")
}
pub fn provider_choose() -> &'static str {
    tr("Choose a provider")
}
pub fn continue_as_guest() -> &'static str {
    tr("Continue as guest")
}
pub fn account_keys() -> &'static str {
    tr("enter sign in · g continue as guest · esc choose again")
}
/// The button that adds a provider and opens its sign-in.
pub fn provider_sign_in(name: &str) -> String {
    tr("Sign in to {name}").replace("{name}", name)
}

/// What a row offering nori's own `kind` says under its name; a plugin's says nothing there.
pub fn provider_about(kind: &ServerKind) -> Option<&'static str> {
    match kind {
        ServerKind::Jellyfin => Some(tr("Music on your Jellyfin server")),
        ServerKind::Subsonic => Some(tr("Navidrome and other servers")),
        ServerKind::Local => Some(tr("Music in folders on this computer")),
        ServerKind::Plugin { .. } | ServerKind::Group => None,
    }
}
#[cfg(test)]
pub fn welcome_title() -> &'static str {
    tr("Where's your music?")
}
pub fn welcome_keys() -> &'static str {
    tr("↑ ↓ choose · enter pick · c continue · r restore · d pair · q quit")
}
#[cfg(test)]
pub fn welcome_sign_in() -> &'static str {
    tr("Sign in")
}
pub fn welcome_connect() -> &'static str {
    tr("Connect")
}
pub fn welcome_sign_in_keys() -> &'static str {
    tr("↑ ↓ choose · enter connect · c continue · esc back")
}
pub fn installing() -> &'static str {
    tr("Installing…")
}

/// The plugins picked on the welcome that would not install, by name.
pub fn welcome_refused(names: &[String]) -> String {
    tr("Couldn't install {value}").replace("{value}", &names.join(", "))
}
pub fn setup_back() -> &'static str {
    tr("Back")
}
pub fn setup_skip() -> &'static str {
    tr("Skip")
}
pub fn setup_continue() -> &'static str {
    tr("Continue")
}
/// The albums the AutoMix preview plays (the core's `setup_covers` are their sleeves).
pub const SETUP_ALBUMS: [&str; 4] = ["The Miseducation of Lauryn Hill", "1992 Deluxe", "channel ORANGE", "CASIOPEA"];
pub fn setup_start() -> &'static str {
    tr("Start listening")
}

/// A first-run page's title.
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

/// An answer's name and what it does.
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

/// The keys of the queue's settings (`App::queue_settings`), in their order.
pub const QUEUE_SETTING_KEYS: [char; 2] = ['e', 'y'];

/// A first-run page's keys: the look's move and pick, a question's pick, continue and skip; back where
/// there is a page before.
pub fn setup_keys(rows: bool, back: bool) -> String {
    let mut keys = vec![if rows { tr("↑ ↓ ← → move · enter pick") } else { tr("↑ ↓ choose · enter pick · c continue · s skip") }];
    if back {
        keys.push(tr("esc back"));
    }
    keys.join(" · ")
}
pub fn provider_saved_keys() -> &'static str {
    tr("↑ ↓ choose · enter open · tab saved profiles · p plugins · esc back · q quit")
}
pub fn plugins() -> &'static str {
    tr("Plugins")
}
pub fn from_a_plugin() -> &'static str {
    tr("From a plugin")
}
/// The device a speaker is reached through.
pub fn through(device: &str) -> String {
    tr("through {device}").replace("{device}", device)
}

pub fn plugin_installed() -> &'static str {
    tr("Plugin installed")
}
/// Why a profile of plugin `name`'s kind doesn't open here.
pub fn profile_waits(name: &str, wait: nori_core::providers::ProfileWait) -> String {
    use nori_core::providers::ProfileWait as W;
    match wait {
        W::Install => tr("This profile plays from {name}, a plugin that isn’t installed.").replace("{name}", name),
        W::Update => tr("This profile plays from {name}, a plugin being updated for this version of nori.").replace("{name}", name),
        W::UpdateByUser => tr("This profile plays from {name}, a plugin with an update for this version of nori in Settings › Plugins.").replace("{name}", name),
        W::TurnOn => tr("This profile plays from {name}, a plugin that’s off.").replace("{name}", name),
        W::PluginsOn => tr("This profile plays from {name}, a plugin, and plugins are off.").replace("{name}", name),
        W::NoPlugins => tr("This profile plays from {name}, a plugin, which can’t run here.").replace("{name}", name),
    }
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
pub fn similar_artists() -> &'static str {
    tr("Similar artists")
}
pub fn less() -> &'static str {
    tr("Less")
}
/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";

/// Why an installed plugin can't run.
pub fn plugin_stopped(stopped: nori_plugins::Stopped) -> &'static str {
    match stopped {
        nori_plugins::Stopped::Crashed => tr("Off: nori stopped while it ran"),
        nori_plugins::Stopped::ThisStart => tr("Off until nori starts again"),
        nori_plugins::Stopped::Incompatible => tr("This plugin is made for another version of nori."),
    }
}
pub fn looking() -> &'static str {
    tr("Looking…")
}
pub fn install() -> &'static str {
    tr("Install")
}

/// Asks before a plugin may connect to any website.
pub fn allow_any_host(name: &str) -> String {
    tr("Let {name} connect to any website?").replace("{name}", name)
}

/// What connecting to any website lets a plugin do, under [`allow_any_host`].
pub fn any_host_reach() -> &'static str {
    tr("It can send what it sees to any site, not only those it names.")
}

/// Asks before plugin `name` opens the pipes it asks for: Discord's, the only ones a plugin may open.
pub fn allow_pipes(name: &str) -> String {
    tr("Let {name} talk to Discord on this computer?").replace("{name}", name)
}

/// What talking to Discord lets a plugin do, under [`allow_pipes`].
pub fn pipes_reach() -> &'static str {
    tr("It sees your Discord name and sets your activity there.")
}

/// Plugins updated on their own: each one's name and new version.
pub fn update_to(version: &str) -> String {
    tr("Update to {version}").replace("{version}", version)
}

pub fn update_line(from: &str, to: &str) -> String {
    format!("{from} → {to}")
}

pub fn plugin_count(n: usize) -> String {
    count(n as u64, "plugin", "plugins")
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
    let each: Vec<String> = updated.iter().map(|(name, to)| message(tr("{name} to {to}"), &[("name", name.to_string()), ("to", to.to_string())])).collect();
    tr("Updated {value}").replace("{value}", &each.join(", "))
}

/// Plugins whose updates wait for the user, by name.
pub fn plugins_waiting(names: &[String]) -> String {
    tr("Updates waiting in Settings › Plugins: {value}").replace("{value}", &names.join(", "))
}
#[cfg(test)]
pub fn back_up() -> &'static str {
    tr("Back up")
}
#[cfg(test)]
pub fn restore() -> &'static str {
    tr("Restore a backup")
}
pub fn backup_saved() -> &'static str {
    tr("Backup saved")
}
pub fn backup_password() -> &'static str {
    tr("The backup's password")
}

// About's license, as Android's.
pub fn licence_line() -> &'static str {
    tr("AGPL-3.0 license · Copyright (c) 2026 norifm")
}
// About's credits, by what they are part of.

// The Support page.
pub fn support_title() -> &'static str {
    tr("Support nori")
}
pub fn support_line() -> &'static str {
    tr("nori is and always will be free.")
}
pub fn support_amount() -> &'static str {
    tr("Amount")
}
pub fn support_other() -> &'static str {
    tr("Other")
}
pub fn support_every_month() -> &'static str {
    tr("Every month")
}
pub fn support_currency() -> &'static str {
    tr("Currency")
}
pub fn support_monthly_title() -> &'static str {
    tr("Monthly support")
}
pub fn support_card() -> &'static str {
    tr("Card and receipts")
}
pub fn support_stop() -> &'static str {
    tr("Stop")
}
pub fn support_keep() -> &'static str {
    tr("Keep going")
}
pub fn support_thanks() -> &'static str {
    tr("Thank you")
}
pub fn support_in_browser() -> &'static str {
    tr("Finish in your browser, or open this link:")
}

/// The Give button: what `choice` comes to, or that nothing payable is chosen.
pub fn support_give(choice: &nori_core::support::SupportChoice) -> String {
    match choice.amount {
        None => tr("Choose an amount").into(),
        Some(a) if choice.cadence == nori_core::support::Cadence::Monthly => tr("Give {value} a month").replace("{value}", &nori_host::support::money(a, &choice.currency)),
        Some(a) => tr("Give {value}").replace("{value}", &nori_host::support::money(a, &choice.currency)),
    }
}

/// What is typed for Other says of itself once it is past a limit.
pub fn support_limit(choice: &nori_core::support::SupportChoice) -> Option<String> {
    use nori_core::support::TypedAmount;
    match choice.typed? {
        TypedAmount::TooLittle { least } => Some(tr("At least {amount}").replace("{amount}", &nori_host::support::money(least, &choice.currency))),
        TypedAmount::TooMuch { most } => Some(tr("At most {amount}").replace("{amount}", &nori_host::support::money(most, &choice.currency))),
        _ => None,
    }
}

/// What a monthly payment is doing: on, or ending on a day (Unix seconds `ends`).
pub fn support_monthly(ends: Option<i64>) -> String {
    match ends {
        Some(e) => tr("Ends {value}").replace("{value}", &(nori_host::support::day(e)).to_string()),
        None => tr("On").into(),
    }
}

/// The thanks for the `n` months a monthly payment that just stopped paid for.
pub fn support_thanks_months(n: u32) -> String {
    tr_plural("support_thanks_months", n as u64, "Thank you for a month of support.", "Thank you for %d months of support.")
}

/// Why the support service could not be reached or refused.
pub fn support_failed(e: &nori_core::transport::NetError) -> String {
    match e {
        nori_core::transport::NetError::Http { status: 409 } => tr("Your monthly support is in another currency").into(),
        e => tr("The support service didn't answer ({e})").replace("{e}", &e.to_string()),
    }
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

pub const REPO_HINT: &str = "user/repo or https://…/index.json";
pub fn trust_repo() -> &'static str {
    tr("This repo isn't nori's. Its plugins can do what their pages say; add it only if you trust it.")
}

/// A question's keys: enter does `yes`.
pub fn confirm_keys(yes: &str, other: Option<&str>) -> String {
    match other {
        Some(o) => tr("enter {value} · {key} {other} · esc cancel").replace("{value}", &yes.to_lowercase()).replace("{key}", &answer_key(o).to_string()).replace("{other}", &o.to_lowercase()),
        None => tr("enter {value} · esc cancel").replace("{value}", &yes.to_lowercase()),
    }
}

/// The key that gives a sheet's second answer: its first letter.
pub fn answer_key(word: &str) -> char {
    word.chars().next().map_or(' ', |c| c.to_ascii_lowercase())
}

pub fn remove() -> &'static str {
    tr("Remove")
}

/// Why a picture picked for a profile's mark wasn't taken.
pub fn picture_error(e: nori_covers::PictureError) -> &'static str {
    match e {
        nori_covers::PictureError::TooLarge => tr("That picture is too large"),
        nori_covers::PictureError::Unreadable => tr("nori can't read that picture"),
        nori_covers::PictureError::NotKept => tr("The picture couldn't be saved"),
    }
}

/// A change to the saved profiles that couldn't be written: nothing changed.
pub fn profiles_unsaved() -> &'static str {
    tr("Could not save the profiles.")
}

/// Asks before removing `name`: a plugin, a repo, a profile or a group.
pub fn remove_asked(name: &str) -> String {
    tr("Remove {name}?").replace("{name}", name)
}

/// What a profile's icon is called on its picker, as Android calls it: its provider's mark by the provider's
/// name (`provider`), the letter by the picture in its place when the profile has one. The letter, the one
/// mark the terminal draws in characters, shows itself (`letter`) beside its name.
pub fn profile_icon_name(icon: nori_core::settings::ProfileIcon, provider: &str, picture: bool, letter: &str) -> String {
    use nori_core::settings::ProfileIcon;
    match icon {
        ProfileIcon::Picture => tr("Your picture").into(),
        ProfileIcon::Letter if picture => tr("Picture").into(),
        ProfileIcon::Letter => format!("{} · {letter}", tr("Letter")),
        ProfileIcon::Provider => provider.into(),
        ProfileIcon::Sing => tr("Singing").into(),
        ProfileIcon::Surprise => tr("Surprised").into(),
        ProfileIcon::Talking => tr("Talking").into(),
        ProfileIcon::LookUp => tr("Looking up").into(),
        ProfileIcon::Satisfied => tr("Smiling").into(),
        ProfileIcon::Think => tr("Thinking").into(),
    }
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

/// The button that says yes to [`download_ask`].
pub fn download() -> &'static str {
    tr("Download")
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

pub fn stop_all_button() -> &'static str {
    tr("Stop all")
}

/// The Downloads page's line while songs arrive: "34 of 412 · 3.2 MB/s · 12:34 left · c stops all".
pub fn downloads_head(n: &nori_core::transfers::Notice) -> String {
    let of = message(tr("{value1} of {value2}"), &[("value1", n.position.to_string()), ("value2", n.total.to_string())]);
    [of, numbers::speed(n.speed_bps, POINT), time_left(n.eta_s), tr("c stops all").into()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Under a list cut short: "380 more".
pub fn downloads_more(n: u32) -> String {
    tr_plural("downloads_more", n as u64, "%d more", "%d more")
}

pub fn retry_all() -> &'static str {
    tr("Retry all")
}

/// The share sheet: its title, how long its link works, and whether whoever opens it may download.
pub fn share_title() -> &'static str {
    tr("Share link")
}

pub fn share_lasts() -> &'static str {
    tr("Link works for")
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

pub fn share_downloads() -> &'static str {
    tr("Allow downloads")
}

pub fn share_in_nori() -> &'static str {
    tr("Open in nori")
}

/// The share sheet's keys, and the link's once made.
pub fn share_keys() -> &'static str {
    tr("← → how long · d downloads · n in nori · ⏎ makes the link")
}

pub fn share_link_keys() -> &'static str {
    tr("c copies the link · any other key closes")
}

pub fn share_failed() -> &'static str {
    tr("The server made no link")
}

/// A nori link opened to what this library does not hold.
pub fn shared_elsewhere(name: &str) -> String {
    tr("“{name}” isn’t in this library").replace("{name}", name)
}

/// The same, its public link opened in the browser instead.
pub fn shared_in_browser(name: &str) -> String {
    tr("“{name}” isn’t in this library. Opened in the browser.").replace("{name}", name)
}

/// Asks before removing `n` downloads, and what that does.
pub fn remove_downloads(n: usize) -> (String, &'static str) {
    let title = tr_plural("remove_downloads_title", n as u64, "Remove the download?", "Remove %d downloads?");
    let note = if n == 1 { tr("It no longer plays offline.") } else { tr("They no longer play offline.") };
    (title, note)
}

/// Asks before installing `name` at `version`.
pub fn install_version(name: &str, version: &str) -> String {
    message(tr("Install {name} {version}?"), &[("name", name.to_string()), ("version", version.to_string())])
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
        Some(name) => tr("From {name}, which keeps it up to date.").replace("{name}", &name.to_string()),
        None => tr("From nori's own repo, which keeps it up to date.").into(),
    }
}
pub fn installed_on() -> &'static str {
    tr("It turns on once installed.")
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
            "device-control" | "onboard-eq" => tr("a device control"),
            "notification" => tr("a notification control"),
            "hooks" | "deciders" | "slots" | "preparation" => tr("a playback helper"),
            _ => continue,
        };
        if !is.contains(&word) {
            is.push(word);
        }
    }
    let mut said = match is.len() {
        0 => String::new(),
        _ => tr("It's {value}.").replace("{value}", &is.join(", ")),
    };
    if overrides {
        said.push_str(if said.is_empty() { tr("It changes playback values.") } else { tr(" It changes playback values.") });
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
    if c.usb_writes {
        said.push(tr("Saves an EQ to them, once you confirm.").into());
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

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| tr("nori's own").into())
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

pub fn unsigned() -> &'static str {
    tr("Unsigned")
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
    tr("{done} Some of it was lost: {lost}.").replace("{done}", done).replace("{lost}", &lost.join(", "))
}

/// Why plugins are off at this start: the `names` of those nori stopped in, or none for a start that
/// didn't finish.
pub fn plugins_safe(safe: &nori_plugins::SafeStart, names: &[String]) -> String {
    match safe {
        nori_plugins::SafeStart::Crashed { .. } => tr("nori stopped while {value} was running. It's off now.").replace("{value}", &names.join(", ")),
        nori_plugins::SafeStart::AllOff => tr("nori didn't finish starting last time. Plugins are off until it starts again.").into(),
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
        HomeRow::Recent => tr("Recently played"),
        HomeRow::Newest => tr("Recently added"),
        HomeRow::NewReleases => tr("New releases"),
        HomeRow::Frequent => tr("Most played albums"),
        HomeRow::Starred => tr("Favorite albums"),
        HomeRow::Random => tr("Random"),
        HomeRow::Playlists => tr("Playlists"),
        HomeRow::TopSongs => tr("Most played songs"),
    }
}

/// The repeat mode `mode` as said when it is chosen.
pub fn repeat(mode: u8) -> &'static str {
    match mode {
        nori_core::rules::REPEAT_ONE => tr("Repeat one"),
        nori_core::rules::REPEAT_ALL => tr("Repeat all"),
        _ => tr("Repeat off"),
    }
}

/// A playback position or length in ms: "3:07".
pub fn clock(ms: i64) -> String {
    numbers::clock(ms / 1000, false)
}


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
/// A group's line saying whether its items show the member each comes from: picking it switches it.
pub fn sources_line(on: bool) -> String {
    format!("{} · {}", tr("Show source badges"), if on { tr("on") } else { tr("off") })
}

pub fn scrobbler_itself_line(name: &str, on: bool) -> String {
    message(tr("{name} · built in · {value}"), &[("name", name.to_string()), ("value", (if on { "on" } else { "off" }).to_string())])
}

/// A scrobbling account's line in its profile's list: picking it switches it.
pub fn scrobbler_line(a: &nori_core::settings::SavedScrobbler) -> String {
    format!("{} · {}", scrobbler_name(a), if a.on { tr("on") } else { tr("off") })
}

/// What field `field` of a `kind` account being added asks.
fn scrobbler_prompt(kind: nori_core::settings::ScrobblerKind, field: nori_core::scrobblers::ScrobblerField) -> &'static str {
    use nori_core::scrobblers::ScrobblerField;
    use nori_core::settings::ScrobblerKind;
    match (field, kind) {
        (ScrobblerField::Token, _) => tr("ListenBrainz user token (from listenbrainz.org/settings)"),
        (ScrobblerField::ApiKey, _) => tr("Last.fm API key (from last.fm/api/account/create)"),
        (ScrobblerField::Secret, _) => tr("Shared secret"),
        (ScrobblerField::User, _) => tr("User"),
        (ScrobblerField::Password, _) => tr("Password (signs in once; only the session is kept)"),
        (ScrobblerField::Address, ScrobblerKind::LibreFm) => tr("Address (enter for Libre.fm; another GNU FM server: its API address)"),
        (ScrobblerField::Address, _) => tr("Address (enter for ListenBrainz; Maloja, Koito: their ListenBrainz API address)"),
    }
}

/// What a `kind` account costs, where it does.
fn scrobbler_cost(kind: nori_core::settings::ScrobblerKind) -> Option<&'static str> {
    (kind == nori_core::settings::ScrobblerKind::LastFm).then_some(tr("needs Last.fm Pro"))
}

/// The kinds of account `profile` can add, to pick from.
pub fn scrobbler_kinds(profile: String) -> crate::app::Overlay {
    let options = nori_core::scrobblers::scrobbler_kinds()
        .into_iter()
        .map(|k| ([Some(scrobbler(k)), scrobbler_cost(k)].into_iter().flatten().collect::<Vec<_>>().join(" · "), k.id().to_string()))
        .collect();
    crate::app::Overlay::Picker { title: tr("Add a scrobbler").into(), options, sel: Default::default(), target: crate::app::Target::ScrobblerKind(profile) }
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
    let lines = vec![tr("Allow nori on {value} in your browser, then press enter.").replace("{value}", scrobbler(kind))];
    crate::app::Overlay::Confirm { scroll: 0, title: tr("Sign in on {value}").replace("{value}", scrobbler(kind)), lines, yes: tr("Done").into(), cmd, link: Some(page.into()), other: None }
}

/// Why a scrobbling service gave no page to allow nori on.
pub fn scrobbler_refused(e: &NetError) -> &'static str {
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
        _ => scrobbler_refused(e),
    }
}

/// A scrobbling account added, or why it wasn't.
pub fn scrobbler_added(r: &Result<nori_core::settings::SavedScrobbler, NetError>) -> String {
    match r {
        Ok(a) => tr("{value} added").replace("{value}", &(scrobbler_name(a)).to_string()),
        Err(e) => scrobbler_refused(e).into(),
    }
}

/// What the settings call those an account may act as.
pub fn identities_title(kind: nori_core::providers::IdentityKind) -> &'static str {
    match kind {
        nori_core::providers::IdentityKind::Channel => tr("Channel"),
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
    tr("Could not switch: {e}").replace("{e}", e)
}

/// "12 s left", "1:30 left"; empty when not known.
fn time_left(s: i64) -> String {
    match s {
        ..0 => String::new(),
        0..60 => tr("{s} s left").replace("{s}", &s.to_string()),
        _ => tr("{value} left").replace("{value}", &numbers::clock(s, false)),
    }
}

/// What the downloads are doing, for the line along the bottom: what works on what, and what is left.
pub fn progress(p: &nori_core::transfers::Progress) -> (String, String) {
    use nori_core::transfers::{NoticeKind, Progress};
    match p {
        Progress::Fetching(n) => {
            let what = match n.kind {
                NoticeKind::Waiting => message(tr("Waiting for a network · {value1} of {value2}"), &[("value1", n.position.to_string()), ("value2", n.total.to_string())]),
                NoticeKind::OneNamed => tr("Downloading “{name}”").replace("{name}", &n.current),
                NoticeKind::One => tr_plural("said_downloading", 1, "Downloading 1 song", "Downloading %d songs"),
                NoticeKind::Many if !n.label.is_empty() => message(tr("Downloading “{value1}” · {value2} of {value3}"), &[("value1", n.label.to_string()), ("value2", n.position.to_string()), ("value3", n.total.to_string())]),
                NoticeKind::Many => message(tr("Downloading {value1} of {value2}"), &[("value1", n.position.to_string()), ("value2", n.total.to_string())]),
            };
            (what, time_left(n.eta_s))
        }
        Progress::Processing { work: w, .. } => {
            let what = if w.lyrics > 0 {
                tr("Finding lyrics for {value}").replace("{value}", &count(w.lyrics as u64, "song", "songs"))
            } else if w.analysing > 0 {
                tr("Analyzing {value}").replace("{value}", &count(w.analysing as u64, "song", "songs"))
            } else {
                tr("Detecting beats for {value}").replace("{value}", &count(w.beats as u64, "song", "songs"))
            };
            (what, time_left(w.eta_s))
        }
    }
}

/// "1 song", "12 songs".
pub fn count(n: u64, one: &str, many: &str) -> String {
    match (one, many) {
        ("song", "songs") => tr_plural("songs", n, "1 song", "%d songs"),
        ("album", "albums") => tr_plural("albums", n, "1 album", "%d albums"),
        ("release", "releases") => tr_plural("releases", n, "1 release", "%d releases"),
        ("artist", "artists") => tr_plural("settings_artists", n, "1 artist", "%d artists").replace("%1$d", &n.to_string()),
        ("plugin", "plugins") => tr_plural("plugins_repo_count", n, "1 plugin", "%d plugins").replace("%1$d", &n.to_string()),
        ("download", "downloads") => tr_plural("settings_stored_downloads", n, "1 download", "%d downloads").replace("%1$d", &n.to_string()),
        ("playlist", "playlists") => tr_plural("playlists", n, "1 playlist", "%d playlists"),
        ("folder", "folders") => tr_plural("folders", n, "1 folder", "%d folders"),
        _ => format!("{n} {}", if n == 1 { one } else { many }),
    }
}

/// A list's caption: "12 songs · 48:10".
/// Where what plays next comes from.
pub fn queue_from(album: &str) -> String {
    tr("From {album}").replace("{album}", album)
}

/// What plays next in the queue: "8 songs · 32:10", the length only when known; nothing for no songs.
/// The queue played before this one, in the queue's own panel.
pub fn previous_queue(songs: u32) -> String {
    format!("{} · {}", tr("Previous queue"), count(songs as u64, "song", "songs"))
}

pub fn queue_next(songs: u32, seconds: u64) -> String {
    match (songs, seconds) {
        (0, _) => String::new(),
        (n, 0) => count(n as u64, "song", "songs"),
        (n, s) => songs_caption(n, s),
    }
}

pub fn songs_caption(count: u32, seconds: u64) -> String {
    format!("{} · {}", self::count(count as u64, "song", "songs"), numbers::clock(seconds as i64, false))
}

pub fn folder_title(name: &str) -> String {
    if name.trim().is_empty() { tr("Folder").into() } else { name.to_string() }
}

pub fn folder_caption(folders: usize, songs: usize, seconds: u64) -> String {
    let mut parts = Vec::new();
    if folders > 0 {
        parts.push(count(folders as u64, "folder", "folders"));
    }
    if songs > 0 {
        parts.push(count(songs as u64, "song", "songs"));
        if seconds > 0 {
            parts.push(numbers::clock(seconds as i64, false));
        }
    }
    parts.join(" · ")
}

/// A song's album as the player names it: "Single" for one that has none but a release to open.
pub fn album<'a>(name: &'a str, id: Option<&str>) -> &'a str {
    if name.is_empty() && id.is_some() { tr("Single") } else { name }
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
    if d.filling {
        return String::new();
    }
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

/// A playlist page's caption: "12 songs · 48:10"; while the rest of its songs come, as many as it has and
/// "more on the way".
pub fn playlist_caption(d: &PlaylistDetail) -> String {
    match d.filling {
        true => tr("{caption} · more on the way").replace("{caption}", &count(d.total as u64, "song", "songs")),
        false => songs_caption(d.total, d.seconds),
    }
}

/// Beside a playlist's name: "12 songs", or its own line (a provider's, who made it) when not counted.
pub fn playlist_line(p: &Playlist) -> String {
    match (p.song_count, &p.comment) {
        (Some(n), _) => count(n as u64, "song", "songs"),
        (None, line) => line.clone().unwrap_or_default(),
    }
}

/// Under an artist's name: "12 albums".
pub fn albums(n: u32) -> String {
    count(n as u64, "album", "albums")
}

/// "1 artist", "8 artists": a genre's or a decade's Artists view.
pub fn artists(n: u32) -> String {
    tr_plural("artists", n as u64, "1 artist", "%d artists")
}

/// How far the lyrics are nudged: "+0.5 s".
pub fn nudge(ms: i64) -> String {
    format!("{} s", numbers::nudge(ms, POINT))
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

/// Which side a parametric band is heard on.
pub fn band_side(channel: nori_core::settings::BandChannel) -> &'static str {
    use nori_core::settings::BandChannel as C;
    match channel {
        C::Both => tr("both sides"),
        C::Left => tr("left only"),
        C::Right => tr("right only"),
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
    let width = if matches!(b.kind, K::LowShelfSlope | K::HighShelfSlope) { tr("slope") } else { "Q" };
    let gain = if b.kind.uses_gain() { tr("  {value} dB").replace("{value}", &(numbers::signed_db(b.gain_db, POINT)).to_string()) } else { String::new() };
    format!("{}{gain}  ·  {}  ·  {width} {}  ·  {}", numbers::hz(b.freq, POINT), band_kind(b.kind), numbers::fixed(b.q as f64, 2, false, POINT), band_side(b.channel))
}

/// What the curve's keys and clicks do, under it.
pub fn eq_curve_keys(graphic: bool) -> &'static str {
    if graphic {
        tr("↑ ↓ level · drag a point")
    } else {
        tr("↑ ↓ level · [ ] frequency · { } width · t kind · c side · d remove · click the curve to add")
    }
}

/// A band's label: its frequency and its mark ("1k L", "63 low shelf").
pub fn band(freq: f32, mark: BandMark) -> String {
    let mark = match mark {
        BandMark::None => "",
        BandMark::Left => " L",
        BandMark::Right => " R",
        BandMark::LowShelf => tr(" low shelf"),
        BandMark::HighShelf => tr(" high shelf"),
        BandMark::NoGain => tr(" filter"),
    };
    format!("{}{mark}", numbers::hz(freq, POINT))
}

/// "Pre-amp -3.5 dB (automatic)".
pub fn preamp(db: f32, automatic: bool) -> String {
    message(tr("{value1} dB{value2}"), &[("value1", (numbers::signed_db(db, POINT)).to_string()), ("value2", (if automatic { " (automatic)" } else { "" }).to_string())])
}

/// "center", "L 30%", "R 5%".
pub fn balance(balance: f32) -> String {
    if balance == 0.0 {
        return tr("center").into();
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
        LyricsOrigin::Plugin { id } => return plugin_name(id).unwrap_or_else(|| id.clone()),
    };
    said.to_string()
}

/// The credit line for lyrics from a lyrics service: "LRCLIB", "LRCLIB · not timed".
pub fn lyrics_credit(origin: &LyricsOrigin, synced: bool, plugin_name: &dyn Fn(&str) -> Option<String>) -> String {
    let source = lyrics_origin(origin, plugin_name);
    if synced { source } else { tr("{source} · not timed").replace("{source}", &source.to_string()) }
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

/// Why nothing on the equalizer screen reaches the sound.
pub fn eq_bypass(why: EqBypass) -> &'static str {
    match why {
        EqBypass::BitPerfect => tr("Bit-perfect USB output is active, so nothing here touches the audio."),
        EqBypass::Output => tr("EQ and effects are bypassed. Turn off bypass in Settings › Sound › Advanced."),
    }
}

pub fn analyze() -> &'static str {
    tr("Analyze")
}

/// The question when downloaded songs are offered an analysis: its title, and its lines.
pub fn analysis_offer(o: &nori_core::automix::AnalysisOffer) -> (String, Vec<String>) {
    use nori_core::automix::AnalysisReason;
    let title = tr_plural("analysis_offer_title", o.songs as u64, "Analyze %d downloaded song?", "Analyze %d downloaded songs?");
    let why = match o.reason {
        AnalysisReason::TurnedOn => tr("AutoMix mixes songs best once they are analyzed."),
        AnalysisReason::Changed => tr("AutoMix's analysis changed in this update."),
    };
    let cost = if o.heavy { tr("It takes {value} and uses a lot of battery, so it is best while charging.") } else { tr("It takes {value}.") }.replace("{value}", &about(o.minutes));
    (title, vec![why.into(), cost, tr("Otherwise each is analyzed when it plays.").into()])
}

/// "about 5 min", "about 1 h 20 min".
fn about(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => tr("under a minute").into(),
        (0, m) => tr("about {m} min").replace("{m}", &m.to_string()),
        (h, 0) => tr("about {h} h").replace("{h}", &h.to_string()),
        (h, m) => message(tr("about {h} h {m} min"), &[("h", h.to_string()), ("m", m.to_string())]),
    }
}

/// How far a sync of the library is: "Reading files: 21250 of 92925 (23%)" for a library of files,
/// "Updating the offline index: 12500 of 87431 songs (14%)" for a server's, "Updating the offline
/// index: 12500 songs" for one that can't say how many it has.
pub fn sync_line(p: nori_core::providers::local::SyncProgress) -> String {
    use nori_core::providers::local::SyncUnit;
    let (Some(of), Some(percent)) = (p.of, p.percent()) else {
        return match p.unit {
            SyncUnit::Files => message(tr("Reading files: {read}"), &[("read", p.read.to_string())]),
            SyncUnit::Songs => message(tr("Updating the offline index: {songs}"), &[("songs", tr_plural("songs", u64::from(p.read), "1 song", "%d songs"))]),
        };
    };
    let template = match p.unit {
        SyncUnit::Files => tr("Reading files: {read} of {of} ({percent}%)"),
        SyncUnit::Songs => tr("Updating the offline index: {read} of {of} songs ({percent}%)"),
    };
    message(template, &[("read", p.read.to_string()), ("of", of.to_string()), ("percent", percent.to_string())])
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
        E::SignIn => tr("Sign in to play."),
        E::Other => tr("Playback failed. Try playing the song again."),
    }
}

pub fn loading() -> &'static str {
    tr("Loading…")
}

pub fn loading_playlists() -> &'static str {
    tr("Loading playlists…")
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

/// A server or network failure in actionable words.
pub fn net_error(e: &NetError) -> String {
    let said = match e {
        NetError::Transport { kind, .. } => match kind {
            FailureKind::Metered => tr("This server is set to Wi-Fi only"),
            FailureKind::UnknownHost => tr("Server not found. Check the address."),
            FailureKind::Connect => tr("Nothing is answering at that address. Is the port right, and is the server running?"),
            FailureKind::Timeout => tr("The server did not answer in time."),
            FailureKind::Tls => {
                tr("The server's certificate was not accepted. If it is self-signed, turn on \"Self-signed certificate\"; if it needs a client certificate, import one.")
            }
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
        NetError::PlaylistChanged => tr("This playlist changed. Reopen it and try again."),
        NetError::LibraryUnconfirmed => tr("The device with the files didn’t confirm the change."),
        NetError::Api { reason, .. } => return reason.clone(),
        NetError::Parse { .. } => tr("That address answered, but not as expected. Check the URL (and any reverse-proxy path)."),
        NetError::Db { reason } => return tr("database: {reason}").replace("{reason}", &reason.to_string()),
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
        crate::app::SearchTitle::Top => tr("Top result"),
        crate::app::SearchTitle::Kind(SearchKind::Songs) => tr("Songs"),
        crate::app::SearchTitle::Kind(SearchKind::Albums) => tr("Albums"),
        crate::app::SearchTitle::Kind(SearchKind::Artists) => tr("Artists"),
        crate::app::SearchTitle::Kind(SearchKind::Playlists) => tr("Playlists"),
        crate::app::SearchTitle::Recent => tr("Recent searches"),
        crate::app::SearchTitle::Genres => tr("Genres"),
        crate::app::SearchTitle::Decades => tr("Decades"),
    }
}

/// The decades, as a heading.
pub fn decades() -> &'static str {
    tr("Decades")
}

/// A decade by its first year: "1990s".
pub fn decade(start: u32) -> String {
    tr("%1$ds").replace("%1$d", &start.to_string())
}

pub fn all_genres() -> &'static str {
    tr("All genres")
}

pub fn search_all() -> &'static str {
    tr("All")
}

pub fn download_kind(kind: nori_core::library::DownloadKind) -> &'static str {
    use nori_core::library::DownloadKind;
    match kind {
        DownloadKind::Albums => tr("Albums"),
        DownloadKind::Artists => tr("Artists"),
        DownloadKind::Songs => tr("Songs"),
        DownloadKind::Playlists => tr("Playlists"),
    }
}

/// The server search failed; the offline results stay.
pub fn search_fallback(reason: Option<&str>) -> String {
    match reason {
        Some(r) => tr("Server search failed: {r} — showing offline results").replace("{r}", r),
        None => tr("Server search failed — showing offline results").into(),
    }
}

// ---- other devices and jams ----

/// The keys the bottom line shows, as (key, what it does, a word of the catalog), by what has them.
pub mod hints {
    type Hints = &'static [(&'static str, &'static str)];
    pub const FILES_AWAY: Hints = &[("C", "Devices"), ("9", "Settings"), ("?", "keys")];
    pub const HOME: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play"), ("/", "search"), ("1-9", "go"), ("F", "player"), ("?", "keys")];
    pub const LIBRARY: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play"), ("[ ]", "section"), ("/", "filter"), ("F", "player"), ("?", "keys")];
    pub const ALBUMS: Hints = &[("enter", "open"), ("m", "menu"), ("S", "sort"), ("V", "↑↓"), ("T", "filter"), ("[ ]", "section"), ("/", "find"), ("F", "player"), ("?", "keys")];
    pub const SORTED: Hints = &[("enter", "open"), ("m", "menu"), ("S", "sort"), ("T", "filter"), ("[ ]", "section"), ("/", "find"), ("F", "player"), ("?", "keys")];
    pub const ALL: Hints = &[("enter", "open"), ("m", "menu"), ("S", "sort"), ("V", "↑↓"), ("[ ]", "section"), ("/", "search"), ("F", "player"), ("?", "keys")];
    pub const OFFER: Hints = &[("enter", "resume"), ("d", "close"), ("/", "search"), ("1-9", "go"), ("?", "keys")];
    pub const HISTORY: Hints = &[("enter", "play"), ("m", "menu"), ("#", "listening stats"), ("c", "clear"), ("?", "keys")];
    pub const STATS: Hints = &[("[ ]", "period"), ("*", "this device, all devices"), ("↑ ↓", "scroll"), ("esc", "back"), ("?", "keys")];
    pub const RECENT_STATS: Hints = &[("*", "this device, all devices"), ("↑ ↓", "scroll"), ("esc", "back"), ("?", "keys")];
    pub const PAGE: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("X", "shuffle"), ("f", "favorite"), ("esc", "back"), ("?", "keys")];
    /// A genre's or a decade's page showing the Library's Albums, Artists or Songs, with their keys.
    pub const SCOPE_ALBUMS: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play all"), ("S", "sort"), ("V", "↑↓"), ("T", "filter"), ("/", "find"), ("[ ]", "view"), ("esc", "back"), ("?", "keys")];
    pub const SCOPE_SORTED: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play all"), ("S", "sort"), ("T", "filter"), ("/", "find"), ("[ ]", "view"), ("esc", "back"), ("?", "keys")];
    pub const SCOPE_ARTISTS: Hints = &[("enter", "open"), ("m", "menu"), ("x", "play all"), ("S", "sort"), ("/", "find"), ("[ ]", "view"), ("esc", "back"), ("?", "keys")];
    pub const SCOPE_SONGS: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("S", "sort"), ("T", "filter"), ("/", "find"), ("[ ]", "view"), ("esc", "back"), ("?", "keys")];
    /// A playlist's page, its order changed as the Library's lists change theirs; a long one also filters.
    pub const PLAYLIST: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("X", "shuffle"), ("S", "sort"), ("V", "↑↓"), ("esc", "back"), ("?", "keys")];
    pub const FILTERED_PLAYLIST: Hints = &[("enter", "play"), ("m", "menu"), ("x", "play all"), ("S", "sort"), ("V", "↑↓"), ("/", "filter"), ("esc", "back"), ("?", "keys")];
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
    pub const YOUR_DEVICES: Hints = &[("enter", "switch or open"), ("← →", "change"), ("esc", "back"), ("?", "keys")];
    /// A device of the group on Your devices: this computer, then another.
    pub const THIS_DEVICE_ROW: Hints = &[("enter", "rename"), ("esc", "back"), ("?", "keys")];
    pub const GROUP_DEVICE_ROW: Hints = &[("enter", "rename"), ("d", "remove"), ("esc", "back"), ("?", "keys")];
    pub const SETTINGS: Hints = &[("enter", "switch"), ("← →", "change"), ("[ ]", "group"), ("?", "keys")];
    pub const PROFILE_ROW: Hints = &[("enter", "edit"), ("e", "rename"), ("i", "icon"), ("a", "to a group"), ("m", "menu"), ("d", "remove"), ("K J", "move"), ("[ ]", "group"), ("?", "keys")];
    pub const GROUP_ROW: Hints = &[("enter", "menu"), ("← →", "shut, open"), ("e", "rename"), ("i", "icon"), ("m", "menu"), ("d", "remove"), ("K J", "move"), ("[ ]", "group"), ("?", "keys")];
    pub const SUPPORT: Hints = &[("↑ ↓", "choose"), ("← →", "change"), ("enter", "type, pick or give"), ("R", "ask again"), ("esc", "back"), ("?", "keys")];
    pub const EQUALIZER: Hints = &[("← →", "choose"), ("↑ ↓", "change"), ("enter", "switch"), ("d", "remove a band"), ("?", "keys")];
    pub const DOWNLOADS: Hints = &[("enter", "play"), ("d", "remove"), ("esc", "back"), ("?", "keys")];
    pub const PLAYING: Hints = &[("space", "play"), ("n p", "next, previous"), ("m", "menu"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const QUEUE: Hints = &[("enter", "play"), ("d", "remove"), ("c", "clear"), ("w", "save"), ("K J", "move"), ("s r", "shuffle, repeat"), ("tab", "panel"), ("esc", "back")];
    pub const LYRICS: Hints = &[("enter", "play from the line"), ("[ ]", "timing"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const DEVICES: Hints = &[("enter", "play there"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const DEVICE_MENU: Hints = &[("enter", "play there"), ("m", "menu"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const DEVICE_LINK: Hints = &[("enter", "choose"), ("esc", "back")];
    pub const DEVICE_CHOICE: Hints = &[("↑ ↓", "choose"), ("enter", "switch"), ("esc", "back")];
    pub const DEVICE_OPEN: Hints = &[("enter", "open"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    pub const DEVICE_SWITCH: Hints = &[("enter", "switch"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
    /// The repair notice's.
    pub const NOTICE: Hints = &[("esc", "close")];
}

pub fn listen_now() -> &'static str {
    tr("Listen now")
}
pub fn show_all() -> &'static str {
    tr("Show all")
}
pub fn play() -> &'static str {
    tr("Play")
}
pub fn shuffle() -> &'static str {
    tr("Shuffle")
}
pub fn clear() -> &'static str {
    tr("Clear")
}
/// The queue's autofill pill.
pub fn autoplay() -> &'static str {
    tr("Autoplay")
}
/// In the queue's head: the whole queue into a playlist.
pub fn save() -> &'static str {
    tr("Save")
}
pub fn up_next() -> &'static str {
    tr("Playing next")
}
pub fn back() -> &'static str {
    tr("Back")
}
pub fn volume() -> &'static str {
    tr("Volume")
}
pub fn nothing_playing() -> &'static str {
    tr("Nothing playing")
}
/// Beside a provider's song: playing it makes the server fetch it.
pub fn remote() -> &'static str {
    tr("remote")
}
pub fn offline() -> &'static str {
    tr("offline")
}
pub fn unreachable() -> &'static str {
    tr("unreachable")
}

pub fn sort_by() -> &'static str {
    tr("Sort by")
}
/// Over a list showing only the favorites.
pub fn favorites_only() -> &'static str {
    tr("Favorites only")
}
pub fn filter_albums() -> &'static str {
    tr("Filter albums")
}
pub fn filter_songs() -> &'static str {
    tr("Filter songs")
}
pub fn filter_values() -> &'static str {
    tr("Filter values")
}
pub fn clear_filters() -> &'static str {
    tr("Clear filters")
}
pub fn any() -> &'static str {
    tr("Any")
}
pub fn compilations() -> &'static str {
    tr("Compilations")
}
pub fn not_compilations() -> &'static str {
    tr("Not compilations")
}
pub fn no_metadata_filters() -> &'static str {
    tr("No metadata filters in this library")
}
pub fn my_playlists() -> &'static str {
    tr("My playlists")
}
pub fn shared_playlists() -> &'static str {
    tr("Shared playlists")
}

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
        out.push(if c { tr("Compilations") } else { tr("Not compilations") }.into());
    }
    out
}
pub fn for_you() -> &'static str {
    tr("For you")
}
pub fn save_as_playlist() -> &'static str {
    tr("Save as playlist")
}
/// What a group is, under its name as it is asked.
pub fn new_group_how() -> &'static str {
    tr("Open the group and choose Add profile.")
}

/// What a part of a profile's form is called.
pub fn form_group(g: nori_core::providers::FieldGroup) -> &'static str {
    use nori_core::providers::FieldGroup::*;
    match g {
        Profile => tr("Profile"),
        Server => tr("Server"),
        Account => tr("Account"),
        Security => tr("Security"),
        Network => tr("Network"),
    }
}

pub fn new_playlist() -> &'static str {
    tr("New playlist")
}

/// A playlist the picker offers: its name and what it has of the `asked` songs (its song count when none).
pub fn playlist_choice(c: &nori_core::menus::PlaylistChoice, asked: usize, source_name: impl Fn(&Option<String>) -> String) -> String {
    let asked = asked as u32;
    let holds = match (&c.refused, c.holds) {
        (Some(nori_core::menus::PlaylistRefusal::OtherSource { source }), _) => return message(tr("{value1} · only songs from {value2}"), &[("value1", c.playlist.name.to_string()), ("value2", (source_name(source)).to_string())]),
        (None, holds) => holds,
    };
    let holds = match holds {
        0 => c.playlist.song_count.map(|n| count(n as u64, "song", "songs")).unwrap_or_default(),
        h if h == asked && asked == 1 => tr("has it ✓").into(),
        h if h == asked => tr("has all {asked} ✓").replace("{asked}", &asked.to_string()),
        h => message(tr("has {h} of {asked}"), &[("h", h.to_string()), ("asked", asked.to_string())]),
    };
    format!("{} · {holds}", c.playlist.name)
}
pub fn add_to_playlist() -> &'static str {
    tr("Add to playlist")
}
pub fn sleep_timer() -> &'static str {
    tr("Sleep timer")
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
pub fn more() -> &'static str {
    tr("More")
}

/// Songs added to a playlist: "Added to Road trip".
pub fn added_to(name: &str) -> String {
    tr("Added to {name}").replace("{name}", name)
}

/// A line of the song menu, as the phone words it.
pub fn song_action(a: &nori_core::menus::SongAction) -> String {
    use nori_core::menus::SongAction;
    match a {
        SongAction::Favourite { on: true } => tr("Add to favorites").into(),
        SongAction::Favourite { on: false } => tr("Remove from favorites").into(),
        SongAction::PlayNext => tr("Play next").into(),
        SongAction::PlayOriginal => tr("Play original").into(),
        SongAction::AddToQueue => tr("Add to queue").into(),
        SongAction::AddToPlaylist => tr("Add to playlist").into(),
        SongAction::RemoveDownload => tr("Remove download").into(),
        SongAction::StopDownload => tr("Stop download").into(),
        SongAction::Download => tr("Download").into(),
        SongAction::GoToAlbum { .. } => tr("Go to album").into(),
        SongAction::GoToArtist { name, named: true, .. } => tr("Go to {name}").replace("{name}", &name.to_string()),
        SongAction::GoToArtist { .. } => tr("Go to artist").into(),
        SongAction::AddToLibrary => tr("Add to library").into(),
        SongAction::Lyrics => tr("Lyrics timing").into(),
        SongAction::SleepTimer => tr("Sleep timer").into(),
        SongAction::Radio => tr("Instant mix").into(),
        SongAction::ExcludeFromMixes { on: true } => tr("Exclude from mixes").into(),
        SongAction::ExcludeFromMixes { on: false } => tr("Include in mixes").into(),
        SongAction::Share => tr("Share link").into(),
        SongAction::Details => tr("Details").into(),
    }
}

/// A line of a menu that is not the song's own.
pub fn menu_act(a: &crate::menu::MenuAct, missing: usize) -> String {
    use crate::menu::MenuAct;
    match a {
        MenuAct::Song(s) => song_action(s),
        MenuAct::Play | MenuAct::PlayPage => tr("Play").into(),
        MenuAct::PlayNext => tr("Play next").into(),
        MenuAct::AddAlbumToPlaylist => add_to_playlist().into(),
        MenuAct::AddToQueue => tr("Add to queue").into(),
        MenuAct::ShufflePage => tr("Shuffle").into(),
        MenuAct::SaveMix => tr("Save as playlist").into(),
        MenuAct::Page(p) => page_action(*p, missing),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveUp) => tr("Move up").into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveDown) => tr("Move down").into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::Remove) => tr("Remove from playlist").into(),
        MenuAct::EditPlaylist => edit_playlist().into(),
        MenuAct::CopyM3u => tr("Copy M3U").into(),
        MenuAct::DeletePlaylist => tr("Delete playlist").into(),
        MenuAct::DeleteStation(_) => tr("Delete").into(),
        MenuAct::Plugin(e, v) if e.scale > 0 => format!("{}  {}{}", e.label, "★".repeat(*v as usize), "☆".repeat(e.scale.saturating_sub(*v) as usize)),
        MenuAct::Plugin(e, _) => e.label.clone(),
    }
}

pub fn edit_playlist() -> &'static str {
    tr("Edit playlist")
}
pub fn moved() -> &'static str {
    tr("Moved")
}

/// A song taken out of a playlist: "Removed from Road trip".
pub fn removed_from(name: &str) -> String {
    tr("Removed from {name}").replace("{name}", name)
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

/// A picked file's list, to choose: its name and how many songs it has.
pub fn import_list_line(list: &nori_core::m3u::ImportList) -> String {
    format!("{} · {}", import_name(list), count(list.songs.len() as u64, "song", "songs"))
}

/// How far looking for an import's songs is and about how long the rest takes (`seconds_left`), then how
/// many were found; and that Spotify gave only part of the list.
pub fn import_caption(r: &nori_core::m3u::ImportReview, seconds_left: Option<u32>) -> String {
    let songs = r.picks.len().to_string();
    let found = match r.looked() < r.picks.len() {
        true => {
            let finding = tr("Finding songs: {looked} of {songs}").replace("{looked}", &r.looked().to_string()).replace("{songs}", &songs);
            match seconds_left.map(|s| time_left(s.into())) {
                Some(left) => format!("{finding} · {left}"),
                None => finding,
            }
        }
        false => tr("{found} of {songs} found").replace("{found}", &r.found().to_string()).replace("{songs}", &songs),
    };
    if r.cut { format!("{found} · {}", tr("Spotify gave only the first {songs} songs.").replace("{songs}", &songs)) } else { found }
}

pub fn import_file_empty() -> &'static str {
    tr("No playlists in this file")
}

pub fn not_found() -> &'static str {
    tr("Not found")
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

pub fn done() -> &'static str {
    tr("Done")
}

pub fn syncing() -> &'static str {
    tr("Syncing…")
}

pub fn sync_unreadable() -> &'static str {
    tr("Its link no longer shows this playlist")
}

pub fn sync_failed(e: &str) -> String {
    tr("The playlist could not be synced: {e}").replace("{e}", e)
}

pub fn create_playlist() -> &'static str {
    tr("Create playlist")
}

/// A playlist made: "Created nori discover".
pub fn created(name: &str) -> String {
    tr("Created {name}").replace("{name}", name)
}

/// One of a page's head's actions, as the phone words it.
pub fn page_action(a: nori_core::menus::PageAction, missing: usize) -> String {
    use nori_core::menus::{DownloadAct, PageAction};
    match a {
        PageAction::Download { act: DownloadAct::All } => tr("Download").into(),
        PageAction::Download { act: DownloadAct::Missing } => tr("Download the other {missing}").replace("{missing}", &missing.to_string()),
        PageAction::Download { act: DownloadAct::Stop } => tr("Stop download").into(),
        PageAction::Download { act: DownloadAct::Remove } => tr("Remove downloads").into(),
        PageAction::DownloadEverything => tr("Download everything").into(),
        PageAction::AddToQueue => tr("Add to queue").into(),
        PageAction::InstantMix => tr("Instant mix").into(),
        PageAction::Refresh => tr("New mix").into(),
        PageAction::Edit => tr("Edit").into(),
        PageAction::Update => tr("Sync").into(),
        PageAction::Share => tr("Share link").into(),
    }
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
pub fn continue_label() -> &'static str {
    tr("Continue")
}
pub fn resume() -> &'static str {
    tr("Resume")
}
pub fn close() -> &'static str {
    tr("Close")
}

/// Where the offered queue stands: "Artist · 3 of 12".
pub fn offer_place(artist: &str, at: u32, of: usize) -> String {
    message(tr("{artist} · {at} of {of}"), &[("artist", artist.to_string()), ("at", at.to_string()), ("of", of.to_string())])
}

/// A For you mix's name, as its line and its page say it.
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

/// One of `browse::song_sorts`, by its name.
pub fn song_sort(name: &str) -> &'static str {
    match name {
        "ARTIST" => tr("Artist"),
        "ALBUM" => tr("Album"),
        "YEAR" => tr("Year"),
        "ADDED" => tr("Added"),
        "RECENT" => tr("Played"),
        "PLAYS" => tr("Most played"),
        "LONGEST" => tr("Longest"),
        _ => tr("Title"),
    }
}

/// One of `browse::artist_sorts`.
pub fn artist_sort(sort: nori_core::browse::ArtistSort) -> &'static str {
    use nori_core::browse::ArtistSort;
    match sort {
        ArtistSort::ByName => tr("Name"),
        ArtistSort::Recent => tr("Played"),
        ArtistSort::Frequent => tr("Most played"),
        ArtistSort::Favorite => tr("Favorites"),
    }
}

/// One of `browse::playlist_sorts`.
pub fn playlist_sort(sort: nori_core::browse::PlaylistSort) -> &'static str {
    use nori_core::browse::PlaylistSort;
    match sort {
        PlaylistSort::ByName => tr("Name"),
        PlaylistSort::Recent => tr("Played"),
        PlaylistSort::Favorite => tr("Favorites"),
    }
}

/// One of the orders of a playlist's own songs (`browse::PlaylistSongSort`).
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

pub fn listening_stats() -> &'static str {
    tr("Listening stats")
}
pub fn clear_history() -> &'static str {
    tr("Clear history")
}
pub fn when_you_listen() -> &'static str {
    tr("When you listen")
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

/// Whose plays the listening stats count, as their choice names it.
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

pub fn stats_headline(p: &nori_core::browse::StatsPage) -> String {
    let time = stats_duration(p.stats.listened_ms, p.source == nori_core::browse::StatsSource::ServerAccount);
    if time.is_empty() { tr("plays on your server account").into() } else { tr("plays · {value} listened").replace("{value}", &time) }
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

/// "Most around 21:00, mostly on Fridays"; none when nothing was played.
pub fn stats_habit(p: &nori_core::browse::StatsPage) -> Option<String> {
    let hour = p.busiest_hour?;
    let weekdays = [tr("Mondays"), tr("Tuesdays"), tr("Wednesdays"), tr("Thursdays"), tr("Fridays"), tr("Saturdays"), tr("Sundays")];
    Some(match p.busiest_weekday.and_then(|d| weekdays.get(d as usize)) {
        Some(day) => message(tr("Most around {hour}:00, mostly on {day}"), &[("hour", hour.to_string()), ("day", day.to_string())]),
        None => tr("Most around {hour}:00").replace("{hour}", &hour.to_string()),
    })
}

/// What a number of the listening stats counts.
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

/// A place at the top of the library's sections.
pub fn place(p: crate::app::Place) -> &'static str {
    use crate::app::Place;
    match p {
        Place::Favorites => tr("Favorites"),
        Place::Downloads => tr("Downloads"),
        Place::History => tr("History"),
        Place::Shuffle => tr("Shuffle"),
        Place::NewStation => tr("New station"),
    }
}

/// A switch's state.
pub fn on_off(on: bool) -> &'static str {
    if on { tr("On") } else { tr("Off") }
}

/// The repeat mode `mode` as the queue's head and the song playing say it.
pub fn repeat_word(mode: u8) -> &'static str {
    match mode {
        nori_core::rules::REPEAT_ONE => tr("Repeat one"),
        _ => tr("Repeat"),
    }
}

/// The server did not answer: what the page shows instead.
pub fn stored_only(e: &str) -> String {
    tr("{e} · showing what is stored · R tries again").replace("{e}", e)
}

/// Where this computer plays, as the phone names an output (`outputs::output_look`): the device's own name,
/// or what it is; this computer while the system's default is unnamed.
pub fn output_name(output: &str) -> String {
    use nori_core::profiles::OutputPort;
    if output.is_empty() {
        return tr("This computer").into();
    }
    let look = nori_core::outputs::output_look(output.to_string());
    let name = look.name.filter(|n| !n.is_empty());
    match look.port {
        OutputPort::Speaker => tr("Phone speaker").into(),
        OutputPort::Wired => tr("Wired headphones").into(),
        OutputPort::Usb => name.unwrap_or_else(|| "DAC".into()),
        OutputPort::Bluetooth => name.unwrap_or_else(|| tr("device").into()),
        OutputPort::Other => name.unwrap_or_else(|| tr("Other output").into()),
    }
}

/// The account's session ended at the source called `name`.
pub fn signed_out_again(name: &str) -> String {
    tr("{name} signed you out. Sign in again to see your library and likes.").replace("{name}", name)
}
/// The source called `name` refuses to play without an account.
pub fn account_needed(name: &str) -> String {
    tr("{name} is blocking playback without an account.").replace("{name}", name)
}
pub fn sign_in_why() -> &'static str {
    tr("See your own Home, your library and your likes. Music plays without it too.")
}
pub fn sign_in_keys() -> &'static str {
    tr("enter sign in · p paste cookies · esc close")
}
pub fn sign_in_keys_ended() -> &'static str {
    tr("enter sign in · p paste cookies · d don't show again · esc close")
}
pub fn signed_in_keys() -> &'static str {
    tr("enter sign out · esc close")
}
pub fn sign_in_code_keys() -> &'static str {
    tr("enter get a code · w sign-in window · p paste cookies · esc close")
}
pub fn sign_in_code_keys_ended() -> &'static str {
    tr("enter get a code · w sign-in window · p paste cookies · d don't show again · esc close")
}
pub fn code_asking() -> &'static str {
    tr("Getting a code…")
}
/// Where a code is allowed, at the source called `name`.
pub fn code_how(name: &str) -> String {
    tr("Open this page in a browser where you're signed in to {name}, and allow nori:").replace("{name}", name)
}
pub fn code_waiting() -> &'static str {
    tr("Waiting for you to allow it…")
}
pub fn code_expired() -> &'static str {
    tr("This code expired.")
}
pub fn scrobbler_link_keys() -> &'static str {
    tr("o open in browser · l copy link")
}
pub fn code_keys() -> &'static str {
    tr("o open in browser · l copy link · c copy code · esc close")
}
pub fn paste_link_keys() -> &'static str {
    tr("ctrl-o open in browser · ctrl-l copy link")
}
pub fn link_copied() -> &'static str {
    tr("Link copied")
}
pub fn code_copied() -> &'static str {
    tr("Code copied")
}

#[cfg(test)]
pub fn browser_unavailable() -> &'static str {
    tr("Couldn’t open the browser. Copy the link to open it yourself.")
}
pub fn code_again_keys() -> &'static str {
    tr("enter get a new code · esc close")
}
pub fn signing_in() -> &'static str {
    tr("Finish signing in in the window that opened.")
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
pub fn paste_keys() -> &'static str {
    tr("enter signs in · esc back")
}
/// The line pointing at the guide to copying the request, with screenshots, at `url`.
pub fn paste_guide(url: &str) -> String {
    tr("Guide with screenshots: {url}").replace("{url}", url)
}
/// Why the sign-in window did not open, over the pasting it falls back to.
pub fn no_sign_in_window(why: crate::app::NoWindow) -> &'static str {
    match why {
        crate::app::NoWindow::Unavailable => tr("The sign-in window couldn't open here. Paste cookies from a browser instead."),
        #[cfg(feature = "sign-in-window")]
        crate::app::NoWindow::ProxyUnsupported => tr("The sign-in window can’t go through this profile’s proxy. Paste cookies from a browser instead."),
        #[cfg(feature = "sign-in-window")]
        crate::app::NoWindow::NoTls => tr("The sign-in window can’t open secure pages here: install glib-networking. Paste cookies from a browser instead."),
    }
}
pub fn this_computer() -> &'static str {
    tr("This computer")
}
/// Headphones a plugin controls: their name, battery and noise control.
pub fn headphones_line(d: &nori_plugins::ControlledDevice) -> String {
    let named = d.level.map_or_else(|| d.name.clone(), |l| with_level(&d.name, l));
    d.noise.map_or_else(|| named.clone(), |n| format!("{named} · {}", noise(n)))
}

/// Where a plugin's asset stands: "12 MB, not downloaded", "Downloading, 40%".
pub fn asset_state(a: &nori_plugins::AssetLine) -> String {
    use nori_plugins::AssetState;
    match a.state {
        AssetState::Missing => tr("{value} MB, not downloaded").replace("{value}", &(a.size.div_ceil(1 << 20)).to_string()),
        AssetState::WaitingForWifi => tr("Waiting for Wi-Fi").into(),
        AssetState::Fetching { done, total } => tr("Downloading, {value}%").replace("{value}", &((done * 100).checked_div(total).unwrap_or(0)).to_string()),
        AssetState::Ready => tr("Downloaded").into(),
        AssetState::Failed => tr("Couldn't download").into(),
    }
}
pub fn reaches_bluetooth() -> &'static str {
    tr("Reaches Bluetooth devices.")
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

/// Each battery a device has: "80%", or "L 80% · R 70% · Case 50%".
pub fn battery(b: &nori_plugins::Battery) -> String {
    if let Some(s) = b.single {
        return format!("{s}%");
    }
    [("L", b.left), ("R", b.right), (tr("Case"), b.case)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v}%"))).collect::<Vec<_>>().join(" · ")
}
pub fn remote_off() -> &'static str {
    tr("Turn on remote control and Jams in Settings → Devices.")
}

/// The player bar's line while another device plays: "Playing on Desk".
pub fn playing_on(device: &str) -> String {
    tr("Playing on {device}").replace("{device}", device)
}

pub fn device_kind(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Phone => tr("phone"),
        DeviceKind::Desktop => tr("computer"),
        DeviceKind::Terminal => tr("terminal"),
        DeviceKind::Guest => tr("guest"),
        DeviceKind::Tv => tr("TV"),
        DeviceKind::Browser => tr("browser"),
    }
}

/// The kinds' words, for telling devices of one name apart.
pub fn kind_words() -> KindWords {
    let word = |k| device_kind(k).to_string();
    KindWords { phone: word(DeviceKind::Phone), desktop: word(DeviceKind::Desktop), terminal: word(DeviceKind::Terminal), guest: word(DeviceKind::Guest), tv: word(DeviceKind::Tv), browser: word(DeviceKind::Browser) }
}

pub fn playing_song(title: &str) -> String {
    tr("Playing {title}").replace("{title}", title)
}

/// What a device of the account plays, or its answer to the last command when it said no.
pub fn device_line(d: &RemoteDevice, detail: nori_core::places::PlaceDetail) -> String {
    use nori_core::places::PlaceDetail;
    match detail {
        PlaceDetail::Playing => return playing_song(d.now.as_ref().map_or("", |e| &e.title)),
        PlaceDetail::Offline => return tr("Offline").into(),
        PlaceDetail::Refused => {}
        _ => return String::new(),
    }
    let refused = match d.refused {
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
    refused.into()
}

/// The local device's line while another one is controlled.
pub fn move_here() -> &'static str {
    tr("Move the music here")
}

/// What a device's page does, and what comes of it.
pub fn device_page(page: nori_core::remote::DevicePage, playing: bool) -> (&'static str, &'static str) {
    use nori_core::remote::DevicePage;
    match page {
        DevicePage::Disconnect => (tr("Disconnect"), if playing { tr("Keeps playing there") } else { tr("Your own queue comes back") }),
        DevicePage::Connect => (tr("Connect"), tr("Control what plays there")),
    }
}

pub fn jam_start() -> &'static str {
    tr("Start a Jam")
}
pub fn jam_end() -> &'static str {
    tr("End the Jam")
}
pub fn jam_invite() -> &'static str {
    tr("invite")
}
pub fn jam_decide() -> &'static str {
    tr("⏎ add · d no")
}
/// Under a provider's song asked for: accepting it makes the server download it.
pub fn jam_downloads() -> &'static str {
    tr("Downloaded to your server if accepted")
}
pub fn jams_off() -> &'static str {
    tr("Turn on Jams in Settings → Devices.")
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
pub fn jam_peer_guest() -> &'static str {
    tr("Other ways to play this audio didn’t work. P2P connects you directly to the host. You can see each other’s IP address.")
}
pub fn jam_peer_host() -> &'static str {
    tr("A listener needs another way to play audio. Your device will upload to each listener who uses P2P. You can see each other’s IP address.")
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
    message(tr("Could not {action} the Jam. {help}"), &[("action", action.to_string()), ("help", help.to_string())])
}
pub fn invite_title() -> &'static str {
    tr(" Invite to the Jam · any key closes ")
}
pub fn invite_how() -> &'static str {
    tr("Scan with a phone's camera, or send the link:")
}
pub fn invite_room() -> &'static str {
    tr("Make the window bigger to show the QR code.")
}

// A guest's.
pub fn jam_guest() -> &'static str {
    tr("Jam")
}
pub fn jam_join() -> &'static str {
    tr("Join a Jam")
}
pub fn join_title() -> &'static str {
    tr(" Join a Jam · enter joins, esc drops ")
}
pub fn add_repo_title() -> &'static str {
    tr(" Add repo · enter adds, esc drops ")
}
pub fn jams_nearby() -> &'static str {
    tr("Nearby")
}
/// A jam nearby, by its host's name: "Pixel's Jam".
pub fn nearby_jam(host: &str) -> String {
    tr("{host}’s Jam").replace("{host}", host)
}
pub fn join_how() -> &'static str {
    tr("Paste the invite link the host sent you:")
}
pub fn joining() -> &'static str {
    tr("Joining…")
}
pub fn not_an_invite() -> &'static str {
    tr("Not a Jam invite")
}
pub fn jam_left() -> &'static str {
    tr("You left the Jam")
}

/// The offer to report the crash nori was started again after, with the key that opens the report.
pub fn crash_offer() -> &'static str {
    tr("nori closed unexpectedly (B: report it)")
}

/// What to say about a device's AutoEQ curve, with the key that answers it.
pub fn curve_notice(n: &CurveNotice) -> String {
    match n {
        CurveNotice::Offer { entry, .. } => tr("{value} connected. Use its AutoEQ curve? (E: apply)").replace("{value}", &entry.name.to_string()),
        CurveNotice::Applied { curve, .. } => tr("Using AutoEQ for {curve} (E: undo)").replace("{curve}", &curve.to_string()),
    }
}

pub fn jam_ended(host: Option<&str>) -> String {
    host.map_or(tr("The Jam ended").into(), |h| tr("{h} ended the Jam").replace("{h}", h))
}
pub fn listen_here() -> &'static str {
    tr("Listen here")
}
pub fn playing_here() -> &'static str {
    tr("Playing here")
}
pub fn listen_keys() -> &'static str {
    tr("⏎ listen")
}
pub fn stop_keys() -> &'static str {
    tr("⏎ stop")
}
pub fn you_asked() -> &'static str {
    tr("You asked for")
}
/// Beside a song a guest asked for, until the host takes it.
pub fn asked() -> &'static str {
    tr("Asked")
}

/// Under a jam guest's player while it paused its own listening: play joins the jam again.
pub fn jam_paused_here() -> &'static str {
    tr("Paused here · Jam still playing")
}

/// Why a jam was not joined.
pub fn jam_join_failed(e: &nori_host::JoinError) -> String {
    match e {
        nori_host::JoinError::Own => tr("That’s your own Jam").into(),
        nori_host::JoinError::Ended => tr("This Jam has ended").into(),
        nori_host::JoinError::Failed(e) => jam_failed(e, false),
    }
}

/// The jam of a guest who is not in yet: whether it `waits` to be let in, or has yet to hear the host.
pub fn jam_outside(waits: bool) -> String {
    if waits { tr("Jam · {value}").replace("{value}", tr("Waiting for the host")) } else { tr("Jam").into() }
}

/// The jam a guest is in, as the player bar and the queue say it: "Jam · Desk · 2 joined".
pub fn jam_guest_strip(host: &str, n: usize) -> String {
    message(tr("Jam · {host} · {value}"), &[("host", host.to_string()), ("value", (jam_listening(n)).to_string())])
}

/// Beside a song a guest asked for: " · waiting for Desk".
pub fn jam_waiting(host: &str) -> String {
    tr(" · waiting for {host}").replace("{host}", host)
}

/// Why a guest who asked to listen along does not.
pub fn jam_along(l: Listening) -> &'static str {
    match l {
        Listening::Watching | Listening::Playing => "",
        Listening::HostOff => tr("The host turned off listening along"),
        Listening::Refused => tr("You can only listen on the host’s network"),
    }
}

/// Guests in the jam, including those only watching.
pub fn jam_listening(n: usize) -> String {
    match n {
        0 => tr("No one yet").into(),
        n => tr("{n} joined").replace("{n}", &n.to_string()),
    }
}

/// The jam as the player bar and the devices say it: "Jam · 2 joined".
pub fn jam_strip(n: usize) -> String {
    tr("Jam · {value}").replace("{value}", &jam_listening(n))
}

/// The strip while someone waits for this device to decide: "Jam · Ana wants to join".
pub fn jam_called(call: &nori_core::remote::JamCall) -> String {
    tr("Jam · {value}").replace("{value}", &jam_call(call))
}

/// A listener by name, and role when it is more than a guest's.
pub fn jam_member(name: &str, role: Role) -> String {
    match role {
        Role::Admin => tr("{name} (admin)").replace("{name}", name),
        Role::Host | Role::Guest => name.into(),
    }
}

/// Who asked for a song: " · asked by Gus".
pub fn jam_asked(from: &str) -> String {
    tr(" · asked by {from}").replace("{from}", from)
}

pub fn jam_settings() -> &'static str {
    tr("Jam settings")
}
pub fn jam_settings_key() -> &'static str {
    tr("s  Jam settings")
}
pub fn jam_settings_back() -> &'static str {
    tr("Esc  Back to invite")
}

/// The jam's settings, one line each; remote songs only where the server offers them (`Some`).
pub fn room_settings(along: bool, remote_songs: Option<bool>, ask_first: bool, nearby: bool, auto_accept: bool) -> Vec<String> {
    let state = |on| if on { tr("on") } else { tr("off") };
    let mut lines = vec![tr("l  Let guests listen along: {value}").replace("{value}", state(along))];
    lines.extend(remote_songs.map(|on| tr("r  Allow remote songs: {value}").replace("{value}", state(on))));
    lines.push(tr("f  Ask me first: {value}").replace("{value}", state(ask_first)));
    lines.push(tr("n  Show to people nearby: {value}").replace("{value}", state(nearby)));
    lines.push(tr("a  Auto-accept song requests: {value}").replace("{value}", state(auto_accept)));
    lines
}

/// Who waits to be let into the jam: "Ana wants to join".
pub fn jam_knocking(name: &str) -> String {
    tr("{name} wants to join").replace("{name}", name)
}

/// Who waits for this device to decide in its jam: someone at the door, or a song asked for.
pub fn jam_call(call: &nori_core::remote::JamCall) -> String {
    use nori_core::remote::JamCall;
    match call {
        JamCall::Knock { name, .. } => jam_knocking(name),
        JamCall::Song { name, title, .. } => message(tr("{name} asked for “{title}”"), &[("name", name.clone()), ("title", title.clone())]),
    }
}
pub fn jam_admit() -> &'static str {
    tr("⏎ let in · d no")
}
/// Beside a song of the host's queue this guest can't get: it is skipped here.
pub fn skipped_here() -> &'static str {
    tr(" · skipped here")
}

/// What the queue says under the jam's header ([`nori_core::remote::JamView::note`]).
pub fn jam_note(note: &nori_core::remote::JamNote) -> String {
    use nori_core::remote::{wire::Unreachable, JamNote};
    match note {
        JamNote::Waiting => tr("Waiting for the host to let you in").into(),
        JamNote::HostGone => tr("The host left. The Jam ends in 5 minutes.").into(),
        JamNote::Paused { host } => tr("Paused by {host}").replace("{host}", host),
        JamNote::RequestsOnly => tr("Guests can request songs, but not listen").into(),
        JamNote::Unreachable { why: Unreachable::HomeOnly } => tr("Guests can only listen on your home network").into(),
        JamNote::Unreachable { why: Unreachable::SharingOff } => tr("Turn on sharing in Navidrome so guests can listen").into(),
        JamNote::Unreachable { why: Unreachable::NoAnswer } => tr("Your server didn’t answer a guest").into(),
        JamNote::Unreachable { why: Unreachable::SameNetworkOnly } => tr("Guests can only listen on your network").into(),
        JamNote::Unreachable { why: Unreachable::NoPlugin } => tr("A guest needs this library’s plugin to listen").into(),
        JamNote::NeedsPlugin { plugin } => tr("Install {plugin} to listen from another network").replace("{plugin}", plugin),
    }
}

/// The page after the update that made devices pair: its title and why.
pub fn moved_notice() -> (&'static str, &'static str) {
    (tr("Pair your devices"), tr("Your devices now need to be paired once"))
}

pub fn later() -> &'static str {
    tr("Later")
}

// Pairing and profile sync (Settings › Your devices, the Pair a device sheet), in Android's words
// (strings_ui.xml's sync_*), "this device" said as "this computer", as the desktop's.
pub fn your_devices() -> &'static str {
    tr("Your devices")
}

pub fn pair_a_device() -> &'static str {
    tr("Pair a device")
}

pub fn pair() -> &'static str {
    tr("Pair")
}

pub fn unpair_this_device() -> &'static str {
    tr("Unpair this device")
}

pub fn unpair() -> &'static str {
    tr("Unpair")
}

/// Under the field for a device's name.
pub fn rename_device_note() -> &'static str {
    tr("Shown on all your devices. Leave empty to use the device’s own name.")
}

pub fn unpair_device(name: &str) -> String {
    tr("Unpair {name}?").replace("{name}", name)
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

pub fn merge_title() -> &'static str {
    tr("The same account?")
}

pub fn remove_there() -> &'static str {
    tr("Remove there")
}

pub fn keep_there() -> &'static str {
    tr("Keep there")
}

pub fn removed_everywhere() -> &'static str {
    tr("It’s removed from all your devices.")
}

pub fn plugins_needed() -> &'static str {
    tr("Plugins your profiles need")
}

pub fn installed_from_file() -> &'static str {
    tr("Installed from a file on your other device")
}

pub fn pair_title() -> &'static str {
    tr(" Pair a device · esc closes ")
}

pub fn show_code() -> &'static str {
    tr("This device")
}

pub fn paste_link() -> &'static str {
    tr("Another device")
}

pub fn code_valid() -> &'static str {
    tr("Works for 5 minutes")
}

/// Under the code to type, when one shows.
pub fn code_type() -> &'static str {
    tr("Scan or type this on your other device")
}

pub fn pairing_link() -> &'static str {
    tr("Code or link")
}

pub fn waiting_nearby() -> &'static str {
    tr("Waiting nearby")
}

pub fn check_words() -> &'static str {
    tr("Same words on the other screen?")
}

pub fn merge_groups(name: &str) -> String {
    tr("Merge device groups with %1$s?").replace("%1$s", name)
}

pub fn merging_groups() -> &'static str {
    tr("Merging device groups…")
}

pub fn merge_groups_detail() -> &'static str {
    tr("Every device in both groups, including offline ones, gets access to synced profiles and shared sign-ins. Update older apps to reconnect.")
}

/// The new device's question: whether to join the group of `name`, the device that took its code.
pub fn join_devices(name: &str) -> String {
    tr("Join %1$s’s devices?").replace("%1$s", name)
}

/// This side said yes; the other device, `name`, has not yet.
pub fn waiting_for(name: &str) -> String {
    tr("Waiting for %1$s to confirm…").replace("%1$s", name)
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

pub fn pair_room() -> &'static str {
    tr("Make the window bigger to show the QR code.")
}

/// The sheet's key on a computer in no group, which its owner's sync server alone may let in.
pub fn pair_own_server_key() -> &'static str {
    tr("s use your own sync server")
}

/// The sheet's keys: on this computer's code, while taking one, and on the question.
pub fn pair_code_keys() -> &'static str {
    tr("y copy link · tab type a code · esc close")
}

pub fn pair_merging_keys() -> &'static str {
    tr("esc close")
}

pub fn pair_stopped_keys() -> &'static str {
    tr("enter new code · esc close")
}

pub fn pair_take_keys() -> &'static str {
    tr("type or paste the code · ↑ ↓ waiting nearby · enter pair · tab this computer’s code · esc close")
}

pub fn pair_confirm_keys() -> &'static str {
    tr("enter pair · space switch the copy · esc cancel")
}

pub fn pair_merge_keys() -> &'static str {
    tr("enter merge · esc cancel")
}

pub fn pair_join_keys() -> &'static str {
    tr("enter join · esc cancel")
}

pub fn pair_waiting_keys() -> &'static str {
    tr("esc cancel")
}

/// A sign-in to another account than the one profile sync holds, `name`d when known.
pub fn other_account(name: Option<&str>) -> String {
    match name {
        Some(name) => tr("This profile syncs with %1$s. Sign in to that account.").replace("%1$s", name),
        None => tr("This profile syncs with another account. Sign in to that one.").into(),
    }
}

/// The device with the profiles asks before it gives them to `name`.
pub fn give_sign_ins(name: &str, profiles: u32) -> String {
    match profiles {
        // A device with no profile yet gives none: the question names only the device.
        0 => format!("{} · {name}", pair_a_device()),
        n => named_count(&tr_plural("sync_confirm_title", n.into(), "Give %1$s your sign-ins for %2$d profile?", "Give %1$s your sign-ins for %2$d profiles?"), name, n),
    }
}

/// The new device `name` leaves its group of `others` other devices.
pub fn leaves_group(name: &str, others: u32) -> String {
    named_count(&tr_plural("sync_confirm_leaves", others.into(), "%1$s will stop syncing with its %2$d other device.", "%1$s will stop syncing with its %2$d other devices."), name, others)
}

/// An Android plural's value filled: its `%2$d` with `n`, its `%1$s` with `name`.
fn named_count(template: &str, name: &str, n: u32) -> String {
    template.replace("%2$d", &n.to_string()).replace("%1$s", name)
}

/// Why pairing stopped or refused a code; `showing` on the device that shows its code, whose code ran out.
pub fn pairing_refused(reason: &nori_core::sync::PairingRefused, showing: bool) -> String {
    use nori_core::sync::PairingRefused as R;
    match reason {
        R::NotACode => tr("This isn’t a nori pairing code.").into(),
        R::Newer => tr("Update nori to pair.").into(),
        R::MissingKey { name } => tr("Update nori on %1$s and reconnect it before merging.").replace("%1$s", name),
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

/// What happened in the group, as a notice.
pub fn sync_event(e: &nori_core::sync::SyncEvent) -> String {
    use nori_core::sync::SyncEvent as E;
    match e {
        E::NewDevice { name } => tr("New device paired: %1$s").replace("%1$s", name),
        E::DeviceLeft { name } => tr("%1$s stopped syncing with this computer.").replace("%1$s", name),
        E::Unpaired { name } => tr("%1$s unpaired this computer.").replace("%1$s", name),
        E::UpdateThis => tr("Update nori to keep syncing.").into(),
        E::UpdateOther { name } => tr("Update nori on %1$s to keep syncing.").replace("%1$s", name),
        E::Refused { reason } => sync_refused(*reason),
        E::Conflict { profile, kept, other, .. } => format!("{} (O: {})", tr("“%1$s” was changed on %2$s and %3$s. Kept %3$s’s.").replace("%3$s", kept).replace("%2$s", other).replace("%1$s", profile), tr("Use the other").to_lowercase()),
        E::RemovedWhileChanged { profile, removed, changed, .. } => format!("{} (O: {})", tr("“%1$s” was removed on %2$s while %3$s changed it.").replace("%3$s", changed).replace("%2$s", removed).replace("%1$s", profile), tr("Restore").to_lowercase()),
        E::CertificateDropped { profile } => tr("“%1$s” moved to another server. Choose its certificate again.").replace("%1$s", profile),
        E::CopyTooLarge => tr("Your profiles are too large for the encrypted copy.").into(),
    }
}

/// The outputs a saved sound profile is used on, by the names they are known by: "K3, Buds".
fn profile_outputs(outputs: &[String]) -> String {
    outputs.iter().map(|o| output_name(o)).collect::<Vec<_>>().join(", ")
}

/// What deleting a sound profile does, naming the outputs that stop using it.
pub fn profile_loss(outputs: &[String]) -> String {
    let line = tr("This can’t be undone.");
    if outputs.is_empty() { line.into() } else { format!("{} {line}", android_form(tr("%1$s will stop using it."), &profile_outputs(outputs))) }
}

/// What saving over a sound profile does, and the outputs that keep it.
pub fn profile_replace(outputs: &[String]) -> String {
    let line = tr("The current sound takes its place.");
    if outputs.is_empty() { line.into() } else { format!("{line} {}", android_form(tr("It stays assigned to %1$s."), &profile_outputs(outputs))) }
}

/// A saved sound profile in its list: its name, then the outputs it is used on.
pub fn sound_profile_line(p: &nori_core::SoundProfile) -> String {
    if p.outputs.is_empty() {
        return p.name.clone();
    }
    format!("{}  ·  {}", p.name, tr("Used on {outputs}").replace("{outputs}", &profile_outputs(&p.outputs)))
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

/// Reset pairing's confirmation: its title and what it says.
pub fn reset_pairing() -> (&'static str, Vec<String>) {
    (tr("Unpair this device?"), vec![tr("It stops syncing. Nothing is deleted.").to_string()])
}

/// Asks before Sync this profile goes off on a profile that syncs.
pub fn stop_syncing(name: &str) -> (String, &'static str) {
    (tr("Stop syncing %1$s?").replace("%1$s", name), tr("Keep it on your other devices?"))
}

/// Asks which devices use another address given to a profile that syncs: the question, its line, then all
/// devices and this one only.
pub fn address_asked() -> (&'static str, &'static str, &'static str, &'static str) {
    (tr("Use this address on all devices?"), tr("Otherwise they keep their own."), tr("All devices"), tr("This device only"))
}

/// `n` songs being downloaded (Android's words).
pub fn downloading(n: u64) -> String {
    if n == 0 {
        return tr("No new songs to download.").into();
    }
    tr_plural("said_downloading", n, "Downloading %d song", "Downloading %d songs")
}

/// What the offline index holds once it fills.
pub fn indexed(t: &nori_core::IngestStats) -> String {
    message(tr("Offline index: {songs}, {albums}, {artists}"), &[("songs", count(t.songs as u64, "song", "songs")), ("albums", count(t.albums as u64, "album", "albums")), ("artists", count(t.artists as u64, "artist", "artists"))])
}

/// The first `c` on History: a second clears it.
pub fn history_clear_again() -> &'static str {
    tr("Press c again to clear the history")
}

pub fn on() -> &'static str {
    tr("On")
}

pub fn off() -> &'static str {
    tr("Off")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_duration_uses_compact_units() {
        assert_eq!(stats_duration(0, true), "");
        assert_eq!(stats_duration(59_999, false), "59s");
        assert_eq!(stats_duration(60_000, false), "1m");
        assert_eq!(stats_duration(3_600_000, true), "≈1h");
    }

    /// 2026-11-24 13:00 UTC; the computer's clock an hour ahead.
    const NOW: i64 = 1_795_525_200_000;
    const CET: i64 = 3600;

    /// Android's words (strings_ui.xml's sync_*), "this device" said as "this computer".
    #[test]
    fn every_sync_state_and_refusal_has_words() {
        use nori_core::sync::{PairingRefused as P, Refusal as R, SyncState as S};
        let in_min = |m: i64| NOW + m * 60_000;
        for (state, words) in [
            (S::Connecting, "Connecting"),
            (S::Connected, "Connected"),
            (S::Idle, ""),
            (S::Offline { retry_ms: in_min(5) }, "Offline"),
            (S::Refused { refused: R::Limit, retry_ms: in_min(1) }, "The sync server is busy. Trying again at 14:01."),
            (S::Refused { refused: R::DailyWall, retry_ms: in_min(11 * 60 + 12) }, "The sync server reached its daily limit. Trying again at 01:12."),
            (S::Stopped { refused: R::Version }, "Update nori to use this sync server."),
            (S::Resting, "Paused in the background"),
        ] {
            assert_eq!(sync_state(state, CET), words, "{state:?}");
        }
        for (reason, showing, words) in [
            (P::Expired, true, "This code expired."),
            (P::Expired, false, "This code expired. Make a new one."),
            (P::Server { reason: R::DailyWall }, false, "The sync server reached its daily limit."),
            (P::SyncOff, true, "To pair, turn on “Use a sync server”."),
            (P::NoDevice { server: "https://sync.example".into() }, false, "Not found on https://sync.example. Use the same server on both."),
            (P::WrongCode, false, "Wrong code. Try the new one."),
        ] {
            assert_eq!(pairing_refused(&reason, showing), words, "{reason:?}");
        }
    }

    #[test]
    fn a_device_is_online_or_was_seen_a_while_ago() {
        let seen = |ago_min: i64, online: bool| last_seen(&nori_core::sync::Seen { device: "d".into(), name: "Pixel 8".into(), kind: nori_core::remote::wire::DeviceKind::Phone, last_ms: NOW - ago_min * 60_000, online, own_name: String::new(), chosen_name: None }, NOW);
        let said: Vec<String> = [(0, true), (0, false), (1, false), (59, false), (61, false), (5 * 60, false), (30 * 60, false), (4 * 24 * 60, false)].map(|(m, o)| seen(m, o)).into();
        assert_eq!(said, ["Online", "Seen just now", "Seen 1 minute ago", "Seen 59 minutes ago", "Seen 1 hour ago", "Seen 5 hours ago", "Seen yesterday", "Seen 4 days ago"]);
    }

    #[test]
    fn the_group_tells_in_the_cores_numbers() {
        assert_eq!(give_sign_ins("Pixel 8", 1), "Give Pixel 8 your sign-ins for 1 profile?");
        assert_eq!(leaves_group("Pixel 8", 2), "Pixel 8 will stop syncing with its 2 other devices.");
        assert_eq!(sync_event(&nori_core::sync::SyncEvent::NewDevice { name: "Pixel 8".into() }), "New device paired: Pixel 8");
        assert_eq!(other_account(Some("Ann")), "This profile syncs with Ann. Sign in to that account.");
        assert_eq!((your_devices_count(false, 0), your_devices_count(true, 0), your_devices_count(true, 2)), ("Not paired".into(), "1 device".into(), "3 devices".into()));
    }

    #[test]
    fn errors_point_to_the_failed_operation() {
        use nori_core::backup::{RestoreWarning, Restored};
        use nori_core::remote::JamError;
        use nori_host::desktop::BackupFailure;
        use nori_plugins::{PluginRestored, PluginReturn};

        let error = NetError::Http { status: 503 };
        assert!(playlist_load_failed(&error).contains("load playlists (HTTP 503)"));
        assert!(update_failed(&error).contains("check for updates (HTTP 503)"));
        assert!(jam_failed(&JamError::Request { error }, true).contains("HTTP 503"));
        assert!(!jam_failed(&JamError::Local { reason: "No local network address is available".into() }, true).contains("octo-fiesta"));
        assert!(jam_join_failed(&nori_host::JoinError::Failed(JamError::NoSyncServer)).contains("sync"));
        assert!(backup_failed(&BackupFailure::ReadFile("os error 2".into())).contains("read the backup file"));
        assert!(!backup_failed(&BackupFailure::WriteFile("os error 28".into())).contains("os error"));
        assert!(restored(&Restored {
            warning: Some(RestoreWarning::Favorites),
            settings: nori_core::settings::SettingChange { prefs: Default::default(), effect: 0, server: false },
            plugins: vec![PluginRestored { id: "fm.nori.test".into(), version: "1.0".into(), outcome: PluginReturn::Unavailable { reason: "Repository denied access".into() } }],
            pairing_not_restored: false,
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
        let (title, lines) = analysis_offer(&AnalysisOffer { songs: 240, reason: AnalysisReason::Changed, minutes: 80, heavy: true });
        assert_eq!(title, "Analyze 240 downloaded songs?");
        assert_eq!(lines[..2], ["AutoMix's analysis changed in this update.", "It takes about 1 h 20 min and uses a lot of battery, so it is best while charging."]);
        let few = AnalysisOffer { songs: 2, reason: AnalysisReason::Changed, minutes: 0, heavy: false };
        assert_eq!(analysis_offer(&few).1[1], "It takes under a minute.");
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

        assert_eq!((jam_strip(0), jam_strip(2)), ("Jam · No one yet".into(), "Jam · 2 joined".into()));
        let state = |playing| nori_core::remote::wire::DeviceState {
            playing,
            index: Some(4),
            entries: vec![nori_core::remote::wire::Entry { index: 4, title: "Wish".into(), artist: "Gus".into(), ..Default::default() }],
            ..Default::default()
        };
        let wish = state(true).entries.pop();
        let mut d = RemoteDevice { id: "d".into(), name: "Desk".into(), kind: DeviceKind::Desktop, state: Some(state(true)), now: wish.clone(), age_ms: 0, nearby: true, refused: None, elsewhere: false, page: None };
        let device_line = |device: &RemoteDevice| {
            use nori_core::places::{places, PlaceList};
            let list = PlaceList { devices: vec![device.into()], ..Default::default() };
            let rows = places(nori_core::destination::Destination::Here { hosting: false }, list, vec![], false);
            super::device_line(device, rows.rows[1].detail)
        };
        assert_eq!(device_line(&d), "Playing Wish");
        d.state = Some(state(false));
        assert_eq!(device_line(&d), "", "the active device, paused");
        d.now = None;
        assert_eq!(device_line(&d), "", "a device another took over from");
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

    #[test]
    fn translations_lookup_and_plurals() {
        use crate::i18n_gen::{lookup_for, plural_for};
        assert_eq!(lookup_for("en", "Albums"), "Albums");
        assert_eq!(lookup_for("es", "Albums"), "Álbumes");
        assert_eq!(lookup_for("pl", "Albums"), "Albumy");
        assert_eq!(lookup_for("pl", "untranslated-key"), "untranslated-key");
        assert_eq!(plural_for("es", "songs", 1, "%d song", "%d songs"), "1 canción");
        assert_eq!(plural_for("es", "songs", 3, "%d song", "%d songs"), "3 canciones");
        assert_eq!(plural_for("pl", "songs", 1, "%d song", "%d songs"), "1 utwór");
        assert_eq!(plural_for("pl", "songs", 2, "%d song", "%d songs"), "2 utwory");
        assert_eq!(plural_for("pl", "songs", 5, "%d song", "%d songs"), "5 utworów");
        assert_eq!(plural_for("pl", "songs", 22, "%d song", "%d songs"), "22 utwory");
        assert_eq!(lookup_for("zh-Hant", "Albums"), "專輯");
        assert_eq!(plural_for("zh-Hans", "songs", 1, "%d song", "%d songs"), "1 首歌");
    }
}
