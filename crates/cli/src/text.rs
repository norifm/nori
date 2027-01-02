//! The terminal client's wording: formatted times, sizes, decibels, counts, captions and messages.

pub(crate) use nori_words::*;
use nori_core::lyrics_sources::LyricsOrigin;
use nori_core::numbers::{self, POINT};
use nori_core::profiles::CurveNotice;
use nori_core::providers::SignInResult;
use nori_core::settings::{BandMark, ServerKind};
use nori_core::transport::NetError;
use nori_core::remote::wire::{DeviceKind, Role};
use nori_host::desktop::folder::{Client, FolderError};
use nori_core::remote::KindWords;
use nori_core::{AlbumDetail, Playlist, PlaylistDetail};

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

pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    let name = provider_kind(kinds, kind);
    let no_user = match kind {
        ServerKind::Jellyfin => tr("Not signed in"),
        ServerKind::Subsonic => tr("API key"),
        ServerKind::Plugin { .. } => tr("no account"),
        ServerKind::Local => tr("on this computer"),
        ServerKind::Group => tr("no profiles yet"),
    };
    ProviderWords { name, no_user }
}

/// A row's tag for the profile's source `source` (None: the profile's own): its profile's letter.
pub fn source_tag(prefs: &nori_core::settings::StoredPrefs, kinds: &nori_core::providers::Kinds, source: &Option<String>) -> String {
    let letter = prefs.source_profile(source.as_deref()).map(|sv| {
        let label = profile_label(sv, kinds);
        nori_core::settings::profile_letter_for(sv, &label)
    });
    format!("‹{}›", letter.unwrap_or_default())
}

/// Why a playlist did not take some songs.
pub fn playlist_refused(name: &str, why: &nori_core::menus::PlaylistRefusal, source_name: impl Fn(&Option<String>) -> String) -> String {
    match why {
        nori_core::menus::PlaylistRefusal::OtherSource { source } => message(tr("{name} is on {value}, so it takes only songs from there"), &[("name", name), ("value", &source_name(source))]),
    }
}

/// How a sign-in to a profile of the kind called `name` went.
pub fn sign_in(name: &str, r: &SignInResult) -> String {
    match r {
        SignInResult::SignedIn { name: user } => message(tr("Signed in to {name} as {user}"), &[("name", name), ("user", user)]),
        SignInResult::NoSession => tr("That isn't a signed-in session").into(),
        SignInResult::Refused => tr("{name} didn't accept this sign-in").replace("{name}", &isolate(name)),
        SignInResult::Unreachable { reason } => message(tr("Couldn't reach {name} ({reason}); nothing changed"), &[("name", name), ("reason", reason)]),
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

pub fn welcome_connect() -> &'static str {
    tr("Connect")
}

pub fn setup_continue() -> &'static str {
    tr("Continue")
}

/// The albums the AutoMix preview plays (the core's `setup_covers` are their sleeves).
pub const SETUP_ALBUMS: [&str; 4] = ["The Miseducation of Lauryn Hill", "1992 Deluxe", "channel ORANGE", "CASIOPEA"];
pub fn setup_start() -> &'static str {
    tr("Start listening")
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

/// The device a speaker is reached through.
pub fn through(device: &str) -> String {
    tr("through {device}").replace("{device}", &isolate(device))
}

/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";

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

#[cfg(test)]
pub fn restore() -> &'static str {
    tr("Restore a backup")
}
// About's license, as Android's.
// About's credits, by what they are part of.

// The Support page.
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

/// Why the support service could not be reached or refused.
pub fn support_failed(e: &nori_core::transport::NetError) -> String {
    match e {
        nori_core::transport::NetError::Http { status: 409 } => tr("Your monthly support is in another currency").into(),
        e => tr("The support service didn't answer ({e})").replace("{e}", &e.to_string()),
    }
}

pub const REPO_HINT: &str = "user/repo or https://…/index.json";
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

/// A change to the saved profiles that couldn't be written: nothing changed.
pub fn profiles_unsaved() -> &'static str {
    tr("Could not save the profiles.")
}

/// Asks before removing `name`: a plugin, a repo, a profile or a group.
pub fn remove_asked(name: &str) -> String {
    tr("Remove {name}?").replace("{name}", &isolate(name))
}

/// The Downloads page's line while songs arrive: "34 of 412 · 3.2 MB/s · 12:34 left · c stops all".
pub fn downloads_head(n: &nori_core::transfers::Notice) -> String {
    let of = done_of(n.position, n.total);
    [of, numbers::speed(n.speed_bps, POINT), time_left(n.eta_s), tr("c stops all").into()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// A line plugin `name` adds to a song's info, with where its link goes.
pub fn info_line(name: &str, l: &nori_plugins::InfoLine) -> String {
    let line = name_pair(name, &l.words);
    match &l.link {
        Some(url) => format!("{line} · {url}"),
        None => line,
    }
}

/// Where a plugin to install comes from: the repo at `url` among `repos`, which will update it.
pub fn from_repo(url: &str, repos: &[nori_plugins::Repo]) -> String {
    match nori_plugins::repo_called(url.into(), repos.to_vec()) {
        Some(name) => tr("From {name}, which keeps it up to date.").replace("{name}", &name.to_string()),
        None => tr("From nori's own repo, which keeps it up to date.").into(),
    }
}

pub fn plugin_is(points: &[String], overrides: bool) -> String {
    plugin_roles(Client::Terminal, points, overrides)
}

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| tr("nori's own").into())
}

/// A repo that couldn't be read, in the browser.
pub fn repo_failed(f: &nori_plugins::RepoFailure) -> String {
    name_pair(&repo_name(&f.repo), repo_problem(f.problem))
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
    for (n, noun) in [(f.songs.len(), Noun::Song), (f.albums.len(), Noun::Album), (f.playlists.len(), Noun::Playlist), (f.artists.len(), Noun::Artist)] {
        if n > 0 {
            parts.push(noun.count(n as u64));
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


/// A scrobbling account: its service, and who, where not the kind's own service.
pub fn scrobbler_name(a: &nori_core::settings::SavedScrobbler) -> String {
    [scrobbler(a.kind).to_string(), isolate(&a.user).into_owned(), nori_core::settings::label("", &a.url)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// The profile's server's line, first in its scrobbling list: picking it switches it.
/// A group's line saying whether its items show the member each comes from: picking it switches it.
pub fn sources_line(on: bool) -> String {
    format!("{} · {}", tr("Show source badges"), if on { tr("on") } else { tr("off") })
}

pub fn scrobbler_itself_line(name: &str, on: bool) -> String {
    message(tr("{name} · built in · {value}"), &[("name", &isolate(name)), ("value", if on { "on" } else { "off" })])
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

/// A scrobbling account added, or why it wasn't.
pub fn scrobbler_added(r: &Result<nori_core::settings::SavedScrobbler, NetError>) -> String {
    match r {
        Ok(a) => tr("{value} added").replace("{value}", &scrobbler_name(a)),
        Err(e) => scrobbler_failure(e).into(),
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
        Some(d) if !d.is_empty() => name_pair(&i.name, d),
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
                NoticeKind::Waiting => message(tr("Waiting for a network · {value1} of {value2}"), &[("value1", &n.position.to_string()), ("value2", &n.total.to_string())]),
                NoticeKind::OneNamed => tr("Downloading “{name}”").replace("{name}", &isolate(&n.current)),
                NoticeKind::One => tr_plural("said_downloading", 1, "Downloading 1 song", "Downloading %d songs"),
                NoticeKind::Many if !n.label.is_empty() => message(tr("Downloading “{value1}” · {value2} of {value3}"), &[("value1", &isolate(&n.label)), ("value2", &n.position.to_string()), ("value3", &n.total.to_string())]),
                NoticeKind::Many => message(tr("Downloading {value1} of {value2}"), &[("value1", &n.position.to_string()), ("value2", &n.total.to_string())]),
            };
            (what, time_left(n.eta_s))
        }
        Progress::Processing { work: w, .. } => {
            let what = if w.lyrics > 0 {
                tr("Finding lyrics for {value}").replace("{value}", &Noun::Song.count(w.lyrics as u64))
            } else if w.analysing > 0 {
                tr("Analyzing {value}").replace("{value}", &Noun::Song.count(w.analysing as u64))
            } else {
                tr("Detecting beats for {value}").replace("{value}", &Noun::Song.count(w.beats as u64))
            };
            (what, time_left(w.eta_s))
        }
    }
}

/// Where what plays next comes from.
pub fn queue_from(album: &str) -> String {
    tr("From {album}").replace("{album}", album)
}

/// The queue played before this one, in the queue's own panel.
pub fn previous_queue(songs: u32) -> String {
    format!("{} · {}", tr("Previous queue"), Noun::Song.count(songs))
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
        parts.push(Noun::Song.count(songs as u64));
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
    parts.push(Noun::Song.count(d.songs.len() as u64));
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
        parts.push(Noun::Release.count(d.albums.len() as u64));
    }
    if songs > 0 {
        parts.push(Noun::Song.count(songs as u64));
    }
    if parts.is_empty() && !d.songs.is_empty() {
        parts.push(Noun::Song.count(d.songs.len() as u64));
    }
    parts.join(" · ")
}

/// A playlist page's caption: "12 songs · 48:10"; while the rest of its songs come, as many as it has and
/// "more on the way".
pub fn playlist_caption(d: &PlaylistDetail) -> String {
    match d.filling {
        true if d.total == 0 => tr("More songs on the way").into(),
        true => tr("{caption} · more on the way").replace("{caption}", &Noun::Song.count(d.total)),
        false if d.total == 0 => Noun::Song.count(d.total),
        false => songs_caption(d.total as usize, d.seconds),
    }
}

/// Beside a playlist's name: "12 songs", or its own line (a provider's, who made it) when not counted.
pub fn playlist_line(p: &Playlist) -> String {
    match p.known_song_count() {
        Some(n) => Noun::Song.count(n),
        None => p.comment.clone().unwrap_or_default(),
    }
}

/// "1 artist", "8 artists": a genre's or a decade's Artists view.
pub fn artists(n: u32) -> String {
    tr_plural("artists", n as u64, "1 artist", "%d artists")
}

/// How far the lyrics are nudged: "+0.5 s".
pub fn nudge(ms: i64) -> String {
    format!("{} s", numbers::nudge(ms, POINT))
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
    message(tr("{value1} dB{value2}"), &[("value1", &numbers::signed_db(db, POINT)), ("value2", if automatic { " (automatic)" } else { "" })])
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

/// The credit line for lyrics from a lyrics service: "LRCLIB", "LRCLIB · not timed".
pub fn lyrics_credit(origin: &LyricsOrigin, synced: bool, plugin_name: &dyn Fn(&str) -> Option<String>) -> String {
    let source = lyrics_origin(origin, &|id| plugin_name(id).unwrap_or_else(|| id.into()));
    if synced { source } else { tr("{source} · not timed").replace("{source}", &isolate(&source)) }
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
        (h, m) => message(tr("about {h} h {m} min"), &[("h", &h.to_string()), ("m", &m.to_string())]),
    }
}

pub fn net_error(e: &NetError) -> String {
    server_error(Client::Terminal, e)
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
    pub const EMPTY_LIST: Hints = &[("esc", "back"), ("?", "keys")];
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
    pub const QUEUE: Hints = &[("enter", "play"), ("d", "remove"), ("c", "clear"), ("w", "save"), ("K J", "move"), ("s r", "shuffle, repeat"), ("tab", "panel"), ("esc", "back"), ("?", "keys")];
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

pub fn shuffle() -> &'static str {
    tr("Shuffle")
}

/// Active metadata labels in the list header.
pub fn filter_chips(f: &nori_core::browse::LibraryFilter) -> Vec<String> {
    let mut labels = Vec::new();
    nori_words::filters::chips(f, |_, name| labels.push(name.into()));
    labels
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
        (Some(nori_core::menus::PlaylistRefusal::OtherSource { source }), _) => return message(tr("{value1} · only songs from {value2}"), &[("value1", &isolate(&c.playlist.name)), ("value2", &isolate(&source_name(source)))]),
        (None, holds) => holds,
    };
    let holds = match holds {
        0 => match c.playlist.known_song_count() {
            Some(n) => Noun::Song.count(n),
            None => return c.playlist.name.clone(),
        },
        h if h == asked && asked == 1 => tr("has it ✓").into(),
        h if h == asked => tr("has all {asked} ✓").replace("{asked}", &asked.to_string()),
        h => message(tr("has {h} of {asked}"), &[("h", &h.to_string()), ("asked", &asked.to_string())]),
    };
    name_pair(&c.playlist.name, &holds)
}

/// Songs added to a playlist: "Added to Road trip".
pub fn added_to(name: &str) -> String {
    tr("Added to {name}").replace("{name}", &isolate(name))
}

/// A line of a menu that is not the song's own.
pub fn menu_act(a: &crate::menu::MenuAct, missing: usize) -> String {
    use crate::menu::MenuAct;
    match a {
        MenuAct::Song(s) => song_action(s),
        MenuAct::Play | MenuAct::PlayPage => tr("Play").into(),
        MenuAct::PlayNext => tr("Play next").into(),
        MenuAct::AddAlbumToPlaylist => tr("Add to playlist").into(),
        MenuAct::AddToQueue => tr("Add to queue").into(),
        MenuAct::ShufflePage => tr("Shuffle").into(),
        MenuAct::SaveMix => tr("Save as playlist").into(),
        MenuAct::Page(p) => page_action(*p, missing),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveUp) => tr("Move up").into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::MoveDown) => tr("Move down").into(),
        MenuAct::Edit(nori_core::menus::PlaylistEdit::Remove) => tr("Remove from playlist").into(),
        MenuAct::EditPlaylist => tr("Edit playlist").into(),
        MenuAct::CopyM3u => tr("Copy M3U").into(),
        MenuAct::DeletePlaylist => tr("Delete playlist").into(),
        MenuAct::DeleteStation(_) => tr("Delete").into(),
        MenuAct::Plugin(e, v) if e.scale > 0 => format!("{}  {}{}", e.label, "★".repeat(*v as usize), "☆".repeat(e.scale.saturating_sub(*v) as usize)),
        MenuAct::Plugin(e, _) => e.label.clone(),
    }
}

/// A song taken out of a playlist: "Removed from Road trip".
pub fn removed_from(name: &str) -> String {
    tr("Removed from {name}").replace("{name}", &isolate(name))
}

/// A picked file's list, to choose: its name and how many songs it has.
pub fn import_list_line(list: &nori_core::m3u::ImportList) -> String {
    name_pair(&import_name(list), &Noun::Song.count(list.songs.len() as u64))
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

/// A playlist made: "Created nori discover".
pub fn created(name: &str) -> String {
    tr("Created {name}").replace("{name}", &isolate(name))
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

pub fn stats_headline(p: &nori_core::browse::StatsPage) -> String {
    let time = stats_duration(p.stats.listened_ms, p.source == nori_core::browse::StatsSource::ServerAccount);
    if time.is_empty() { tr("plays on your server account").into() } else { tr("plays · {value} listened").replace("{value}", &time) }
}

/// "Most around 21:00, mostly on Fridays"; none when nothing was played.
pub fn stats_habit(p: &nori_core::browse::StatsPage) -> Option<String> {
    let hour = p.busiest_hour?;
    let weekdays = [tr("Mondays"), tr("Tuesdays"), tr("Wednesdays"), tr("Thursdays"), tr("Fridays"), tr("Saturdays"), tr("Sundays")];
    Some(match p.busiest_weekday.and_then(|d| weekdays.get(d as usize)) {
        Some(day) => message(tr("Most around {hour}:00, mostly on {day}"), &[("hour", &hour.to_string()), ("day", day)]),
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
    tr("{name} signed you out. Sign in again to see your library and likes.").replace("{name}", &isolate(name))
}

/// The source called `name` refuses to play without an account.
pub fn account_needed(name: &str) -> String {
    tr("{name} is blocking playback without an account.").replace("{name}", &isolate(name))
}

/// Where a code is allowed, at the source called `name`.
pub fn code_how(name: &str) -> String {
    tr("Open this page in a browser where you're signed in to {name}, and allow nori:").replace("{name}", &isolate(name))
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

/// Headphones a plugin controls: their name, battery and noise control.
pub fn headphones_line(d: &nori_plugins::ControlledDevice) -> String {
    match (d.level, d.noise) {
        (Some(level), Some(n)) => format!("{} · {}", with_level(&d.name, level), noise(n)),
        (Some(level), None) => with_level(&d.name, level),
        (None, Some(n)) => name_pair(&d.name, noise(n)),
        (None, None) => d.name.clone(),
    }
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

pub fn invite_room() -> &'static str {
    tr("Make the window bigger to show the QR code.")
}

// A guest's.
pub fn join_how() -> &'static str {
    tr("Paste the invite link the host sent you:")
}

pub fn joining() -> &'static str {
    tr("Joining…")
}

/// What to say about a device's AutoEQ curve, with the key that answers it.
pub fn curve_notice(n: &CurveNotice) -> String {
    match n {
        CurveNotice::Offer { entry, .. } => tr("{value} connected. Use its AutoEQ curve? (E: apply)").replace("{value}", &entry.name.to_string()),
        CurveNotice::Applied { curve, .. } => tr("Using AutoEQ for {curve} (E: undo)").replace("{curve}", &curve.to_string()),
    }
}

/// Beside a song a guest asked for: " · waiting for Desk".
pub fn jam_waiting(host: &str) -> String {
    tr(" · waiting for {host}").replace("{host}", &isolate(host))
}

/// The strip while someone waits for this device to decide: "Jam · Ana wants to join".
pub fn jam_called(call: &nori_core::remote::JamCall) -> String {
    tr("Jam · {value}").replace("{value}", &jam_call(call))
}

/// A listener by name, and role when it is more than a guest's.
pub fn jam_member(name: &str, role: Role) -> String {
    match role {
        Role::Admin => tr("{name} (admin)").replace("{name}", &isolate(name)),
        Role::Host | Role::Guest => name.into(),
    }
}

/// Who asked for a song: " · asked by Gus".
pub fn jam_asked(from: &str) -> String {
    tr(" · asked by {from}").replace("{from}", &isolate(from))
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

// Pairing and profile sync (Settings › Your devices, the Pair a device sheet), in Android's words
// (strings_ui.xml's sync_*), "this device" said as "this computer", as the desktop's.
pub fn check_words() -> &'static str {
    tr("Same words on the other screen?")
}

pub fn sync_event(e: &nori_core::sync::SyncEvent) -> String {
    use nori_core::sync::SyncEvent as E;
    let message = sync_notice(e);
    let action = match e {
        E::Conflict { .. } => tr("Use the other"),
        E::RemovedWhileChanged { .. } => tr("Restore"),
        _ => return message,
    };
    format!("{message} (O: {})", action.to_lowercase())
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
    format!("{}  ·  {}", isolate(&p.name), tr("Used on {outputs}").replace("{outputs}", &profile_outputs(&p.outputs)))
}

/// Reset pairing's confirmation: its title and what it says.
pub fn reset_pairing() -> (&'static str, Vec<String>) {
    (tr("Unpair this device?"), vec![tr("It stops syncing. Nothing is deleted.").to_string()])
}

/// What the offline index holds once it fills.
pub fn indexed(t: &nori_core::IngestStats) -> String {
    message(tr("Offline index: {songs}, {albums}, {artists}"), &[("songs", &Noun::Song.count(t.songs)), ("albums", &Noun::Album.count(t.albums)), ("artists", &Noun::Artist.count(t.artists))])
}

/// The first `c` on History: a second clears it.
pub fn history_clear_again() -> &'static str {
    tr("Press c again to clear the history")
}

#[cfg(test)]
mod tests {
    use nori_core::remote::{wire::Refusal, RemoteDevice};
    use super::*;

    #[test]
    fn a_provider_playlist_is_uncounted_until_it_opens() {
        let playlist = Playlist { id: "pl-deezer-123".into(), name: "Rain".into(), song_count: Some(0), comment: Some("By Ann".into()), ..Default::default() };
        assert_eq!(playlist_line(&playlist), "By Ann");
        let choice = nori_core::menus::PlaylistChoice { playlist, adds: vec![0], holds: 0, refused: None };
        assert_eq!(playlist_choice(&choice, 1, |_| String::new()), "Rain");
        let mut detail = PlaylistDetail::new(choice.playlist, vec![]);
        detail.filling = true;
        assert_eq!(playlist_caption(&detail), "More songs on the way");
        detail.filling = false;
        assert_eq!(playlist_caption(&detail), "0 songs");
        detail.playlist.id = "pl-123".into();
        assert_eq!(playlist_line(&detail.playlist), "0 songs");
    }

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
        use nori_core::transport::FailureKind;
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
}
