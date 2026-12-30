//! What the app asks as typed JSON: the shared settings pages, plugins, a provider's sign-in,
//! backups, hosting a jam and the smart playlist editor (docs/developers/iphone.md).
//!
//! One door, [`nori_ios_phone`]: an [`Ask`] as JSON in, `{"value"}` or `{"error", "detail"}` or
//! `{"refused"}` out. The Swift side has the same asks as an enum (`iphone/App/Core/Ask.swift`). An ask
//! may wait on the network, so all are asked off the main thread.

mod account;
mod backup;
mod jam;
mod loops;
pub(crate) mod player;
mod plugins;
mod report;
pub(crate) mod settings;
mod slots;
mod shelves;
pub(crate) mod signed;
mod smart;

use std::ffi::c_char;
use std::path::{Path, PathBuf};

use nori_core::transport::NetError;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::session::{c_text, with_session};

pub(crate) use jam::called;
pub(crate) use plugins::{open as open_plugins, opened, plugged};

/// Plugins or what one shows changed: read them again. `flag` 1: what they put on Home did too.
pub const REPORT_PLUGINS: i32 = 33;
/// A plugin says something: `text` its words, `id` the plugin, `flag` 1 for a problem.
pub const REPORT_PLUGIN_NOTICE: i32 = 34;
/// A provider's page to sign in on: `id` the profile, `text` the address.
pub const REPORT_SIGN_IN: i32 = 35;
/// A cast started, changed or ended: read what plays and the outputs again.
pub const REPORT_CAST: i32 = 36;
/// The settings in effect changed by themselves (a plugin's override): read them again.
pub const REPORT_SETTINGS: i32 = 37;
/// What the open profile offers changed: read the rules again.
pub const REPORT_RULES: i32 = 38;
/// A profile's picture changed.
pub const REPORT_PICTURED: i32 = 39;
/// Downloads or work on saved songs started: follow the Downloads page until it is done.
pub const REPORT_WORKING: i32 = 40;
/// A library sync started or ended.
pub const REPORT_SYNCING: i32 = 41;
/// A code to sign in with: `text` is `{kind: code|expired|answer, ...}`, `id` the profile.
pub const REPORT_SIGN_IN_CODE: i32 = 42;
/// Someone knocks at the jam, or asks it for a song: `text` as [`called`] has it.
pub const REPORT_JAM_CALLED: i32 = 43;

/// A number typed in a band's editor.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum EqField {
    Frequency,
    Gain,
    Q,
}

/// What the app asks.
#[derive(Debug, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Ask {
    /// The network requests go out on: `unmetered`, `metered` or `offline`.
    Network { kind: String },

    /// The app starts, before anything opens; `killed`: its last run ended out of sight, by the user or iOS.
    Started { killed: bool },

    /// The settings' pages the open profile has, by name.
    SettingsPages,
    SettingsPage { page: String },
    /// Every page's rows, for the settings' search: `[{page, sections}]`.
    SettingsAll,
    /// A maintenance action from Settings or Downloads.
    SettingsDo { action: String },
    /// Every setting's value by name, as in effect.
    SettingsValues,
    /// What the settings ask of the screen as it stands: `{awake, watchesCharging, protecting, hideBar,
    /// dimAfterMs, dim}`; `lyrics`: they are on it.
    Screen { wide: bool, charging: bool, lyrics: bool },
    /// Where burn-in protection that began at `since` draws the screen now: `{x, y, nextMs}`, in points.
    Drift { now: i64, since: i64 },

    /// The installed plugins, in `lang`.
    Plugins { lang: String },
    /// What the repos offer: `{offers, failed, categories}`.
    PluginOffers,
    /// The first screen's rows, given the provider plugin IDs in the last catalog.
    WelcomeChoices { offered: Vec<String> },
    /// An offer's README as blocks.
    PluginReadme { id: String },
    /// A plugin's icon, a PNG in base64; null without one.
    PluginIcon { id: String },
    PluginTurn { id: String, on: bool },
    PluginAllOff { off: bool },
    PluginPlace { id: String, index: u32 },
    PluginHold { id: String, held: bool },
    /// Row `row` takes `value`: `{switch}`, `{choice}`, `{flags}`, `{level}` or `{text}`.
    PluginSet { id: String, row: String, value: plugins::RowValue },
    PluginFlag { id: String, row: String, at: u32 },
    PluginAct { id: String, row: String },
    PluginUninstall { id: String },
    /// The install sheet of the package at `path`.
    PluginPreviewFile { path: String, lang: String },
    /// The install sheet of `version` of offer `id` in `repo`.
    PluginPreview { repo: String, id: String, version: String, lang: String },
    /// Installs what the last preview showed.
    PluginInstall,
    PluginAllowAnyHost { id: String },
    /// A plugin's files and where each stands; and that they may come over mobile data.
    PluginAssets { id: String },
    PluginMobileAssets { id: String },
    PluginUpdate,
    /// Why plugins were stopped at this start; null when they weren't.
    PluginSafeStart,
    Repos,
    RepoAdd { typed: String },
    RepoRemove { url: String },
    RepoRename { url: String, name: String },
    /// A service a plugin browses for, found by the app's Bonjour.
    ServiceFound { kind: String, name: String, host: String, port: u16, txt: std::collections::BTreeMap<String, String> },
    /// What plugins add to the menu of an item, and one of them picked ([`slots`]).
    PluginMenu { of: slots::Thing, lang: String },
    PluginMenuRun { of: slots::Thing, plugin: String, action: String, to: Option<u8> },
    /// The lines plugins add to a song's info.
    PluginInfo { list: u64, index: usize, lang: String },
    /// The sleeve a plugin gives song `key` of the queue, and the loop at `url` brought to a file.
    PluginArtwork { key: String },
    PluginLoop { key: String, url: String },
    /// The lines plugins say under the player's output.
    PluginStatus,
    /// The plugins whose rows show on the devices sheet too.
    PluginDevices { lang: String },
    /// The player is on screen and the app in front, or not: plugins' while-visible timers run only then.
    PlayerShown { shown: bool },
    /// The outputs plugins cast to, and the cast running: `{targets, cast}`.
    Casts,
    CastTo { plugin: String, id: String, name: String },
    CastStop,
    /// The devices sheet opened or closed: plugins look for devices only meanwhile.
    OutputPicker { open: bool },

    /// How profile `id`'s account stands and signs in.
    /// How saved profile `id`'s account stands and the ways to sign in: `{state, ways, name, guide, identities}`.
    Account { id: String },
    /// The account of a profile not open is no longer looked at.
    AccountLeft,
    /// What choosing `kind` for a new profile leads to: `Form`, `Account` or `AddNow`.
    FirstStep { kind: String },
    /// What to show about the open profile's account: null, or `{kind: offer|close|code|page, ended, url}`;
    /// `added` (`remind`, `signIn`, `guest`) says how it was just added.
    SignInDue { #[serde(default)] added: Option<String> },
    /// What the offer's sign-in opens, as `signInDue` says it.
    SignInWay,
    /// The ended session's offer no longer comes back.
    SignInQuiet,
    /// Whether the sign-in page at `address` holding `cookies` is done.
    SignInDone { id: String, address: String, cookies: String },
    SignIn { id: String, answer: String },
    SignInCode { id: String },
    SignInCodeStop,
    SignOut { id: String },
    Identities { id: String },
    ChooseIdentity { id: String, index: u32 },

    /// Saves a sealed backup at `path`.
    BackupMake { path: String, password: String },
    BackupRestore { path: String, password: String },

    /// The jam hosted here, or where starting one stands.
    JamHosted,
    JamStart { choice: jam::Choice },
    JamEnd,
    /// Changes the hosted jam: `along`, `askFirst`, `autoAccept`, `nearby` or `remoteSongs`.
    JamSet { what: String, on: bool },
    JamDecide { request: u64, accept: bool },
    /// Answers who (`member`) or what (`request`) is asked about over the app.
    JamAnswer { member: Option<String>, request: u64, accept: bool },
    JamSeen,
    JamPromote { member: String, admin: bool },
    JamKick { member: String },

    /// The editor's fields and operators.
    SmartSchema,
    /// The equalizer shown back to flat, its pre-amp automatic.
    EqReset,
    /// The pre-amp worked out from the bands, or held where it is.
    EqAutoPreamp { on: bool },
    /// What was typed for a band's `field` ("1.2k", "-3 dB"); false when it reads as nothing or changes nothing.
    EqTyped { index: u32, field: EqField, text: String },
    /// Switches on the preset in `text` (AutoEQ's or Equalizer APO's); false when it has no filters.
    EqImport { text: String },
    /// The sounds saved under a name.
    SoundProfiles,
    /// Saves the sound now as `name`; one saved over keeps the devices it is chosen for.
    SoundProfileSave { name: String },
    /// Makes a saved sound the one now; false when it can't be read.
    SoundProfileApply { name: String },
    SoundProfileDelete { name: String },
    /// The schemes to offer for a server's address typed without one.
    UrlSchemes { url: String },
    /// What the Library's albums or songs can be filtered by, or those on the page of `scope`.
    LibraryFacets { albums: bool, scope: Option<Scope> },
    /// Leaves of the Library's albums or songs only these; nothing given leaves them all.
    LibraryNarrow { albums: bool, to: Narrowing },
    /// What `to` leaves of the albums or songs on the page of `scope`, as that page's section and list.
    ScopeLeft { albums: bool, scope: Scope, to: Narrowing },
    /// What the downloads are doing: `{now, head, waiting, failed, asks, marks, automatic}`, `since` the last answer's `now`.
    Downloading { #[serde(default)] since: i64 },
    /// The next `n` songs to play, as rows.
    UpNext { n: usize },
    DownloadsStopAll,
    DownloadsRetry { list: u64, index: usize },
    DownloadsRetryFailed,
    /// The whole problem report under `header`, written to a file: its path.
    Report { header: String },
    /// Whether the crash at `at` is still to be offered for a report.
    CrashFirst { at: i64 },
    /// The address of a new issue about `crash`, and the whole of it.
    CrashLink { version: String, platform: String, crash: String },
    /// Looks for a newer nori, when it is time to or `asked`.
    UpdateCheck { asked: bool },
    UpdateLater { version: String },
    UpdateInstalling,
    /// What the update just installed brought, once.
    Changelog,
    /// Runs a plugin's command, as a shortcut asks.
    PluginCommand { plugin: String, command: String },
    /// What the app calls each kind of device.
    KindWords { phone: String, desktop: String, terminal: String, guest: String, tv: String, browser: String },
    /// Installs the plugins the synced profiles need, each from its repo.
    NeededInstall,
    /// Home pulled down: what is stored of it goes, so that it is read from the server, and the library syncs.
    HomeRefresh,
    /// What the widgets' shelves show: the day's mixes, and `limit` albums at random.
    GlanceMixes,
    GlanceAlbums { limit: u32 },
    /// What Home shows at its top, nori being signed `until` (Unix seconds): `{shows, offers}`, the support card and
    /// whether the queue left may be offered; `ending`: Home says that the signature runs out. And the card closed or
    /// tapped.
    SupportCard { until: i64, ending: bool },
    SupportCardClosed,
    /// Forgets a recent search, or with none given all of them.
    SearchForget { query: Option<String> },

    /// A smart playlist as the editor holds it; `id` empty for a new one. Null for one it can't show.
    SmartOpen { id: String },
    SmartSave { draft: smart::Draft },
    SmartDelete { id: String },
}

/// A genre's page by its name, or a decade's by its first year.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Scope {
    Genre(String),
    Decade(u32),
}

impl Scope {
    fn filter(&self) -> nori_core::browse::LibraryFilter {
        match self {
            Scope::Genre(name) => nori_core::browse::genre_scope(name.clone()),
            Scope::Decade(start) => nori_core::browse::decade_scope(*start),
        }
    }
}

/// What a Filter leaves; nothing given leaves it all.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Narrowing {
    favorites: bool,
    genre: Option<String>,
    year: u32,
    grouping: Option<String>,
    mood: Option<String>,
    release_type: Option<String>,
    compilation: Option<bool>,
    /// Of the songs: what Find holds, looked for in all of them.
    find: String,
}

impl From<Narrowing> for crate::pages::Narrowed {
    fn from(n: Narrowing) -> Self {
        let Narrowing { favorites, genre, year, grouping, mood, release_type, compilation, find } = n;
        let filter = nori_core::browse::LibraryFilter { genre, year_from: year, year_to: year, grouping, mood, compilation, release_type, find };
        crate::pages::Narrowed { favorites, filter }
    }
}

fn unread(e: nori_core::CoreError) -> Failed {
    Failed::Refused("Database".into(), Some(e.to_string()))
}

/// How an ask failed, besides an ask no session could take.
pub(crate) enum Failed {
    Net(NetError),
    /// A refusal by its name, for the app to word, and its detail.
    Refused(String, Option<String>),
    /// No session is open.
    Closed,
}

impl From<NetError> for Failed {
    fn from(e: NetError) -> Failed {
        Failed::Net(e)
    }
}

type Answer = Result<Value, Failed>;

/// `f` with the open session.
fn open<T>(f: impl FnOnce(&nori_host::session::Session) -> T) -> Result<T, Failed> {
    with_session(f).ok_or(Failed::Closed)
}

fn answered(dir: &Path, ask: Ask) -> Answer {
    use nori_host::session::Chore;
    Ok(match ask {
        Ask::Network { kind } => {
            use nori_core::transport::Network;
            nori_http::set_network(match kind.as_str() {
                "metered" => Network::Metered,
                "offline" => Network::Offline,
                _ => Network::Unmetered,
            });
            with_session(|s| s.network_cost_changed());
            Value::Null
        }
        Ask::Started { killed } => plugins::last_run(killed),
        Ask::SettingsPages => settings::pages(dir),
        Ask::SettingsPage { page } => settings::page(dir, &page)?,
        Ask::SettingsAll => settings::all(dir)?,
        Ask::SettingsValues => settings::values(dir),
        Ask::Screen { wide, charging, lyrics } => settings::screen(dir, wide, charging, lyrics),
        Ask::Drift { now, since } => {
            let d = nori_look::burn_in::drift(now, since);
            json!({ "x": d.x_dp, "y": d.y_dp, "nextMs": nori_look::burn_in::next_move_ms(now) })
        }
        Ask::SettingsDo { action } => {
            let chore = match action.as_str() {
                "SyncLibrary" => Chore::SyncLibrary,
                "DownloadLibrary" => Chore::DownloadLibrary,
                "KeepLibrary" => Chore::KeepLibrary,
                "StopKeepingLibrary" => Chore::StopKeepingLibrary,
                "ClearDownloads" => Chore::ClearDownloads,
                "ClearStream" => Chore::ClearStream,
                "ClearCovers" => Chore::ClearCovers,
                "ClearLyrics" => Chore::ClearLyrics,
                _ => return Err(Failed::Refused("unknown".into(), Some(action))),
            };
            open(|s| {
                if matches!(chore, Chore::ClearDownloads | Chore::ClearStream | Chore::ClearCovers | Chore::ClearLyrics) {
                    settings::clearing(true);
                }
                s.action(chore);
                // A failed download clear reports DownloadFailed instead of Done.
                if chore == Chore::ClearDownloads {
                    settings::clearing(false);
                }
            })?;
            Value::Null
        }
        Ask::Account { id } => account::state(dir, &id)?,
        Ask::AccountLeft => account::left(),
        Ask::FirstStep { kind } => account::first_step(&kind),
        Ask::WelcomeChoices { offered } => account::welcome_choices(offered),
        Ask::SignInDue { added } => account::due(added.as_deref())?,
        Ask::SignInWay => account::way()?,
        Ask::SignInQuiet => account::quiet()?,
        Ask::SignInDone { id, address, cookies } => account::done(dir, &id, address, cookies),
        Ask::SignIn { id, answer } => account::sign_in(dir, &id, answer)?,
        Ask::SignInCode { id } => account::code(dir, &id)?,
        Ask::SignInCodeStop => account::stop_code(),
        Ask::SignOut { id } => account::sign_out(dir, &id)?,
        Ask::Identities { id } => account::identities(dir, &id)?,
        Ask::ChooseIdentity { id, index } => account::choose(dir, &id, index)?,
        Ask::BackupMake { path, password } => backup::make(&PathBuf::from(path), &password)?,
        Ask::BackupRestore { path, password } => backup::restore(&PathBuf::from(path), &password)?,
        Ask::JamHosted => jam::hosted()?,
        Ask::JamStart { choice } => jam::start(choice)?,
        Ask::JamEnd => jam::end()?,
        Ask::JamSet { what, on } => jam::set(&what, on)?,
        Ask::JamSeen => jam::seen()?,
        Ask::JamDecide { request, accept } => jam::act(nori_core::remote::wire::Op::Decide { request, accept })?,
        Ask::JamAnswer { member, request, accept } => jam::answer(member, request, accept)?,
        Ask::JamPromote { member, admin } => jam::act(nori_core::remote::wire::Op::Promote { member, admin })?,
        Ask::JamKick { member } => jam::act(nori_core::remote::wire::Op::Kick { member })?,
        Ask::GlanceMixes => shelves::mixes()?,
        Ask::GlanceAlbums { limit } => shelves::albums(limit)?,
        Ask::EqReset => json!(crate::pages::sound_tool(nori_core::settings_store::SoundTool::ResetBands) == 1),
        Ask::EqAutoPreamp { on } => json!(crate::pages::sound_tool(nori_core::settings_store::SoundTool::AutoPreamp { automatic: on }) == 1),
        Ask::EqTyped { index, field, text } => {
            use nori_core::settings::BandField;
            let field = match field { EqField::Frequency => BandField::Frequency, EqField::Gain => BandField::Gain, EqField::Q => BandField::Q };
            json!(with_session(|s| s.core.session.settings.edit_typed(index, field, &text).map(|effect| s.applied(effect))).flatten().is_some())
        }
        Ask::EqImport { text } => json!(crate::pages::sound_tool(nori_core::settings_store::SoundTool::Import { text }) == 1),
        Ask::SoundProfiles => settings::sound_profiles()?,
        Ask::SoundProfileSave { name } => settings::sound_profile_save(name)?,
        Ask::SoundProfileApply { name } => settings::sound_profile_apply(&name)?,
        Ask::SoundProfileDelete { name } => settings::sound_profile_delete(name)?,
        Ask::UrlSchemes { url } => json!(nori_core::settings::server_url_schemes(url)),
        Ask::LibraryFacets { albums, scope } => {
            let f = open(|s| s.core.library_facets_in(albums, scope.map(|s| s.filter()).unwrap_or_default()))?.map_err(unread)?;
            json!({ "genres": f.genres, "years": f.years, "groupings": f.groupings, "moods": f.moods, "releaseTypes": f.release_types, "compilations": f.has_compilations })
        }
        Ask::LibraryNarrow { albums, to } => {
            crate::pages::narrow(albums, to.into());
            Value::Null
        }
        Ask::ScopeLeft { albums, scope, to } => {
            use nori_core::{OriginKind, PageOrigin};
            let from = match &scope {
                Scope::Genre(name) => PageOrigin::new(OriginKind::Genre, name),
                Scope::Decade(start) => PageOrigin::new(OriginKind::Songs, format!("decade:{start}")),
            };
            let core = open(|s| s.core.clone())?;
            let left = crate::pages::scope_left(&core, scope.filter(), albums, to.into(), from).map_err(unread)?;
            crate::pages::marked(&left).unwrap_or(left)
        }
        Ask::Downloading { since } => open(|s| downloading(s, since))?.map_err(unread)?,
        Ask::UpNext { n } => open(|s| player::up_next(s, n))?,
        Ask::DownloadsStopAll => {
            open(|s| s.downloads_stop_all())?;
            Value::Null
        }
        Ask::DownloadsRetry { list, index } => {
            use nori_core::Keyed;
            if let Some(song) = crate::pages::list_song(list, index) {
                open(|s| s.downloads_retry(&song.key()))?;
            }
            Value::Null
        }
        Ask::DownloadsRetryFailed => {
            open(|s| s.downloads_retry_failed())?;
            Value::Null
        }
        Ask::Report { header } => report::whole(dir, &header)?,
        Ask::CrashFirst { at } => report::first(dir, at),
        Ask::CrashLink { version, platform, crash } => report::crash(version, platform, crash),
        Ask::UpdateCheck { asked } => report::check(asked)?,
        Ask::UpdateLater { version } => report::later(version)?,
        Ask::UpdateInstalling => report::installing()?,
        Ask::Changelog => report::changelog()?,
        Ask::PluginCommand { plugin, command } => {
            if let Some(p) = plugged() {
                p.host.command(nori_plugins::Command { plugin, command });
            }
            Value::Null
        }
        Ask::KindWords { phone, desktop, terminal, guest, tv, browser } => {
            crate::remote::call_kinds(nori_core::remote::KindWords { phone, desktop, terminal, guest, tv, browser });
            Value::Null
        }
        Ask::NeededInstall => {
            let needed = crate::sync::needed_plugins();
            json!(nori_core::transport::block_on(crate::kinds().install_needed(needed)).len())
        }
        Ask::HomeRefresh => {
            open(|s| {
                if s.client.offline_mode() {
                    return;
                }
                if let Err(e) = s.client.drop_cached(nori_core::browse::home_refresh_drops()) {
                    nori_core::alog::info(&format!("ios: Home's stored pages stay: {e}"));
                }
                if s.rules().indexed {
                    s.action(Chore::SyncLibrary);
                }
            })?;
            Value::Null
        }
        Ask::SupportCard { until, ending } => signed::card(until, ending)?,
        Ask::SupportCardClosed => signed::closed()?,
        Ask::SearchForget { query } => {
            // Out of the history's own store: what is shown reads it again.
            let _ = open(|s| match query {
                Some(q) => s.core.search_forget_one(q),
                None => s.core.search_forget(),
            })?;
            Value::Null
        }
        Ask::SmartSchema => smart::schema(),
        Ask::SmartOpen { id } => smart::open_draft(&id)?,
        Ask::SmartSave { draft } => smart::save(draft)?,
        Ask::SmartDelete { id } => smart::delete(id)?,
        plugin => return plugins::answered(dir, plugin),
    })
}

/// The downloads for their page, their card and the rows' rings: what runs (`head`: a batch's songs arriving, or
/// saved ones worked on), how many songs wait and failed, whether stopping them all asks first, and each song's
/// mark by its key, those done only from `since` on.
fn downloading(s: &nori_host::session::Session, since: i64) -> Result<Value, nori_core::CoreError> {
    use nori_core::transfers::Progress;
    let now = nori_core::db::now_ms();
    let counts = s.core.download_queue_counts()?;
    let head = match s.progress() {
        Some(Progress::Fetching(n)) => {
            json!({ "position": n.position, "total": n.total, "permille": n.permille, "bps": s.core.download_speed_eta()[0], "eta": n.eta_s, "held": n.kind == nori_core::transfers::NoticeKind::Waiting })
        }
        Some(Progress::Processing { work: w, .. }) => json!({ "lyrics": w.lyrics, "analysing": w.analysing, "beats": w.beats, "permille": w.permille, "eta": w.eta_s }),
        None => Value::Null,
    };
    let marks: serde_json::Map<String, Value> = s.core.transfers().with(|t| t.marks_since(since)).into_iter().map(|(id, phase, facts)| {
        let facts = facts.map(|f| json!([f.percent, f.speed_bps, f.eta_s]));
        (id.text().into_owned(), json!({ "phase": format!("{phase:?}"), "facts": facts }))
    }).collect();
    Ok(json!({ "now": now, "head": head, "automatic": s.core.auto_download_library(), "waiting": counts.waiting, "failed": counts.failed, "asks": nori_core::menus::stop_all_asks(counts.waiting + counts.failed), "marks": marks }))
}

/// `answer` as the door hands it over.
fn sealed(answer: Answer) -> Value {
    match answer {
        Ok(value) => json!({ "value": value }),
        Err(Failed::Net(e)) => {
            let (code, detail) = crate::account::fail(e);
            json!({ "error": code, "detail": detail })
        }
        Err(Failed::Refused(why, detail)) => json!({ "refused": why, "detail": detail }),
        Err(Failed::Closed) => json!({ "refused": "closed" }),
    }
}

/// Answers `ask` (an [`Ask`] as JSON) over the app's data in `data_dir`, as JSON to free. Blocks.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_phone(data_dir: *const c_char, ask: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let (dir, ask) = (PathBuf::from(c_text(data_dir)), c_text(ask));
        let answer = match serde_json::from_str::<Ask>(&ask) {
            Ok(ask) => {
                let answer = answered(&dir, ask);
                plugins::tell_screens();
                answer
            }
            Err(e) => {
                nori_core::alog::info(&format!("phone: an ask the library doesn't know: {e}"));
                Err(Failed::Refused("unknown".into(), Some(e.to_string())))
            }
        };
        crate::pages::owned(&sealed(answer))
    })
}

/// `ask` answered as the door answers it, for the other modules' tests.
#[cfg(test)]
pub(crate) fn ask_for_test(ask: Value) -> Value {
    sealed(answered(Path::new(""), serde_json::from_value(ask).expect("an ask the library knows")))
}

#[cfg(test)]
mod tests;
