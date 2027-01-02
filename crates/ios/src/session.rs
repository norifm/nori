//! The one open session. C entry points have no handle to carry one, so it lives in a process-wide slot.

use std::collections::VecDeque;
use std::ffi::{c_char, CStr, CString};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};

use nori_core::profiles::CurveNotice;
use nori_core::remote::Discovery;
use nori_core::rules::QueueMoment;
use nori_core::settings::SavedServer;
use nori_core::settings::StoredPrefs;
use nori_core::transport::NetError;
use nori_core::PlaybackError;
use nori_engine::{AudioOutput, Event, State};
use nori_host::session::{Note, Open, OpenError, Out, Said, Session};
use nori_host::Level;
use nori_http::Http;

/// How much decoded audio the engine may hold. Every iPhone that runs iOS 18 has at least 3 GB.
const MEMORY_MB: u32 = 192;

/// This device, as the account's other devices and a jam list it. iOS gives an app no name the user chose.
pub(crate) const DEVICE_NAME: &str = "iPhone";

/// [`Report::kind`]: the engine's state changed. [`Report::state`] is a [`STATE_IDLE`] value.
pub const REPORT_STATE: i32 = 1;
/// The audible song changed. [`Report::id`] is the song, [`Report::index`] its place, [`Report::jumps`]
/// how many jumps had been asked for.
pub const REPORT_SONG: i32 = 2;
/// The song restarted (repeat one). Fields as [`REPORT_SONG`].
pub const REPORT_LOOPED: i32 = 3;
/// A seek or jump landed, or a position tick. [`Report::ms`] is the position.
pub const REPORT_POSITION: i32 = 4;
/// Playback failed. [`Report::flag`] is the NORI_PLAYBACK_* code, [`Report::text`] the diagnostic.
pub const REPORT_ERROR: i32 = 5;
/// The music changed output. [`Report::text`] is the device name.
pub const REPORT_OUTPUT: i32 = 6;
/// Playback ran dry (`flag` 1) or resumed (`flag` 0).
pub const REPORT_BUFFERING: i32 = 7;
/// Playback stopped by itself. [`Report::jumps`] is the play number.
pub const REPORT_STOPPED: i32 = 8;
/// A note. [`Report::flag`] is its code, [`Report::index`] its count or failure code, and
/// [`Report::text`] the failure detail.
pub const REPORT_NOTE: i32 = 9;
/// The server answered (`flag` 1) or did not (`flag` 0, [`Report::text`] is why).
pub const REPORT_REACHABLE: i32 = 10;
/// Lyrics arrived for [`Report::id`]. The record itself is a later call.
pub const REPORT_LYRICS: i32 = 11;
/// A live stream's title. [`Report::text`].
pub const REPORT_TITLE: i32 = 13;
/// A mix became audible (`flag` 1) or ended (`flag` 0).
pub const REPORT_MIXING: i32 = 14;
/// An unreachable song is waiting for the offline bridge. [`Report::jumps`] is the play number.
pub const REPORT_BRIDGE: i32 = 15;
/// The place moved without a jump. [`Report::index`] and [`Report::ms`].
pub const REPORT_PLACED: i32 = 16;
/// Whether the CPU must stay awake (`flag` 1) or may sleep (`flag` 0).
pub const REPORT_AWAKE: i32 = 17;
/// The other devices changed, or the one playing (remote control): read what plays and the devices again.
pub const REPORT_REMOTE: i32 = 18;
/// Another device set the volume; the app sets the system's. [`Report::ms`] is it in thousandths.
pub const REPORT_VOLUME: i32 = 19;
/// A jam join result. [`Report::flag`] is the NORI_JAM_* code.
pub const REPORT_JAM_JOINED: i32 = 20;
/// The jam left: `flag` 1 when the profile to go back to is the active one (to open), 0 when there is none.
pub const REPORT_JAM_LEFT: i32 = 21;
/// The AutoEQ curve of the output music moved to was offered (`flag` 1) or applied without asking (`flag`
/// 0). [`Report::text`] is the curve, [`Report::id`] the output; `nori_ios_curve_answer` applies or
/// undoes it for the connection identified by [`Report::jumps`].
pub const REPORT_CURVE: i32 = 22;
/// The hearts changed (`nori_ios_starred` reads them again).
pub const REPORT_STARRED: i32 = 23;
/// A song waits for the network (`flag` 1), tried again by itself, or no longer (`flag` 0).
pub const REPORT_WAITING: i32 = 24;
/// Downloaded songs offered an analysis: [`Report::index`] of them, about [`Report::ms`] minutes; `flag` bit 1
/// when an update changed the analysis (else AutoMix was turned on), bit 2 when it uses a lot of battery.
/// `nori_ios_analyse_downloads` is the yes.
pub const REPORT_ANALYSIS_OFFER: i32 = 26;
/// The support service answered (`nori_ios_support_give`, `_refresh`, `_manage`): `flag` is a `SUPPORT_*`
/// (crates/ios/src/support.rs), `text` the page to open or why not, `index` 1 when a monthly payment runs in
/// another currency.
pub const REPORT_SUPPORT: i32 = 27;
/// The mix planned out of the song changed: read what plays again.
pub const REPORT_MIX_OUT: i32 = 28;
/// Imported playlists synced by themselves: the playlists, and one shown, are read again.
pub const REPORT_IMPORTED: i32 = 29;
/// A download asks first: [`Report::index`] songs of about [`Report::ms`] bytes, [`Report::text`] the bytes
/// free (empty: not known), `flag` 1 when they fit. Pass the request in [`Report::id`] to `nori_ios_download_answer`.
pub const REPORT_DOWNLOAD_ASK: i32 = 30;
/// Sync told the app something: `flag` is a `SYNC_*` (crates/ios/src/sync.rs).
pub const REPORT_SYNC: i32 = 31;

pub const STATE_IDLE: i32 = 0;
pub const STATE_PLAYING: i32 = 1;
pub const STATE_PAUSED: i32 = 2;
pub const STATE_ENDED: i32 = 3;

/// Only the C callback sees pointers, valid for that call. Until then reports own or borrow their strings.
#[repr(C)]
#[derive(Default)]
pub struct Report<T = *const c_char, V = *const serde_json::Value> {
    pub kind: i32,
    pub state: i32,
    pub index: i32,
    pub ms: i64,
    pub jumps: u64,
    pub flag: i32,
    pub id: T,
    pub text: T,
    pub fields: V,
}

type Packed = Report<String, Option<serde_json::Value>>;

pub type ReportFn = unsafe extern "C" fn(*const Report);

struct Mail {
    q: Mutex<VecDeque<Said>>,
    cv: Condvar,
}

/// The session itself is shared, never locked: a door asking the server holds up no other door.
static SESSION: Mutex<Option<Arc<Session>>> = Mutex::new(None);
static MAIL: OnceLock<Mail> = OnceLock::new();
static OUT: Once = Once::new();
static HOOK: Mutex<Option<ReportFn>> = Mutex::new(None);
/// The scene can change before sync or the playback session has opened.
static FOREGROUND: Mutex<bool> = Mutex::new(true);

pub(crate) fn in_foreground() -> bool {
    *FOREGROUND.lock().unwrap_or_else(|e| e.into_inner())
}

fn scene_changed(visible: bool) {
    *FOREGROUND.lock().unwrap_or_else(|e| e.into_inner()) = visible;
    crate::sync::shown();
}

fn mail() -> &'static Mail {
    MAIL.get_or_init(|| Mail {
        q: Mutex::new(VecDeque::new()),
        cv: Condvar::new(),
    })
}

fn enqueue(said: Said) {
    let mail = mail();
    mail.q
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(said);
    mail.cv.notify_one();
}

fn deliver() {
    let mail = mail();
    loop {
        let batch: Vec<Said> = {
            let mut q = mail.q.lock().unwrap_or_else(|e| e.into_inner());
            while q.is_empty() {
                q = mail.cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            q.drain(..).collect()
        };
        for said in batch {
            if let Some(report) = pack(said) {
                emit(report);
            }
        }
    }
}

/// A report of the app's own (a jam joined or left), from any thread: `flag`, `index` and `text` as its
/// kind says.
pub(crate) fn report(kind: i32, flag: i32, index: i32, text: &str) {
    report_of(kind, flag, index, "", text);
}

/// [`report`] about `id`.
pub(crate) fn report_of(kind: i32, flag: i32, index: i32, id: &str, text: &str) {
    emit(Report { kind, flag, index, id, text, ..Report::default() });
}

/// A structured report. The callback borrows the fields for this call only.
pub(crate) fn report_fields(kind: i32, flag: i32, id: &str, fields: serde_json::Value) {
    emit(Report { kind, flag, id, fields: Some(fields), ..Report::default() });
}

fn emit(p: Report<impl AsRef<str>, Option<serde_json::Value>>) {
    let cb = *HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(cb) = cb else { return };
    let (id, text) = (c(p.id.as_ref()), c(p.text.as_ref()));
    let report = Report {
        kind: p.kind, state: p.state, index: p.index, ms: p.ms, jumps: p.jumps, flag: p.flag,
        id: id.as_ptr(), text: text.as_ptr(), fields: p.fields.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
    };
    // SAFETY: nori_ios_on_report registers a live callback. The strings and fields outlive the call.
    unsafe { cb(&report) };
}

pub(crate) fn c(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

fn ix(i: usize) -> i32 {
    i32::try_from(i).unwrap_or(-1)
}

fn state_code(s: State) -> i32 {
    match s {
        State::Idle => STATE_IDLE,
        State::Playing => STATE_PLAYING,
        State::Paused => STATE_PAUSED,
        State::Ended => STATE_ENDED,
    }
}

fn plain(kind: i32) -> Packed {
    Report { kind, ..Report::default() }
}

/// Dispatch once per message. Search results and the end of a jam have their own callbacks.
fn pack(said: Said) -> Option<Packed> {
    Some(match said {
        Said::Engine(e) => return pack_event(e),
        Said::Lyrics(now) => Report { id: now.song().map(|k| k.text().into_owned()).unwrap_or_default(), ..plain(REPORT_LYRICS) },
        Said::Note(n) => {
            let (flag, index, text) = note(n);
            Report { flag, index, text, ..plain(REPORT_NOTE) }
        }
        Said::Reachable(Ok(())) => Report { flag: 1, ..plain(REPORT_REACHABLE) },
        Said::Reachable(Err(e)) => Report { text: e.to_string(), ..plain(REPORT_REACHABLE) },
        Said::Remote => plain(REPORT_REMOTE),
        Said::JamEnded { host } => {
            crate::jam::left(Some(host));
            return None;
        }
        Said::Search(v) => {
            crate::pages::search_indexed(&v);
            return None;
        }
        Said::JamCalled(call) => Report { fields: Some(crate::phone::called(&call)), ..plain(crate::phone::REPORT_JAM_CALLED) },
        Said::Volume(v) => Report { ms: (v * 1000.0).round() as i64, ..plain(REPORT_VOLUME) },
        Said::Starred => plain(REPORT_STARRED),
        Said::Imported => plain(REPORT_IMPORTED),
        Said::Overridden => plain(crate::phone::REPORT_SETTINGS),
        Said::Rules => plain(crate::phone::REPORT_RULES),
        Said::Pictured => plain(crate::phone::REPORT_PICTURED),
        Said::Working => plain(crate::phone::REPORT_WORKING),
        Said::Syncing { changed } => Report { flag: i32::from(changed), ..plain(crate::phone::REPORT_SYNCING) },
        Said::NetworkBack | Said::Update(_) => return None,
        Said::AnalysisOffer(o) => Report {
            index: o.songs as i32, ms: o.minutes.into(),
            flag: i32::from(o.reason == nori_core::automix::AnalysisReason::Changed) | i32::from(o.heavy) << 1,
            ..plain(REPORT_ANALYSIS_OFFER)
        },
        Said::DownloadAsk(id, a) => download_report(id, Some(a), false),
        Said::DownloadMobile(id, a) => download_report(id, a, true),
        Said::Curve { arrival, notice } => {
            let (flag, id, text) = match notice {
                CurveNotice::Offer { output, entry } => (1, output, entry.name),
                CurveNotice::Applied { output, curve, .. } => (0, output, curve),
            };
            Report { jumps: arrival, flag, id, text, ..plain(REPORT_CURVE) }
        }
    })
}

/// A download asked about only for using mobile data comes without a size.
fn download_report(request: u64, size: Option<nori_core::transfers::DownloadAsk>, mobile: bool) -> Packed {
    let mut report = Report { id: request.to_string(), flag: i32::from(mobile) << 1, ..plain(REPORT_DOWNLOAD_ASK) };
    if let Some(a) = size {
        report.index = i32::try_from(a.songs).unwrap_or(i32::MAX);
        report.ms = i64::try_from(a.bytes).unwrap_or(i64::MAX);
        report.text = a.free_bytes.map(|f| f.to_string()).unwrap_or_default();
        report.flag |= i32::from(a.fits);
    }
    report
}

fn pack_event(e: Event) -> Option<Packed> {
    Some(match e {
        Event::State(state) => {
            crate::sync::playing(state == State::Playing);
            Report { state: state_code(state), ..plain(REPORT_STATE) }
        }
        Event::Song { index, id, jumps, .. } => {
            with_session(|s| crate::pages::warm_around(s, index));
            Report { index: ix(index), jumps, id: id.text().into_owned(), ..plain(REPORT_SONG) }
        }
        Event::Looped { index, id, jumps, .. } => Report { index: ix(index), jumps, id: id.text().into_owned(), ..plain(REPORT_LOOPED) },
        Event::Position { index, ms, jumps, .. } => Report { index: ix(index), ms, jumps, ..plain(REPORT_POSITION) },
        Event::Error { id, kind, message } => {
            let flag = match kind {
                PlaybackError::Output => 1,
                PlaybackError::Network => 2,
                PlaybackError::Source => 3,
                PlaybackError::Audio => 4,
                PlaybackError::MissingFile => 5,
                PlaybackError::Other => 6,
                PlaybackError::SignIn => 7,
                PlaybackError::Blocked => 8,
            };
            Report { flag, id: id.map(|k| k.text().into_owned()).unwrap_or_default(), text: message, ..plain(REPORT_ERROR) }
        }
        Event::Output { name } => Report { text: name, ..plain(REPORT_OUTPUT) },
        Event::Buffering(on) => Report { flag: on.into(), ..plain(REPORT_BUFFERING) },
        Event::Stopped { plays } => Report { jumps: plays, ..plain(REPORT_STOPPED) },
        Event::Title(t) => Report { text: t.title, ..plain(REPORT_TITLE) },
        Event::Mixing(on) => Report { flag: on.into(), ..plain(REPORT_MIXING) },
        Event::Bridge { plays } => Report { jumps: plays, ..plain(REPORT_BRIDGE) },
        Event::Placed { index, ms } => Report { index: ix(index), ms, ..plain(REPORT_PLACED) },
        Event::Awake(on) => Report { flag: on.into(), ..plain(REPORT_AWAKE) },
        Event::Waiting(on) => Report { flag: on.into(), ..plain(REPORT_WAITING) },
        // Listening along paused or played here, or the host did: the jam's controls are read again.
        Event::Following(_) => plain(REPORT_REMOTE),
        Event::Mixes { .. } => plain(REPORT_MIX_OUT),
        // The state events already say what these do to playback.
        Event::OutputPlaying { .. } | Event::Left { .. } | Event::LongPause | Event::Focus { .. } => return None,
    })
}

pub const NOTE_QUEUED_NEXT: i32 = 1;
pub const NOTE_QUEUED_LAST: i32 = 2;
pub const NOTE_NOTHING_TO_PLAY: i32 = 3;
/// A jam guest's pick went to the host: the detail is the song's title.
pub const NOTE_ASKED: i32 = 17;
pub const NOTE_SONGS_FAILED: i32 = 4;
pub const NOTE_NOTHING_TO_PUT_BACK: i32 = 5;
pub const NOTE_DOWNLOADING: i32 = 6;
pub const NOTE_DOWNLOAD_FAILED: i32 = 7;
pub const NOTE_STAR_FAILED: i32 = 10;
pub const NOTE_INDEXING: i32 = 11;
pub const NOTE_INDEXED: i32 = 12;
pub const NOTE_INDEX_STOPPED: i32 = 13;
pub const NOTE_DONE: i32 = 14;
pub const NOTE_CURVE_FAILED: i32 = 16;

/// A note's code, count or failure code, and any failure detail.
fn note(n: Note) -> (i32, i32, String) {
    let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    match n {
        Note::Queued { next: true, songs } => (NOTE_QUEUED_NEXT, count(songs), String::new()),
        Note::Queued { next: false, songs } => (NOTE_QUEUED_LAST, count(songs), String::new()),
        Note::Asked(title) => (NOTE_ASKED, 0, title),
        Note::NothingToPlay => (NOTE_NOTHING_TO_PLAY, 0, String::new()),
        Note::SongsFailed(e) => failed_note(NOTE_SONGS_FAILED, e),
        Note::NothingToPutBack => (NOTE_NOTHING_TO_PUT_BACK, 0, String::new()),
        Note::Downloading(n) => (NOTE_DOWNLOADING, count(n), String::new()),
        Note::DownloadFailed(e) => failed_note(NOTE_DOWNLOAD_FAILED, e.into()),
        Note::StarFailed(e) => failed_note(NOTE_STAR_FAILED, e),
        Note::Indexing => (NOTE_INDEXING, 0, String::new()),
        Note::Indexed(t) => (NOTE_INDEXED, count(t.songs as usize), String::new()),
        Note::IndexStopped(e) => failed_note(NOTE_INDEX_STOPPED, e),
        Note::Done(_) => {
            crate::phone::settings::clearing(false);
            (NOTE_DONE, 0, String::new())
        }
        Note::CurveFailed(e) => failed_note(NOTE_CURVE_FAILED, e),
    }
}

fn failed_note(note: i32, error: NetError) -> (i32, i32, String) {
    let (code, detail) = crate::account::fail(error);
    (note, code, detail.unwrap_or_default())
}

/// The output went away or the system took the audio: the engine's answer. Called from the shim's
/// notifications on the device.
#[cfg(target_os = "ios")]
pub(crate) fn audio_changed() {
    use crate::output::{take_interruption, take_route_lost, Interrupt};
    let lost = take_route_lost();
    let interrupt = take_interruption();
    with_session(|s| {
        if lost {
            // At once: a fade would be heard from the speaker.
            s.engine.pause_now();
        }
        // An interruption is the audio focus: what it does is the engine's focus state.
        use nori_player::focus::Focus;
        match interrupt {
            Some(Interrupt::Began) => s.engine.focus(Focus::LostTransient),
            Some(Interrupt::Ended { resume: true }) => s.engine.focus(Focus::Gained),
            Some(Interrupt::Ended { resume: false }) => s.engine.focus(Focus::Lost),
            // Both read at once: the loss first, then how it ended.
            Some(Interrupt::BeganAndEnded { resume }) => {
                s.engine.focus(Focus::LostTransient);
                s.engine.focus(if resume { Focus::Gained } else { Focus::Lost });
            }
            None => {}
        }
    });
}

/// The lock screen's, Control Center's or a headset's key: 0 play, 1 pause, 2 play or pause, 3 next,
/// 4 previous. What it does is the session's (`Handle::media_key`, a plugin's word on a toggle or skip).
#[no_mangle]
pub extern "C" fn nori_ios_media_key(key: i32) {
    nori_core::door::door(|| {
        use nori_host::player::MediaKey;
        let key = match key {
            0 => MediaKey::Play,
            1 => MediaKey::Pause,
            2 => MediaKey::Toggle,
            3 => MediaKey::Next,
            4 => MediaKey::Previous,
            _ => return,
        };
        with_session(|s| s.media_key(key));
    })
}

/// The system's volume, which the app follows. A process-wide slot: the system tells it before a
/// session opens.
fn level() -> &'static Arc<Level> {
    static LEVEL: OnceLock<Arc<Level>> = OnceLock::new();
    // Nothing of nori's multiplies samples for volume; another device setting it is told to the app
    // ([`REPORT_VOLUME`]), which sets the system's.
    LEVEL.get_or_init(|| Level::new(1.0, Some(Box::new(|_| {}))))
}

/// Sets the volume (0 to 1) of the device playing: another device's while the music plays there.
#[no_mangle]
pub extern "C" fn nori_ios_set_volume(fraction: f32) {
    nori_core::door::door(|| {
        with_session(|s| s.set_volume(fraction));
    })
}

/// The system volume moved (0 to 1): the account's other devices see it.
#[no_mangle]
pub extern "C" fn nori_ios_volume(fraction: f32) {
    nori_core::door::door(|| {
        if with_session(|s| s.volume_followed(fraction)).is_none() {
            level().set(fraction);
        }
    })
}

fn saved(prefs: &StoredPrefs, id: &str) -> Option<SavedServer> {
    let id = if id.is_empty() {
        prefs.active_server_id.as_str()
    } else {
        id
    };
    prefs
        .servers
        .iter()
        .find(|s| s.id == id && !s.id.is_empty())
        .cloned()
}

fn device_output() -> Result<Box<dyn AudioOutput>, String> {
    #[cfg(target_os = "ios")]
    {
        Ok(Box::new(crate::IosOutput::device()))
    }
    #[cfg(not(target_os = "ios"))]
    {
        Err("this host has no sound card".into())
    }
}

/// Opens `profile` on `output`, finding nearby devices through `discovery`, over the app's settings
/// under `dir` ([`crate::app::app`]), which sync shares.
#[cfg(test)]
pub(crate) fn start(
    dir: &Path,
    profile: SavedServer,
    output: Box<dyn AudioOutput>,
    offline: bool,
    discovery: Option<Arc<dyn Discovery>>,
) -> Result<(), String> {
    start_opening(dir, profile, output, offline, discovery, None, Session::prepare)
}

/// [`start`] with the engine on the test's `clock`.
#[cfg(test)]
pub(crate) fn start_on(
    dir: &Path,
    profile: SavedServer,
    output: Box<dyn AudioOutput>,
    offline: bool,
    discovery: Option<Arc<dyn Discovery>>,
    sync: Option<Arc<nori_core::sync::Syncing>>,
    clock: nori_engine::testing::Virtual,
) -> Result<(), String> {
    start_opening(dir, profile, output, offline, discovery, sync, |o| Session::prepare_on(o, clock))
}

#[cfg(test)]
fn start_opening(
    dir: &Path,
    profile: SavedServer,
    output: Box<dyn AudioOutput>,
    offline: bool,
    discovery: Option<Arc<dyn Discovery>>,
    sync: Option<Arc<nori_core::sync::Syncing>>,
    prepare: impl FnOnce(Open<'_>) -> Result<Session, OpenError>,
) -> Result<(), String> {
    let queue = crate::app::app(dir)?;
    start_queue(dir, queue, profile, output, offline, discovery, sync, prepare).map_err(String::from)
}

#[allow(clippy::too_many_arguments)]
fn start_queue(
    dir: &Path,
    queue: Arc<nori_core::queue::Session>,
    profile: SavedServer,
    output: Box<dyn AudioOutput>,
    offline: bool,
    discovery: Option<Arc<dyn Discovery>>,
    sync: Option<Arc<nori_core::sync::Syncing>>,
    prepare: impl FnOnce(Open<'_>) -> Result<Session, OpenError>,
) -> Result<(), OpenError> {
    if held().is_some() {
        return Err(OpenError::Other("already open".into()));
    }
    let volume = level().clone();
    let out: Out = Arc::new(enqueue);
    let http = Http::in_use(&profile, &queue.settings.prefs(|p| p.servers.clone()), dir);
    let session = prepare(Open {
        queue,
        data: dir,
        member_net: Arc::new(http.member_net()),
        retake: Arc::new(http.retaking(dir)),
        http,
        profile,
        kinds: crate::kinds(),
        output,
        volume,
        memory_mb: MEMORY_MB,
        covers: Some(nori_covers::Config { kept_dir: Some(dir.join("download-covers")), ..nori_covers::Config::new(dir.join("covers")) }),
        offline,
        mpris: None,
        device: nori_core::remote::RemoteMe { name: DEVICE_NAME.into(), kind: nori_core::remote::wire::DeviceKind::Phone },
        discovery,
        sync,
        tasks: nori_host::tasks(),
        keeps_music: true,
        decoders: Default::default(),
        out,
    })?;
    let session = Arc::new(session);
    crate::phone::opened(&session, || device_output().ok());
    crate::sync::ride(&session.engine);
    {
        let mut slot = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            session.close();
            return Err(OpenError::Other("already open".into()));
        }
        *slot = Some(session.clone());
    }
    // A path change before installation only updated the HTTP transport. Sample it now, when
    // subsequent changes can also reach the workers through nori_ios_network_changed.
    session.begin_downloads();
    if !offline {
        session.check();
    }
    session.analysis_offer();
    OUT.call_once(|| {
        std::thread::Builder::new()
            .name("nori-ios-out".into())
            .spawn(deliver)
            .ok();
    });
    Ok(())
}

/// Opens saved server `server_id` (empty: the active one) under `dir` through `start`.
fn open_saved(
    dir: &Path,
    server_id: &str,
    start: impl FnOnce(Arc<nori_core::queue::Session>, SavedServer) -> Result<(), OpenError>,
) -> Result<(), OpenError> {
    if held().is_some() {
        return Err(OpenError::Other("already open".into()));
    }
    let queue = crate::app::app(dir)?;
    let prefs = queue.settings.current().unwrap_or_default();
    // No form or picker is open while a session opens: the client certificates and pictures no saved
    // profile uses go.
    if let Some(servers) = queue.settings.saved_servers() {
        nori_core::cert::forget_unused_client_certs(&dir.to_string_lossy(), servers.clone());
        nori_core::pictures::forget_unused_pictures(dir.to_string_lossy().into(), servers);
    }
    let profile = saved(&prefs, server_id).ok_or_else(|| "no saved server".to_string())?;
    start(queue, profile)?;
    if !in_foreground() {
        with_session(|s| s.in_sight(false));
    }
    Ok(())
}

/// A session on this device's sound card, finding nearby devices through Bonjour.
fn on_device(dir: &Path) -> impl FnOnce(Arc<nori_core::queue::Session>, SavedServer) -> Result<(), OpenError> + '_ {
    move |queue, profile| {
        start_queue(dir, queue, profile, device_output()?, false, Some(Arc::new(crate::remote::Bonjour)), crate::sync::syncing(), Session::prepare)
    }
}

/// Closes the open session, if any, and opens the active saved server under `dir` through `start`, on a
/// turn of `turns`.
fn reopen(
    dir: &Path,
    turns: &Turns,
    start: impl FnOnce(Arc<nori_core::queue::Session>, SavedServer) -> Result<(), OpenError>,
) -> Result<(), OpenError> {
    let _turn = turns.take();
    // The saved list may have been changed through another handle on the database.
    with_session(|s| s.core.session.settings.writer.flush());
    let next = crate::app::app(dir).ok().and_then(|app| app.settings.current()?.active_server().cloned());
    closing(|s| s.close_for(next.as_ref()));
    crate::pages::forget_lists();
    crate::import::forget();
    open_saved(dir, "", start)
}

/// Opening a session takes turns, so two never open on one database and output: a reopen closes the
/// session and opens the next in one turn.
static TURNS: Turns = Turns::new();

/// Turns in the order they were asked for.
struct Turns {
    /// Turns asked for, and the one whose it is.
    count: Mutex<(u64, u64)>,
    moved: Condvar,
}

impl Turns {
    const fn new() -> Self {
        Turns {
            count: Mutex::new((0, 0)),
            moved: Condvar::new(),
        }
    }

    /// Waits for the caller's turn, which ends when the answer drops (on a panic too).
    fn take(&self) -> Turn<'_> {
        let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let mine = count.0;
        count.0 += 1;
        self.moved.notify_all();
        while count.1 != mine {
            count = self.moved.wait(count).unwrap_or_else(|e| e.into_inner());
        }
        Turn(self)
    }
}

struct Turn<'a>(&'a Turns);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.count.lock().unwrap_or_else(|e| e.into_inner()).1 += 1;
        self.0.moved.notify_all();
    }
}

#[cfg(test)]
impl Turns {
    /// Waits until `ready` holds of the turns asked for; [`Turns::look`] has it look again.
    fn wait_until(&self, what: &str, ready: impl Fn(u64) -> bool) {
        let count = self.count.lock().unwrap();
        let (_count, waited) = self.moved.wait_timeout_while(count, nori_testdir::STUCK, |c| !ready(c.0)).unwrap();
        assert!(!waited.timed_out(), "waited for {what}");
    }

    fn look(&self) {
        let _count = self.count.lock().unwrap();
        self.moved.notify_all();
    }
}

/// A door's answer to opening a profile with `open`: NULL once open; otherwise owned result, `{kind,
/// said}`: why, as far as the core names it (`storage`, `repairing`, `noProvider`, else `other`), and what
/// went wrong in English. A panic is a failure too, never an open.
fn open_answer(open: impl FnOnce() -> Result<(), OpenError>) -> *mut serde_json::Value {
    let opened = nori_core::door::door_or(Err(OpenError::Other("opening stopped on a bug".into())), open);
    let Err(e) = opened else { return std::ptr::null_mut() };
    let kind = match e.unopened() {
        nori_core::Unopened::Storage => "storage",
        nori_core::Unopened::Repairing => "repairing",
        nori_core::Unopened::NoProvider => "noProvider",
        nori_core::Unopened::Other => "other",
    };
    crate::value::owned(serde_json::json!({ "kind": kind, "said": e.to_string() }))
}

fn text(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return Some(String::new());
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

/// `p` as an owned string; empty for NULL or invalid UTF-8.
pub(crate) fn c_text(p: *const c_char) -> String {
    text(p).unwrap_or_default()
}

fn held() -> Option<Arc<Session>> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The open session's server and core.
pub(crate) fn server() -> Option<(Arc<nori_core::client::Client>, Arc<nori_core::Core>)> {
    with_session(|s| (s.client.clone(), s.core.clone()))
}

pub(crate) fn with_session<R>(f: impl FnOnce(&Session) -> R) -> Option<R> {
    held().map(|s| f(&s))
}

/// Saves the queue, stops playback and empties the slot, the settings' writes in the database first, as
/// [`nori_ios_reopen`] has them: the next session reads them through settings of its own.
#[cfg(test)]
pub(crate) fn close() {
    with_session(|s| s.core.session.settings.writer.flush());
    closing(|s| s.close());
}

/// Takes the open session, if any, and ends it with `how`.
fn closing(how: impl FnOnce(&Session)) {
    let gone = SESSION.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(s) = gone {
        how(&s);
    }
}

/// Where reports go. `NULL` clears it. Called from any thread; the callback runs on `nori-ios-out`,
/// and may re-enter a control.
///
/// # Safety
/// `cb`, when set, is a function the process keeps for as long as it stays set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_on_report(cb: Option<ReportFn>) {
    nori_core::door::door(|| {
        *HOOK.lock().unwrap_or_else(|e| e.into_inner()) = cb;
    })
}

/// Opens the saved server `server_id` (empty: the active one) under `data_dir` and starts playback's
/// session. As [`open_answer`]; a failure leaves no session open.
///
/// # Safety
/// Both pointers are NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_open(
    data_dir: *const c_char,
    server_id: *const c_char,
) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        open_answer(|| {
            let dir = text(data_dir).filter(|d| !d.is_empty()).ok_or_else(|| OpenError::Other("unreadable path".into()))?;
            let id = text(server_id).unwrap_or_default();
            let _turn = TURNS.take();
            open_saved(Path::new(&dir), &id, on_device(Path::new(&dir)))
        })
    })
}

/// The version from the app bundle, before any session opens.
///
/// # Safety
/// `version` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_set_version(version: *const c_char) {
    nori_core::door::door(|| {
        if let Some(version) = text(version) {
            nori_core::set_app_version(version);
        }
    })
}

/// Keeps the core's log in `dir/nori.log` (`alog_persist`), local times at `utc_offset_min`, and there
/// the steps a crash makes the next run skip ([`nori_core::recovery`]).
///
/// # Safety
/// `dir` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_keep_log(dir: *const c_char, utc_offset_min: i32) {
    nori_core::door::door(|| {
        if let Some(dir) = text(dir).filter(|d| !d.is_empty()) {
            nori_core::recovery::start(Path::new(&dir), nori_core::app_version());
            nori_core::alog::alog_persist(dir, utc_offset_min);
        }
    })
}

/// Closes the open session, if any, and opens the active saved server in its place: the answer as
/// [`nori_ios_open`]'s. Reopens take turns.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_reopen(data_dir: *const c_char) -> *mut serde_json::Value {
    nori_core::door::door(|| {
        open_answer(|| {
            let dir = text(data_dir).filter(|d| !d.is_empty()).ok_or_else(|| OpenError::Other("unreadable path".into()))?;
            reopen(Path::new(&dir), &TURNS, on_device(Path::new(&dir)))
        })
    })
}

/// Plays queue index `index` from `ms`, on the device playing. Returns the jump number, or 0 when
/// nothing is open or another device plays.
#[no_mangle]
pub extern "C" fn nori_ios_play_at(index: i32, ms: i64) -> u64 {
    nori_core::door::door(|| {
        with_session(|s| s.jump_at(index.max(0) as usize, ms)).flatten().unwrap_or(0)
    })
}

/// The controls act on the device playing: this one, or the other device it mirrors.
#[no_mangle]
pub extern "C" fn nori_ios_toggle() {
    nori_core::door::door(|| {
        with_session(|s| s.toggle());
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_next() {
    nori_core::door::door(|| {
        with_session(|s| s.next());
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_previous() {
    nori_core::door::door(|| {
        with_session(|s| s.previous());
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_seek(ms: i64) {
    nori_core::door::door(|| {
        with_session(|s| s.seek(ms));
    })
}

/// The next repeat mode after the one shown: off, all, one.
#[no_mangle]
pub extern "C" fn nori_ios_cycle_repeat() {
    nori_core::door::door(|| {
        with_session(|s| s.cycle_repeat());
    })
}

/// Sets AutoMix or autofill of the queue shown, on the device playing it (`Handle::queue_setting`).
///
/// # Safety
/// Both are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_queue_setting(name: *const c_char, value: *const c_char) {
    nori_core::door::door(|| {
        let (name, value) = (c_text(name), c_text(value));
        with_session(|s| s.queue_setting(&name, &value));
    })
}

/// `on` is 0 or 1.
#[no_mangle]
pub extern "C" fn nori_ios_shuffle(on: i32) {
    nori_core::door::door(|| {
        with_session(|s| s.shuffle(on != 0));
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_remove(index: i32) {
    nori_core::door::door(|| {
        if index >= 0 {
            with_session(|s| s.remove(index as usize));
        }
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_clear_upcoming() {
    nori_core::door::door(|| {
        with_session(|s| s.clear_upcoming());
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_put_back_cleared() {
    nori_core::door::door(|| {
        with_session(|s| s.put_back_cleared());
    })
}

/// Lets go of the queue played before this one; `back` other than 0 undoes that.
#[no_mangle]
pub extern "C" fn nori_ios_dismiss_queue(id: i64, back: i32) {
    nori_core::door::door(|| {
        with_session(|s| s.dismiss_previous(id, back != 0));
    })
}

/// Takes back the queue played before this one, by the `id` the queue's head gave it.
#[no_mangle]
pub extern "C" fn nori_ios_restore_queue(id: i64) {
    nori_core::door::door(|| {
        with_session(|s| s.restore_previous(id));
    })
}

/// # Safety
/// `id` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_put_back(id: *const c_char) {
    nori_core::door::door(|| {
        let Some(id) = text(id).filter(|s| !s.is_empty()) else {
            return;
        };
        with_session(|s| s.put_back(&nori_core::ItemKey::from_text(&id)));
    })
}

/// How long the undo of a song taken out of the queue is offered, ms (`nori_queue::undo::UNDO_MS`).
#[no_mangle]
pub extern "C" fn nori_ios_undo_ms() -> i64 {
    nori_core::door::door(|| {
        nori_core::undo::UNDO_MS
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_move(from: i32, to: i32) {
    nori_core::door::door(|| {
        if from >= 0 && to >= 0 {
            with_session(|s| s.move_song(from as usize, to as usize));
        }
    })
}

/// Saves the queue now, as the app leaves the foreground. Does not push it to the server.
#[no_mangle]
pub extern "C" fn nori_ios_background() {
    nori_core::door::door(|| {
        scene_changed(false);
        with_session(|s| {
            s.keep(QueueMoment::Closing);
            s.in_sight(false);
        });
    })
}

/// Restores foreground discovery and the mirrored player clock.
#[no_mangle]
pub extern "C" fn nori_ios_foreground() {
    nori_core::door::door(|| {
        scene_changed(true);
        with_session(|s| s.in_sight(true));
    })
}

/// Update the cost first. A route back online also retries dropped connections.
#[no_mangle]
pub extern "C" fn nori_ios_network_changed(online: bool, metered: bool) {
    nori_core::door::door(|| {
        use nori_core::transport::Network;
        let network = match (online, metered) {
            (false, _) => Network::Offline,
            (true, true) => Network::Metered,
            (true, false) => Network::Unmetered,
        };
        nori_http::set_network(network);
        with_session(|s| s.network_cost_changed());
        if online {
            crate::sync::network_back();
            with_session(|s| s.network_back());
        }
    })
}

/// Drops decoded covers.
#[no_mangle]
pub extern "C" fn nori_ios_memory_warning() {
    nori_core::door::door(|| {
        with_session(|s| {
            if let Some(covers) = &s.covers {
                covers.trim();
            }
        });
        crate::pages::trim_lists();
    })
}

/// How long the search waits after a keystroke before asking the server, ms.
#[no_mangle]
pub extern "C" fn nori_ios_search_delay_ms() -> i32 {
    nori_core::door::door(|| {
        nori_core::search::LIVE_SEARCH_DELAY_MS as i32
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use nori_core::settings::SavedServer;
    use nori_core::Song;
    use nori_engine::WavOutput;

    use super::{
        Report, ReportFn, REPORT_ERROR, REPORT_POSITION, REPORT_SONG, REPORT_STATE, REPORT_VOLUME,
        STATE_PAUSED, STATE_PLAYING,
    };

    #[test]
    fn sync_reports_distinguish_an_index_change_from_progress() {
        for changed in [false, true] {
            let report = super::pack(super::Said::Syncing { changed }).unwrap();
            assert_eq!((report.kind, report.flag), (crate::phone::REPORT_SYNCING, i32::from(changed)));
        }
    }

    #[test]
    fn playback_reports_distinguish_output_and_audio_failures() {
        use nori_core::PlaybackError;
        let codes: Vec<_> = [PlaybackError::Output, PlaybackError::Network, PlaybackError::Source,
            PlaybackError::Audio, PlaybackError::MissingFile, PlaybackError::Other, PlaybackError::SignIn, PlaybackError::Blocked]
            .into_iter()
            .map(|kind| {
                let p = super::pack(super::Said::Engine(super::Event::Error {
                    id: None, kind, message: "diagnostic".into(),
                })).unwrap();
                assert_eq!(p.kind, REPORT_ERROR);
                p.flag
            })
            .collect();
        assert_eq!(codes, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_mobile_download_can_ask_without_a_size_estimate() {
        use super::{pack, Said, REPORT_DOWNLOAD_ASK};
        let ask = nori_core::transfers::DownloadAsk { songs: 9, bytes: 42, free_bytes: Some(50), fits: true };
        let p = pack(Said::DownloadAsk(7, ask.clone())).unwrap();
        assert_eq!((p.kind, p.flag, p.index, p.ms, p.id.as_str(), p.text.as_str()), (REPORT_DOWNLOAD_ASK, 1, 9, 42, "7", "50"));
        let p = pack(Said::DownloadMobile(8, Some(ask))).unwrap();
        assert_eq!((p.flag, p.index, p.id.as_str()), (3, 9, "8"));
        let p = pack(Said::DownloadMobile(9, None)).unwrap();
        assert_eq!((p.kind, p.flag, p.index, p.id.as_str()), (REPORT_DOWNLOAD_ASK, 2, 0, "9"));
    }

    #[test]
    fn a_jam_knock_names_the_member_to_admit() {
        let knock = nori_core::remote::JamCall::Knock { member: "m".into(), name: "Sam".into() };
        let p = super::pack(super::Said::JamCalled(knock)).unwrap();
        assert_eq!(p.kind, crate::phone::REPORT_JAM_CALLED);
        assert_eq!(p.fields.unwrap(), serde_json::json!({"member":"m", "name":"Sam"}));
    }

    #[test]
    fn failed_notes_report_the_cause() {
        use nori_core::{transport::{FailureKind, NetError}, CoreError};
        use super::{pack, Note, Said};
        let p = pack(Said::Note(Note::SongsFailed(NetError::Transport {
            kind: FailureKind::Timeout, detail: None,
        }))).unwrap();
        assert_eq!((p.flag, p.index), (super::NOTE_SONGS_FAILED, crate::account::LOGIN_TIMEOUT));
        let p = pack(Said::Note(Note::DownloadFailed(CoreError::Db {
            reason: "storage is full".into(),
        }))).unwrap();
        assert_eq!((p.flag, p.index), (super::NOTE_DOWNLOAD_FAILED, crate::account::LOGIN_DATABASE));
        assert_eq!(p.text, "storage is full");
    }

    struct Sink {
        got: Mutex<Vec<Rec>>,
        cv: Condvar,
    }

    #[derive(Clone, Debug)]
    struct Rec {
        kind: i32,
        state: i32,
        flag: i32,
        index: i32,
        ms: i64,
        jumps: u64,
        id: String,
        text: String,
    }

    static SINK: OnceLock<Sink> = OnceLock::new();

    unsafe extern "C" fn on_report(r: *const Report) {
        let r = unsafe { &*r };
        let rec = Rec {
            kind: r.kind,
            state: r.state,
            flag: r.flag,
            index: r.index,
            ms: r.ms,
            jumps: r.jumps,
            id: copy_c(r.id),
            text: copy_c(r.text),
        };
        let sink = SINK.get().unwrap();
        sink.got.lock().unwrap().push(rec);
        sink.cv.notify_all();
    }

    fn copy_c(p: *const std::ffi::c_char) -> String {
        if p.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(p) }
            .to_str()
            .unwrap_or("")
            .to_string()
    }

    fn mark() -> usize {
        SINK.get().unwrap().got.lock().unwrap().len()
    }

    fn wait_new(from: usize, pred: impl Fn(&Rec) -> bool) -> Rec {
        let sink = SINK.get().unwrap();
        let mut g = sink.got.lock().unwrap();
        let deadline = Instant::now() + nori_testdir::STUCK;
        loop {
            if let Some(r) = g.iter().skip(from).find(|r| pred(r)) {
                return r.clone();
            }
            let now = Instant::now();
            assert!(now < deadline, "timed out; saw {g:?}");
            let (next, timeout) = sink.cv.wait_timeout(g, deadline - now).unwrap();
            g = next;
            if timeout.timed_out() {
                if let Some(r) = g.iter().skip(from).find(|r| pred(r)) {
                    return r.clone();
                }
                panic!("timed out; saw {g:?}");
            }
        }
    }

    fn expect(from: usize, kind: i32, pred: impl Fn(&Rec) -> bool) -> Rec {
        let r = wait_new(from, |r| {
            r.kind == REPORT_ERROR || (r.kind == kind && pred(r))
        });
        assert_ne!(r.kind, REPORT_ERROR, "{}", r.text);
        r
    }

    /// The first report since `from` of `kind` that `pred` takes, if one came; an error fails the test.
    fn seen(from: usize, kind: i32, pred: impl Fn(&Rec) -> bool) -> Option<Rec> {
        let got = SINK.get().unwrap().got.lock().unwrap();
        let r = got.iter().skip(from).find(|r| r.kind == REPORT_ERROR || (r.kind == kind && pred(r)))?.clone();
        assert_ne!(r.kind, REPORT_ERROR, "{}", r.text);
        Some(r)
    }

    /// The simulated audio unit and the session's engine on one clock that moves only when the test steps
    /// it: music plays as fast as the engine gives it, and stands still while the test does anything else.
    struct Unit {
        time: nori_engine::testing::Stepper<crate::output::sim::Unit>,
        sim: crate::output::sim::Sim,
        render: std::sync::Arc<crate::output::Render>,
    }

    impl Unit {
        /// The unit, the output over it, and the clock the session's engine runs on ([`super::start_on`]).
        fn new() -> (Unit, crate::IosOutput<crate::output::sim::Ticks>, nori_engine::testing::Virtual) {
            use crate::output::sim::{Sim, Ticks};
            let (sim, clock) = (Sim::new(), nori_engine::testing::Virtual::default());
            let out = crate::IosOutput::new(Box::new(sim.clone()), Ticks(clock.clone()));
            let device = crate::output::sim::Unit { sim: sim.clone(), render: out.render.clone(), next_ns: 0 };
            let time = nori_engine::testing::Stepper::new(clock.clone(), std::sync::Arc::new(parking_lot::Mutex::new(device)));
            (Unit { time, sim, render: out.render.clone() }, out, clock)
        }

        /// Steps the clock until `ready`.
        fn play_until(&self, what: &str, ready: impl Fn() -> bool) {
            let deadline = Instant::now() + nori_testdir::STUCK;
            while !ready() {
                assert!(Instant::now() < deadline, "waited for {what}");
                self.time.step();
            }
        }

        /// The music heard so far, ms.
        fn heard_ms(&self) -> i64 {
            let now_us = (self.time.clock.now_ns() / 1_000) as u64;
            self.sim.heard(&self.render, now_us) as i64 * 1_000 / 44_100
        }
    }

    fn song_of(from: usize, id: &str, index: i32) -> Rec {
        let r = expect(from, REPORT_SONG, |r| r.id == id);
        assert_eq!((r.id.as_str(), r.index), (id, index));
        r
    }

    fn song(id: &str) -> Song {
        Song {
            id: id.into(),
            title: id.into(),
            duration: 20,
            suffix: "wav".into(),
            ..Song::default()
        }
    }

    fn album_order() -> String {
        let raw = crate::pages::nori_ios_sorts(crate::pages::PAGE_ALBUMS);
        let v = unsafe { crate::value::take(raw) };
        v["now"].as_str().unwrap().to_string()
    }

    struct Close;

    impl Drop for Close {
        fn drop(&mut self) {
            super::close();
        }
    }

    fn hear_reports() {
        SINK.get_or_init(|| Sink {
            got: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        unsafe { super::nori_ios_on_report(Some(on_report as ReportFn)) };
    }

    /// The process holds one session: the tests that open it take turns.
    fn one_session() -> std::sync::MutexGuard<'static, ()> {
        crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn profile() -> SavedServer {
        SavedServer {
            id: "test".into(),
            name: "Test".into(),
            url: "http://127.0.0.1:9".into(),
            user: "u".into(),
            password: "p".into(),
            ..SavedServer::default()
        }
    }

    /// Puts `songs` in the open session's downloads as `seconds` long WAV files.
    fn downloaded(songs: &[Song], seconds: u32) {
        let bytes = crate::output::sim::wav(seconds);
        let s = super::held().unwrap();
        s.core.download_queue(songs.to_vec()).unwrap();
        s.core
            .download_settle(songs.iter().map(nori_core::Keyed::key).collect(), vec![true; songs.len()])
            .unwrap();
        for song in songs {
            let path = s.store.as_ref().expect("a store").download_path(&s.core.download_name(&nori_core::Keyed::key(song)));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &bytes).unwrap();
        }
    }

    struct RestoreNetwork;

    impl Drop for RestoreNetwork {
        fn drop(&mut self) {
            nori_http::set_network(nori_core::transport::Network::Unmetered);
        }
    }

    #[test]
    fn a_switch_to_mobile_while_opening_holds_the_saved_queue() {
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-opening-network");
        let _restore = RestoreNetwork;
        let _close = Close;
        let output = || Box::new(WavOutput::new(dir.join("heard.wav"), 2.0));
        super::start(dir.path(), profile(), output(), true, None).unwrap();
        super::held().unwrap().core.download_queue(vec![song("saved")]).unwrap();
        super::close();

        super::nori_ios_network_changed(true, false);
        super::start_opening(dir.path(), profile(), output(), false, None, None, |o| {
            let session = super::Session::prepare(o)?;
            assert_eq!(session.core.download_counts().pending, 1);
            assert!(session.progress().is_none(), "the saved queue has not started yet");
            assert!(super::held().is_none());
            super::nori_ios_network_changed(true, true);
            Ok(session)
        }).unwrap();
        let session = super::held().unwrap();
        assert!(session.progress().is_some_and(|p| p.held()), "the queue waits for Wi-Fi");
        assert!(session.core.download_failed().unwrap().is_empty());
    }

    #[test]
    fn the_download_queue_retries_only_a_still_failed_row() {
        use nori_core::Keyed;
        use serde_json::json;
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-retry");
        let _close = Close;
        super::start(dir.path(), profile(), Box::new(WavOutput::new(dir.join("heard.wav"), 2.0)), false, None).unwrap();
        let s = super::held().unwrap();
        let row = song("failed");
        let key = row.key();
        s.core.download_queue(vec![row.clone()]).unwrap();
        s.core.transfers().with(|t| t.failed(&key, nori_core::transfers::DownloadFailure::NotFound, nori_core::db::now_ms()));
        let list = crate::pages::keep_list(u64::MAX, vec![row], None);
        let ask = crate::phone::ask_for_test;
        let retry = || ask(json!({ "ask": "downloadsRetry", "list": list, "index": 0 }));

        let _restore = RestoreNetwork;
        super::nori_ios_network_changed(true, true);
        let from = mark();
        ask(json!({ "ask": "downloadsRetryFailed" }));
        let all = expect(from, super::REPORT_DOWNLOAD_ASK, |_| true);
        assert_ne!(all.flag & 2, 0);
        crate::pages::nori_ios_download_answer(all.id.parse().unwrap(), 0);
        assert_eq!(s.core.download_failed().unwrap().len(), 1, "canceling Retry all preserves the failure");

        let from = mark();
        retry();
        let prompt = expect(from, super::REPORT_DOWNLOAD_ASK, |_| true);
        assert_ne!(prompt.flag & 2, 0, "the question asks about mobile data");
        assert_eq!(s.core.download_failed().unwrap().len(), 1);
        crate::menu::nori_ios_song_act(list, 0, 5, 0);
        crate::pages::nori_ios_download_answer(prompt.id.parse().unwrap(), 1);
        assert_eq!(s.core.download_counts().pending, 0, "Stop wins over a late yes");

        super::nori_ios_network_changed(true, false);
        retry();
        assert_eq!(s.core.download_counts().pending, 0, "a stale Retry cannot queue a new download");
    }

    /// What a plugin adds to the menus, a song's info, the player and the devices sheet, asked in a session.
    #[test]
    fn a_plugin_fills_its_places_in_noris_screens() {
        use serde_json::json;
        let ask = crate::phone::ask_for_test;
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-plugin-places");
        let _close = Close;
        let (_unit, out, clock) = Unit::new();
        super::start_on(dir.path(), profile(), Box::new(out), true, None, None, clock).unwrap();
        let shown = ask(json!({ "ask": "pluginPreviewFile", "path": nori_plugins::testing::fixture(""), "lang": "en" }));
        let id = shown["value"]["card"]["id"].clone();
        ask(json!({ "ask": "pluginInstall" }));
        let song = Song { title: "loop".into(), ..song("s") };
        super::with_session(|s| s.core.session.register(vec![song.clone()]));
        let of = json!({ "song": { "list": crate::pages::keep_list(u64::MAX, vec![song], None), "index": 0 } });

        let menu = ask(json!({ "ask": "pluginMenu", "of": of, "lang": "en" }))["value"].clone();
        assert_eq!((&menu[0]["plugin"], &menu[0]["action"], &menu[0]["glyph"], &menu[0]["steps"]), (&id, &json!("count"), &json!("Info"), &json!(0)), "{menu}");
        assert_eq!(ask(json!({ "ask": "pluginMenu", "of": { "album": { "id": "a", "external": false } }, "lang": "en" }))["value"], json!([]), "it has none for an album");
        assert_eq!(ask(json!({ "ask": "pluginMenuRun", "of": of, "plugin": id, "action": "count", "to": null }))["value"], json!(0));
        assert_eq!(ask(json!({ "ask": "pluginMenuRun", "of": of, "plugin": id, "action": "none", "to": null }))["refused"], "gone");
        let info = ask(json!({ "ask": "pluginInfo", "list": of["song"]["list"], "index": 0, "lang": "en" }))["value"].clone();
        assert_eq!(info[0]["lines"], json!([{ "words": "4 letters", "link": null }]), "{info}");
        assert_eq!(ask(json!({ "ask": "pluginStatus" }))["value"], json!(["Testing"]));
        assert_eq!(ask(json!({ "ask": "pluginDevices", "lang": "en" }))["value"][0]["id"], id);
        let sleeve = ask(json!({ "ask": "pluginArtwork", "key": "s" }))["value"].clone();
        assert_eq!(sleeve, json!({ "looping": true, "url": "https://allowed.example/loop.m3u8", "poster": "https://allowed.example/first/{size}.jpg" }));

        ask(json!({ "ask": "pluginUninstall", "id": id }));
        assert_eq!((ask(json!({ "ask": "pluginStatus" }))["value"].clone(), ask(json!({ "ask": "pluginArtwork", "key": "s" }))["value"].clone()), (json!([]), json!(null)), "gone, it says nothing");
    }

    /// The support card knows whose profile is open, whether they gave and whether nori is offline.
    #[test]
    fn the_support_card_is_held_back_by_the_session() {
        use crate::phone::signed::around;
        use nori_core::settings::{StoredPrefs, Supporter};
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-support-card");
        let _close = Close;
        let paid = Supporter { paid: vec![5], ..Supporter::default() };
        let monthly = Supporter { monthly: true, ..Supporter::default() };
        let guest = SavedServer { id: "guest".into(), api_key: nori_remote::guest_key("k"), ..profile() };
        for (who, is_guest) in [(profile(), false), (guest, true)] {
            let (_unit, out, clock) = Unit::new();
            super::start_on(dir.path(), who, Box::new(out), true, None, None, clock).unwrap();
            let s = super::held().unwrap();
            for (offline_mode, support, given) in [(false, Supporter::default(), false), (true, paid.clone(), true), (false, monthly.clone(), true)] {
                s.core.session.settings.put(StoredPrefs { offline_mode, support, ..StoredPrefs::default() });
                let a = around(&s, false);
                assert_eq!((a.offline_mode, a.given, a.guest, a.other), (offline_mode, given, is_guest, false));
            }
            let a = around(&s, true);
            assert!(a.other && a.no_network, "the signature runs out, and the session has no network");
            super::close();
        }
    }

    #[test]
    fn a_running_download_carries_its_progress_and_a_waiting_one_none() {
        use nori_core::{transfers::{DOWNLOADING, QUEUED}, ItemKey};
        let _one = one_session();
        let dir = nori_testdir::TempDir::new("ios-progress");
        let _close = Close;
        let (_unit, out, clock) = Unit::new();
        super::start_on(dir.path(), profile(), Box::new(out), true, None, None, clock).unwrap();
        super::with_session(|s| s.core.transfers().with(|t| {
            t.followed(&ItemKey::own("a"), DOWNLOADING, 0);
            t.followed(&ItemKey::own("b"), QUEUED, 0);
            let slot = t.open(&ItemKey::own("a"), 0);
            t.note(slot, 1000, 450, 1_000);
        }));
        let reply = crate::phone::ask_for_test(serde_json::json!({ "ask": "downloading" }));
        let marks = &reply["value"]["marks"];
        assert_eq!(marks["a"]["facts"][0], 45);
        assert!(marks["b"]["facts"].is_null());
    }

    #[test]
    fn downloaded_albums_and_covers_work_offline() {
        use crate::pages::{nori_ios_on_page, nori_ios_read, nori_ios_tap_song, PAGE_DOWNLOADS, PAGE_DOWNLOADED_ALBUM, nori_ios_cover, nori_ios_on_cover, nori_ios_cover_release};
        use serde_json::Value;
        struct PageReply { token: u64, value: Value }
        struct Picture { token: u64, width: u32, height: u32, pixels: Vec<u8>, stand_in: bool }
        static PAGES: OnceLock<(Mutex<Vec<PageReply>>, Condvar)> = OnceLock::new();
        unsafe extern "C" fn page(token: u64, page: *const Value) {
            let value = unsafe { crate::value::copy(page) };
            let (got, changed) = PAGES.get().unwrap();
            got.lock().unwrap().push(PageReply { token, value });
            changed.notify_all();
        }
        fn answer(token: u64) -> Value {
            let (got, changed) = PAGES.get().unwrap();
            let mut got = got.lock().unwrap();
            let deadline = Instant::now() + nori_testdir::STUCK;
            loop {
                if let Some(page) = got.iter().find(|page| page.token == token) { return page.value.clone(); }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "no offline page for {token}");
                got = changed.wait_timeout(got, left).unwrap().0;
            }
        }
        static COVERS: Mutex<Option<std::sync::mpsc::Sender<Picture>>> = Mutex::new(None);
        unsafe extern "C" fn cover(token: u64, width: u32, height: u32, pixels: *const u8, len: usize, owner: *mut std::ffi::c_void, stand_in: bool) {
            let pixels = if len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(pixels, len) }.to_vec() };
            if let Some(sent) = &*COVERS.lock().unwrap() { let _ = sent.send(Picture { token, width, height, pixels, stand_in }); }
            unsafe { nori_ios_cover_release(owner) };
        }
        let _one = one_session();
        hear_reports();
        PAGES.get_or_init(|| (Mutex::new(Vec::new()), Condvar::new()));
        let dir = nori_testdir::TempDir::new("ios-offline-album");
        let _close = Close;
        let (unit, out, clock) = Unit::new();
        super::start_on(dir.path(), profile(), Box::new(out), true, None, None, clock).unwrap();
        let songs: Vec<Song> = [("a", 1), ("c", 3)].map(|(id, track)| Song {
            album_id: Some("album".into()), album: "Offline album".into(), cover_art: Some("cover".into()),
            track, duration: 2, ..song(id)
        }).to_vec();
        downloaded(&songs, 2);
        let urls = super::with_session(|s| s.core.download_covers()).unwrap().unwrap().urls;
        let disk = nori_covers::disk::DiskCache::open(dir.path().join("covers"), 1024 * 1024).unwrap();
        let net = nori_core::covers::CoverNet::new();
        for url in urls {
            disk.put(nori_covers::disk::Key::of(&net, &url), include_bytes!("../../covers/testdata/photo.png")).unwrap();
        }
        drop(disk);
        unsafe { nori_ios_on_page(Some(page)); nori_ios_read(77, PAGE_DOWNLOADS, std::ptr::null()); }
        let downloads = answer(77);
        assert!(downloads.get("error").is_none(), "{downloads}");
        unsafe { nori_ios_read(82, PAGE_DOWNLOADS, c"songs".as_ptr()); }
        let all = answer(82);
        assert_eq!(all["kind"], "songs");
        let rows = all["sections"][0]["items"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (i, row) in rows.iter().enumerate() {
            let song = crate::pages::list_song(all["list"].as_u64().unwrap(), i).unwrap();
            assert_eq!(row["id"], song.id);
        }
        // An unavailable filter falls back to All, which only lists loose songs below the albums.
        unsafe { nori_ios_read(83, PAGE_DOWNLOADS, c"playlists".as_ptr()); }
        let fallback = answer(83);
        assert!(fallback["kind"].is_null());
        assert_eq!(fallback["sections"], downloads["sections"]);
        // The queue's page has each section and how many more it holds; nothing waits, so stopping asks nothing.
        unsafe { nori_ios_read(76, crate::pages::PAGE_DOWNLOADING, std::ptr::null()) };
        let queue = answer(76);
        let keys: Vec<(&str, u64)> = queue["sections"].as_array().unwrap().iter().map(|s| (s["key"].as_str().unwrap(), s["more"].as_u64().unwrap())).collect();
        assert_eq!(keys, [("active", 0), ("queued", 0), ("failed", 0), ("finished", 0)]);
        let now = crate::phone::ask_for_test(serde_json::json!({ "ask": "downloading" }));
        assert_eq!((&now["value"]["head"], &now["value"]["waiting"], &now["value"]["asks"]), (&serde_json::Value::Null, &serde_json::json!(0), &serde_json::json!(false)), "{now}");
        let card = &downloads["sections"][0]["items"][0];
        assert_eq!((card["k"].as_str(), card["id"].as_str()), (Some("downloadedAlbum"), Some("album")));
        let album = CString::new("album").unwrap();
        unsafe { nori_ios_read(78, PAGE_DOWNLOADED_ALBUM, album.as_ptr()); }
        let album = answer(78);
        assert!(album.get("error").is_none(), "{album}");
        assert_eq!(album["head"]["k"], "downloadedAlbum");
        let ids: Vec<&str> = album["sections"][0]["items"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert!(album["sections"][0]["items"].as_array().unwrap().iter().all(|row| row.get("dl").is_none()), "a whole album's rows carry no mark");
        let stored = downloads["sections"].as_array().unwrap().iter().find(|x| x["key"] == "stored").unwrap();
        assert!(stored["items"].as_array().unwrap().iter().all(|row| row["dl"] == 2), "{stored}");
        let (sent, received) = std::sync::mpsc::channel();
        *COVERS.lock().unwrap() = Some(sent);
        let cover_id = CString::new("cover").unwrap();
        unsafe { nori_ios_on_cover(Some(cover)); nori_ios_cover(79, cover_id.as_ptr(), 8); }
        let Picture { token, width, height, pixels, stand_in } = received.recv_timeout(nori_testdir::STUCK).expect("a cached cover without a connection");
        assert_eq!((token, width, height, stand_in), (79, 8, 8, false));
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        assert!(pixels.as_chunks::<4>().0.iter().any(|rgba| rgba[..3] != pixels[..3]), "the cached artwork has image content");
        // A page's head of the same cover: the tile's picture in memory stands in, then its own comes.
        unsafe { nori_ios_cover(81, cover_id.as_ptr(), 900); }
        let next = || received.recv_timeout(nori_testdir::STUCK).expect("the head's pictures");
        let (first, own) = (next(), next());
        assert_eq!((first.token, first.width, first.stand_in), (81, 8, true), "the tile's picture first");
        assert!(own.token == 81 && own.width > 8 && !own.stand_in, "then the head's own");
        let missing = CString::new("missing").unwrap();
        unsafe { nori_ios_cover(80, missing.as_ptr(), 8); }
        let Picture { token, width, height, pixels, .. } = received.recv_timeout(nori_testdir::STUCK).expect("an unavailable cover finishes its request");
        assert_eq!((token, width, height), (80, 0, 0));
        assert!(pixels.is_empty());
        unsafe { nori_ios_on_cover(None); }
        *COVERS.lock().unwrap() = None;
        let at = mark();
        nori_ios_tap_song(album["list"].as_u64().expect("the album's songs are kept"), 1);
        song_of(at, "c", 1);
        unit.play_until("the song's end", || seen(at, REPORT_STATE, |r| r.state == super::STATE_ENDED).is_some());
        assert!(seen(at, REPORT_STATE, |r| r.state == STATE_PLAYING).is_some());
        assert!(unit.heard_ms() >= 1_900, "downloaded audio reached the output: {} ms", unit.heard_ms());
        // With none of it downloaded any more, the page is the album's own: here its stored copy.
        let stored = r#"{"subsonic-response":{"status":"ok","album":{"id":"album","name":"Offline album","song":[{"id":"a","title":"a"},{"id":"b","title":"b"},{"id":"c","title":"c"}]}}}"#;
        super::with_session(|s| {
            s.core.cache_put("page:album/album".into(), stored.into()).unwrap();
            s.downloads_remove(&songs.iter().map(nori_core::Keyed::key).collect::<Vec<_>>());
        });
        let album = CString::new("album").unwrap();
        unsafe { nori_ios_read(81, PAGE_DOWNLOADED_ALBUM, album.as_ptr()); }
        let album = answer(81);
        let ids: Vec<&str> = album["sections"][0]["items"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "b", "c"], "{album}");
        super::close();
        unsafe { nori_ios_on_page(None); }
    }

    #[test]
    fn prepared_playlist_edits_keep_sorted_duplicate_positions_and_can_be_cancelled() {
        use crate::menu::{nori_ios_playlist_edit, nori_ios_playlist_preview, nori_ios_playlist_send};
        use nori_core::browse::{playlist_song_order_kept, PlaylistSongOrder, PlaylistSongSort};
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-edit-playlist");
        let _close = Close;
        super::start(dir.path(), profile(), Box::new(WavOutput::new(dir.join("heard.wav"), 2.0)), true, None).unwrap();
        let (client, core) = super::server().unwrap();
        let playlist = core.mixed_playlist_create("P".into(), vec![song("z"), song("a"), song("z"), song("b")]).unwrap();
        let detail = || core.mixed_playlist(playlist.id.clone()).unwrap().unwrap();
        let order = playlist_song_order_kept(playlist.clone(), PlaylistSongOrder { sort: PlaylistSongSort::Title, reversed: false });
        let page = crate::pages::playlist_page(&client, 88, detail(), [(order.key, order.value)].into(), true, true);
        let list = page["list"].as_u64().unwrap();
        let rows = || detail().songs.into_iter().map(|s| s.id).collect::<Vec<_>>();
        let edit = || nori_ios_playlist_edit(list, 3, 4); // The second z in a, b, z, z.
        let press = edit();
        assert!(!press.is_null());
        // SAFETY: preview borrows the live press, send consumes it exactly once.
        unsafe {
            assert!(!nori_ios_playlist_preview(press), "device playlists retain their own write semantics");
            assert!(nori_ios_playlist_send(press, false).is_null());
        }
        assert_eq!(rows(), ["z", "a", "z", "b"]);
        let press = edit();
        assert_eq!(rows(), ["z", "a", "z", "b"], "preparing is not a write");
        // SAFETY: this is a fresh reservation.
        assert_eq!(answer(unsafe { nori_ios_playlist_send(press, true) })["value"], true);
        assert_eq!(rows(), ["z", "a", "b"]);
        assert_eq!(crate::pages::list_song(list, 3).unwrap().id, "z", "old list handles still identify the row tapped");
    }

    #[test]
    fn a_late_playlist_page_cannot_queue_on_a_reopened_profile() {
        use crate::pages::{forget_lists, nori_ios_enqueue_list, playlist_page};
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-late-playlist");
        let _close = Close;
        let tasks = std::sync::Arc::new(nori_tasks::Native::new("ios-playlist").unwrap());
        let open = || {
            let (unit, out, clock) = Unit::new();
            super::start_opening(dir.path(), profile(), Box::new(out), true, None, None, |o| {
                super::Session::open_on(super::Open { tasks: tasks.clone(), ..o }, clock)
            }).unwrap();
            (unit, super::server().unwrap().0)
        };
        let (_first, old) = open();
        let playlist = old.core().mixed_playlist_create("P".into(), vec![song("a"), song("b")]).unwrap();
        let mut detail = nori_core::PlaylistDetail::new(playlist, vec![song("a")]);
        super::close();
        forget_lists();
        let (_second, current) = open();
        assert!(std::sync::Arc::ptr_eq(&old.core().session, &current.core().session));
        // A page read may deliver its answer even after the reopen forgot the old lists.
        let mut queue = |client, filling| {
            detail.filling = filling;
            let page = playlist_page(client, 82, detail.clone(), Default::default(), true, true);
            nori_ios_enqueue_list(page["list"].as_u64().unwrap(), -1, 0);
            tasks.settle();
            current.core().session.snapshot().1
        };
        assert_eq!(queue(&old, true), []);
        assert_eq!(queue(&old, false), []);
        assert_eq!(queue(&current, true), ["a", "b"].map(nori_core::ItemKey::own));
        assert_eq!(queue(&current, false), ["a", "a", "b"].map(nori_core::ItemKey::own));
        assert_eq!(current.core().session.marks().queued, [1], "the second copy is the manual pick");
    }

    fn delayed_request(path: &'static str) -> (String, std::sync::mpsc::Receiver<std::net::TcpStream>) {
        use std::io::{BufRead, BufReader};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let (asked, request) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for conn in server.incoming().flatten() {
                let mut lines = BufReader::new(&conn).lines().map_while(Result::ok);
                if lines.next().is_some_and(|line| line.contains(path)) && lines.any(|line| line.is_empty()) {
                    let _ = asked.send(conn);
                    break;
                }
            }
        });
        (url, request)
    }

    fn send_reply(mut reply: std::net::TcpStream, body: &str) {
        use std::io::Write;
        write!(reply, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    #[test]
    fn a_late_radio_leaves_the_song_tapped_in_the_queue_playing() {
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-late-radio");
        let _close = Close;
        let (url, radio) = delayed_request("getSimilarSongs?");
        let (unit, out, clock) = Unit::new();
        super::start_on(dir.path(), SavedServer { url, ..profile() }, Box::new(out), false, None, None, clock).unwrap();
        let s = super::held().unwrap();
        // Only the radio should ask for similar songs.
        s.core.session.settings.update(|p| {
            p.auto_fill = None;
            p.third_party_lookups = false;
        });
        let songs = vec![song("a"), song("b")];
        downloaded(&songs, 20);
        let list = crate::pages::keep_list(81, songs, None);
        crate::pages::nori_ios_play_list(list, 0, 0);
        unit.play_until("the first song", || unit.heard_ms() >= 500);
        let play = std::thread::spawn(move || crate::menu::nori_ios_song_act(list, 0, 11, 0));
        let reply = radio.recv_timeout(nori_testdir::STUCK).expect("radio requested");
        let at = mark();
        assert!(super::nori_ios_play_at(1, 0) > 0);
        unit.play_until("the queue pick", || seen(at, REPORT_SONG, |r| r.index == 1 && r.id == "b").is_some());
        send_reply(reply, r#"{"subsonic-response":{"status":"ok","version":"1.16.1","similarSongs":{"song":[{"id":"x","title":"Late","duration":20,"suffix":"wav"}]}}}"#);
        assert_eq!(play.join().unwrap(), 2);
        assert_eq!(s.core.session.snapshot().1, ["a", "b"].map(nori_core::ItemKey::own));
        let heard = unit.heard_ms();
        unit.play_until("the picked song keeps playing", || unit.heard_ms() >= heard + 500);
        assert_eq!(s.engine.status().index, Some(1));
    }

    /// The button under the seek bar and its picture: planned, heard with the clock of the song it leaves, a
    /// seek back into the first song, and gone with AutoMix.
    #[test]
    fn the_player_shows_the_mix_planned_then_heard() {
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-mix");
        let _close = Close;
        let (unit, out, clock) = Unit::new();
        super::start_on(dir.path(), profile(), Box::new(out), false, None, None, clock).unwrap();
        let s = super::held().unwrap();
        s.core.session.settings.update(|p| {
            p.auto_fill = None;
            p.third_party_lookups = false;
            p.auto_mix = nori_core::settings::AutoMixMode::Dj;
        });
        let songs = ["a", "b"].map(|id| Song { duration: 40, album_id: Some(format!("al-{id}")), ..song(id) }).to_vec();
        downloaded(&songs, 40);
        let tone: Vec<i16> = (0..44_100).flat_map(|i| [((i as f64 * 0.06).sin() * 8_000.0) as i16; 2]).collect();
        for song in &songs {
            let mut a = nori_player::automix::analysis::Analyzer::new(44_100, 40_000);
            for _ in 0..40 {
                a.feed_interleaved(&tone, 2, |v: i16| v as f32 / 32_768.0);
            }
            let id = nori_core::Keyed::key(song);
            let measured = s.core.analysis_measure(&id, a).unwrap().expect("measured");
            s.core.analysis_read(&id, measured, &Default::default(), &Default::default()).unwrap().expect("stored");
        }
        let mix = || unsafe { crate::value::take(crate::pages::nori_ios_now()) }["mix"].clone();
        let clock = || {
            let (mut from, mut ms) = (-1, -1);
            // SAFETY: both are on this stack.
            (unsafe { crate::phone::mix::nori_ios_mix_clock(&mut from, &mut ms) } != 0).then_some((from, ms))
        };
        assert!(mix().is_null());
        assert!(crate::phone::mix::nori_ios_mix_screen().is_null());
        crate::pages::nori_ios_play_list(crate::pages::keep_list(82, songs, None), 0, 0);
        unit.play_until("a mix planned", || mix()["live"] == false);
        assert_eq!(clock(), None, "planned, not heard");
        let shown = unsafe { crate::value::take(crate::phone::mix::nori_ios_mix_screen()) };
        assert_eq!(shown["page"], "Preview");
        let view = &shown["mix"];
        assert_eq!((&view["from_seq"], &view["to_seq"]), (&mix()["from"], &mix()["to"]));
        let (from, to, start) = (view["from_seq"].as_u64().unwrap(), view["to_seq"].as_u64().unwrap(), view["start_ms"].as_i64().unwrap());
        assert!(view["outgoing"]["wave"].as_array().is_some_and(|w| !w.is_empty()) && view["cues"][0]["action"].is_string());

        unit.play_until("the mix heard", || mix()["live"] == true && s.engine.status().index == Some(1));
        assert!(clock().is_some_and(|(from, ms)| from == 0 && ms >= start), "the first song's clock after the second took over");
        let live = unsafe { crate::value::take(crate::phone::mix::nori_ios_mix_screen()) };
        assert_eq!(live["page"], "Live");
        assert_eq!(live["mix"]["from_seq"], from);

        let seek = crate::phone::mix::nori_ios_mix_seek;
        assert_eq!((seek(from, to + 9, 0.1), seek(from, to, f32::NAN)), (-1, -1));
        assert_eq!(seek(from, to, 0.125), 0, "back into the first song");
        unit.play_until("the first song again", || s.engine.status().index == Some(0) && mix()["live"] == false);

        s.core.session.settings.update(|p| p.auto_mix = nori_core::settings::AutoMixMode::Off);
        assert!(mix().is_null(), "AutoMix is off");
        assert_eq!(seek(from, to, 0.125), -1);
    }

    #[test]
    fn a_late_shuffle_cannot_start_on_a_reopened_profile() {
        let _one = one_session();
        hear_reports();
        for reopen in [false, true] {
            let dir = nori_testdir::TempDir::new("ios-late-shuffle");
            let _close = Close;
            let (url, shuffle) = delayed_request("getRandomSongs?");
            let open = || {
                let (unit, out, clock) = Unit::new();
                super::start_on(dir.path(), SavedServer { url: url.clone(), ..profile() }, Box::new(out), false, None, None, clock).unwrap();
                unit
            };
            let _first = open();
            let play = std::thread::spawn(|| answer(crate::pages::nori_ios_shuffle_library(0)));
            let reply = shuffle.recv_timeout(nori_testdir::STUCK).expect("shuffle requested");
            let _second = reopen.then(|| {
                super::close();
                open()
            });
            send_reply(reply, r#"{"subsonic-response":{"status":"ok","version":"1.16.1","randomSongs":{"song":[{"id":"x","title":"Late","duration":20,"suffix":"wav"}]}}}"#);
            assert_eq!(play.join().unwrap(), serde_json::json!({ "value": true }));
            let expected = if reopen { vec![] } else { vec![nori_core::ItemKey::own("x")] };
            assert_eq!(super::held().unwrap().core.session.snapshot().1, expected);
        }
    }

    #[test]
    fn a_late_album_leaves_the_song_tapped_in_the_queue_playing() {
        use crate::pages::{keep_list, nori_ios_play_collection, nori_ios_play_list, PAGE_ALBUM};

        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-late-album");
        let _close = Close;
        let (url, album) = delayed_request("getAlbum?");
        let (unit, out, clock) = Unit::new();
        let tasks = std::sync::Arc::new(nori_tasks::Native::new("ios-album").unwrap());
        super::start_opening(dir.path(), SavedServer { url, ..profile() }, Box::new(out), false, None, None, |o| {
            super::Session::prepare_on(super::Open { tasks: tasks.clone(), ..o }, clock)
        }).unwrap();
        let songs = vec![song("a"), song("b")];
        downloaded(&songs, 20);
        nori_ios_play_list(keep_list(81, songs, None), 0, 0);
        unit.play_until("the first song", || unit.heard_ms() >= 500);

        unsafe { nori_ios_play_collection(PAGE_ALBUM, c"al".as_ptr(), 0) };
        let reply = album.recv_timeout(nori_testdir::STUCK).expect("album requested");
        let at = mark();
        assert!(super::nori_ios_play_at(1, 0) > 0);
        unit.play_until("the queue pick", || seen(at, REPORT_SONG, |r| r.index == 1 && r.id == "b").is_some());

        let body = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","album":{"id":"al","name":"al","song":[{"id":"x","title":"Late","duration":20,"suffix":"wav"}]}}}"#;
        send_reply(reply, body);
        // The fetch indexes the reply and decides whether to play it in the same task.
        let s = super::held().unwrap();
        let core = s.core.clone();
        let waiting = move || core.local_search("Late".into(), 1).unwrap().songs.is_empty();
        assert!(!unit.time.clock.hang_while(waiting, nori_testdir::STUCK).held(), "album indexed");
        tasks.settle();
        let ids = s.core.session.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>());
        assert_eq!(ids, ["a", "b"]);
        let heard = unit.heard_ms();
        unit.play_until("the picked song keeps playing", || unit.heard_ms() >= heard + 500);
        assert_eq!(s.engine.status().index, Some(1));
    }

    #[test]
    fn the_controls_play_a_queue_of_files() {
        let _one = one_session();
        hear_reports();

        let empty = nori_testdir::TempDir::new("ios-open");
        let path = CString::new(empty.path().to_str().unwrap()).unwrap();
        let err = unsafe { super::nori_ios_open(path.as_ptr(), std::ptr::null()) };
        assert!(!err.is_null());
        let msg = unsafe { crate::value::take(err) };
        assert_eq!(msg["said"], "no saved server");
        assert!(super::held().is_none());

        let dir = nori_testdir::TempDir::new("ios-play");
        let _close = Close;
        // An audio unit never called back: nothing plays, so no song ends before the test's next control.
        let unit = crate::IosOutput::new(Box::new(crate::output::sim::Sim::new()), crate::output::sim::Manual::default());
        super::start(dir.path(), profile(), Box::new(unit), true, None).unwrap();

        let songs = vec![song("a"), song("b")];
        downloaded(&songs, 20);
        let at = mark();
        {
            let s = super::held().unwrap();
            s.play(songs, 0, false, None);
        }

        song_of(at, "a", 0);

        let at = mark();
        super::nori_ios_toggle();
        expect(at, REPORT_STATE, |r| r.state == STATE_PAUSED);

        let at = mark();
        super::nori_ios_toggle();
        expect(at, REPORT_STATE, |r| r.state == STATE_PLAYING);

        let at = mark();
        super::nori_ios_seek(4_000);
        let pos = expect(at, REPORT_POSITION, |r| (3_500..4_500).contains(&r.ms));
        assert_eq!((pos.index, pos.ms), (0, 4_000), "no render callbacks advance the seek");

        let at = mark();
        super::nori_ios_next();
        song_of(at, "b", 1);

        let at = mark();
        super::nori_ios_previous();
        song_of(at, "a", 0);

        let at = mark();
        let jump = super::nori_ios_play_at(1, 4_000);
        assert!(jump > 0);
        assert_eq!(song_of(at, "b", 1).jumps, jump);
        let landed = expect(at, REPORT_POSITION, |r| r.jumps == jump);
        assert_eq!((landed.index, landed.ms), (1, 4_000));

        super::nori_ios_cycle_repeat();
        super::nori_ios_shuffle(1);
        {
            let s = super::held().unwrap();
            let (repeat, lit, len) = s.core.session.playlist(|p| (p.repeat(), p.lit(), p.len()));
            assert_eq!((repeat, lit, len), (2, true, 2));
        }

        let at = mark();
        super::nori_ios_toggle();
        expect(at, REPORT_STATE, |r| r.state == STATE_PAUSED);

        let queue = || super::held().unwrap().core.session.snapshot();
        let b = nori_core::ItemKey::own("b");
        let ids = ["a", "b"].map(nori_core::ItemKey::own);
        assert_eq!(queue(), (Some(b.clone()), ids.to_vec()));
        super::nori_ios_remove(0);
        assert_eq!(queue(), (Some(b.clone()), vec![b.clone()]));
        unsafe { super::nori_ios_put_back(c"a".as_ptr()) };
        assert_eq!(queue(), (Some(b.clone()), ids.to_vec()));

        // With shuffle on, a move changes only the play order. The song stays at list index 1.
        let order = || super::held().unwrap().core.session.playlist(|p| p.play_order().collect::<Vec<_>>());
        assert_eq!(order(), [0, 1]);
        super::nori_ios_move(0, 1);
        assert_eq!(order(), [1, 0]);
        assert_eq!(queue(), (Some(b), ids.to_vec()));

        let check_saved = || {
            let saved = super::held().unwrap().core.load_queue().unwrap();
            let saved_ids: Vec<_> = saved.songs.iter().map(nori_core::Keyed::key).collect();
            assert_eq!(saved_ids, ids);
            assert_eq!((saved.index, saved.order, saved.repeat), (1, Some(vec![1, 0]), 2));
        };
        super::nori_ios_background();
        super::nori_ios_foreground();
        check_saved();

        let newest = CString::new("newest").unwrap();
        let unknown = CString::new("byMood").unwrap();
        unsafe {
            crate::pages::nori_ios_sort(crate::pages::PAGE_ALBUMS, newest.as_ptr());
            crate::pages::nori_ios_sort(crate::pages::PAGE_ALBUMS, unknown.as_ptr());
        }
        assert_eq!(album_order(), "newest");

        let kinds = crate::pages::nori_ios_presets();
        let bass = serde_json::from_value::<Vec<u8>>(unsafe { crate::value::take(kinds) })
            .unwrap()
            .iter()
            .position(|k| *k == nori_core::PresetKind::BassBoost as u8)
            .unwrap();
        assert_eq!(crate::pages::nori_ios_preset(bass as u32), 1);
        assert_eq!(crate::pages::nori_ios_preset(bass as u32), 0, "the same curve again changes nothing");
        assert_eq!(crate::pages::nori_ios_preset(999), 0);
        {
            let s = super::held().unwrap();
            let p = s.core.session.settings.current().unwrap();
            assert!(p.eq_enabled);
            assert!(p.eq_graphic[0] > p.eq_graphic[p.eq_graphic.len() - 1], "{:?}", p.eq_graphic);
        }

        super::nori_ios_memory_warning();
        let at = mark();
        super::nori_ios_toggle();
        expect(at, REPORT_STATE, |r| r.state == STATE_PLAYING);

        super::close();
        assert!(super::held().is_none());
        super::start(
            dir.path(),
            SavedServer {
                id: "test".into(),
                url: "http://127.0.0.1:9".into(),
                user: "u".into(),
                ..SavedServer::default()
            },
            Box::new(WavOutput::new(dir.path().join("again.wav"), 2.0)),
            true,
            None,
        )
        .unwrap();
        assert_eq!(album_order(), "newest");
        check_saved();
    }

    /// A jam guest's session: the host's library, nothing of the account's, a tap on the queue playing
    /// nothing here; leaving drops the guest profile for the user's own, and a join that cannot reach the
    /// server says why.
    #[test]
    fn a_jam_guest_plays_nothing_itself_and_leaves_for_its_own_profile() {
        use super::{REPORT_JAM_JOINED, REPORT_JAM_LEFT};
        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-jam");
        let _close = Close;
        let queue = crate::app::app(dir.path()).unwrap();
        let mut prefs = queue.settings.current().unwrap();
        prefs.servers = vec![profile()];
        prefs.active_server_id = "test".into();
        queue.settings.put(prefs);
        let pass = nori_core::remote::JamPass { url: "http://127.0.0.1:9".into(), api_key: nori_remote::guest_key("k"), kind: Default::default() };
        let guest = nori_host::jam_joined(&queue.settings, pass, "Jam");
        queue.settings.writer.flush();
        super::start_queue(dir.path(), queue.clone(), guest, Box::new(WavOutput::new(dir.path().join("heard.wav"), 2.0)), true, None, None, nori_host::session::Session::prepare).unwrap();

        let rules = unsafe { crate::value::take(crate::jam::nori_ios_rules()) };
        assert_eq!((rules["asks"].as_bool(), rules["account"].as_bool()), (Some(true), Some(false)));
        let now = unsafe { crate::value::take(crate::pages::nori_ios_now()) };
        assert_eq!((now["jam"].as_bool(), now["remote"].as_bool(), now.get("device")), (Some(true), Some(false), None), "{now}");
        assert_eq!(super::nori_ios_play_at(0, 0), 0, "the host's queue plays nothing here");

        let link = CString::new(nori_remote::app_invite_link(&["http://127.0.0.1:9".to_string()], "lan-abc")).unwrap();
        let name = CString::new("Jam").unwrap();
        let nope = CString::new("hello").unwrap();
        assert_eq!(unsafe { crate::jam::nori_ios_jam_join(nope.as_ptr(), name.as_ptr()) }, crate::jam::JOIN_NOT_AN_INVITE);
        let at = mark();
        assert_eq!(unsafe { crate::jam::nori_ios_jam_join(link.as_ptr(), name.as_ptr()) }, crate::jam::JOIN_STARTED);
        let joined = wait_new(at, |r| r.kind == REPORT_JAM_JOINED);
        assert_eq!((joined.flag, joined.index), (0, crate::account::LOGIN_UNREACHABLE), "{joined:?}");

        let at = mark();
        crate::jam::nori_ios_jam_leave();
        assert_eq!(wait_new(at, |r| r.kind == REPORT_JAM_LEFT).flag, 1);
        let p = queue.settings.current().unwrap();
        let ids: Vec<&str> = p.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!((ids, p.active_server_id.as_str()), (vec!["test"], "test"), "the user's own again");
    }

    /// What the iPhone's remote asked Bonjour to announce.
    #[derive(Default)]
    struct Announced(Mutex<Option<nori_core::remote::Announcement>>, std::sync::atomic::AtomicBool);

    impl nori_core::remote::Discovery for Announced {
        fn announce(&self, door: Option<nori_core::remote::Announcement>) {
            *self.0.lock().unwrap() = door;
        }

        fn browse(&self, on: bool) { self.1.store(on, std::sync::atomic::Ordering::Relaxed); }
    }

    struct Obeys;

    impl nori_core::remote::RemotePlayer for Obeys {
        fn stop_cast(&self) {}
        fn apply(&self, _: nori_core::remote::wire::Op) {}
    }

    /// Change notices, so the test waits for news rather than for time.
    struct News(Mutex<std::sync::mpsc::Sender<()>>);

    impl nori_core::remote::RemoteShown for News {
        fn marks_changed(&self) {}

        fn changed(&self) {
            let _ = self.0.lock().unwrap().send(());
        }

        fn jam_ended(&self, _: Option<String>) {}
        fn jam_called(&self, _: nori_core::remote::JamCall) {}
    }

    /// What sync tells a test's device: nothing it acts on, and that something changed.
    struct Synced(Mutex<std::sync::mpsc::Sender<()>>);

    impl nori_core::sync::SyncClient for Synced {
        fn here(&self) -> nori_core::sync::Here {
            nori_core::providers::Kinds::builtin().sync_here(nori_core::remote::wire::DeviceKind::Phone)
        }
        fn profiles(&self, _: nori_core::sync::ProfilesSynced) {}
        fn event(&self, _: nori_core::sync::SyncEvent) {}
        fn changed(&self) {
            let _ = self.0.lock().unwrap().send(());
        }
    }

    /// Sync over `settings`, through `hub`; its change notices.
    fn synced(hub: &nori_sync::hub::Hub, settings: std::sync::Arc<nori_core::settings_store::Settings>) -> (std::sync::Arc<nori_core::sync::Syncing>, std::sync::mpsc::Receiver<()>) {
        use std::sync::Arc;
        let tasks: Arc<dyn nori_tasks::Tasks> = Arc::new(nori_tasks::Native::new("ios-test-sync").unwrap());
        let net = nori_sync::hub::HubSockets::new(hub, Some(tasks.clone()));
        let (changed_to, changed) = std::sync::mpsc::channel();
        let sync = nori_core::sync::Syncing::new(settings, net.clone(), Arc::new(Synced(Mutex::new(changed_to))), nori_core::sync::Reach::Computer, Box::new(move || tasks.clone()));
        net.tell(&sync);
        (sync, changed)
    }

    /// Pairs `new` into `old`'s group through their hub.
    fn pair(old: (&nori_core::sync::Syncing, &std::sync::mpsc::Receiver<()>), new: (&nori_core::sync::Syncing, &std::sync::mpsc::Receiver<()>)) {
        use nori_core::sync::{Came, PairingView, SyncState};
        let until = |what: &str, changed: &std::sync::mpsc::Receiver<()>, ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !ready() {
                assert!(changed.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_ok(), "waited for {what}");
            }
        };
        new.0.pair_show("Phone".into());
        until("a code", new.1, &|| matches!(new.0.pairing(), PairingView::Code { .. }));
        let PairingView::Code { link, .. } = new.0.pairing() else { unreachable!() };
        assert_eq!(old.0.pair_take(link, Came::Camera, "iPhone".into()), None);
        until("what to confirm", old.1, &|| matches!(old.0.pairing(), PairingView::Confirm { .. }));
        until("the new device asks", new.1, &|| matches!(new.0.pairing(), PairingView::Join { .. }));
        old.0.pair_confirm(false);
        new.0.pair_join();
        until("paired", new.1, &|| new.0.pairing() == PairingView::Paired);
        until("connected", new.1, &|| new.0.state() == SyncState::Connected);
    }

    /// This device's session paired with another phone, and that phone controlling it over the network:
    /// it starts the iPhone playing, pauses it, sets its volume and marks, and the mirror follows the iPhone.
    /// That the place the iPhone says is the place its listener hears is `a_deep_output_says_the_place_heard`
    /// (output.rs); that a mirror runs on from when the place was heard there is core's
    /// `a_mirrored_playhead_runs_on_from_when_it_was_heard_there`.
    #[test]
    fn a_phone_controls_the_iphone_and_mirrors_the_place_heard() {
        use nori_core::client::Starrable;
        use nori_core::remote::wire::{DeviceKind, Op};
        use nori_core::remote::{Remote, RemoteMe};
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        let _one = one_session();
        hear_reports();
        let dir = nori_testdir::TempDir::new("ios-remote");
        let _close = Close;
        let (unit, out, clock) = Unit::new();
        let announced = Arc::new(Announced::default());
        // The iPhone and the phone, each with the profile, paired through a sync server in memory.
        let hub = nori_sync::hub::Hub::real_time();
        let with_profile = |dir: &std::path::Path, id: &str| {
            let settings = crate::app::app(dir).unwrap().settings.clone();
            let prefs = settings.current().unwrap();
            settings.put(nori_core::settings::StoredPrefs { servers: vec![SavedServer { id: id.into(), ..profile() }], active_server_id: id.into(), sync: true, third_party_lookups: false, ..prefs });
            settings.writer.flush();
            settings
        };
        let phone_dir = nori_testdir::TempDir::new("ios-remote-phone");
        let (iphone_settings, phone_settings) = (with_profile(dir.path(), "test"), with_profile(phone_dir.path(), "phone"));
        let (iphone_sync, iphone_changed) = synced(&hub, iphone_settings);
        let (phone_sync, phone_changed) = synced(&hub, phone_settings.clone());
        pair((&iphone_sync, &iphone_changed), (&phone_sync, &phone_changed));
        super::start_on(dir.path(), profile(), Box::new(out), false, Some(announced.clone()), Some(iphone_sync.clone()), clock).unwrap();
        let songs = vec![Song { duration: 60, ..song("a") }];
        downloaded(&songs, 60);
        let iphone = {
            let s = super::held().unwrap();
            assert!(s.setting("remoteControl", "true").is_some());
            s.remote().expect("remote control on").id()
        };
        assert!(announced.1.load(Ordering::Relaxed));
        super::nori_ios_background();
        assert!(!announced.1.load(Ordering::Relaxed));
        super::nori_ios_foreground();
        assert!(announced.1.load(Ordering::Relaxed));
        // The phone, paired with it, finds the door as Bonjour would.
        let core = nori_core::Core::new(String::new(), "phone".into(), Arc::new(nori_core::queue::Session::new(phone_settings))).unwrap();
        core.configure(nori_host::config(&profile())).unwrap();
        let client = nori_core::client::Client::new(core, nori_http::Http::new(), Default::default());
        client.set_profile(nori_host::net(&profile()));
        let (news_to, news) = std::sync::mpsc::channel();
        let me = RemoteMe { name: "Phone".into(), kind: DeviceKind::Phone };
        let phone = Remote::new(client.clone(), me, Arc::new(Obeys), Arc::new(News(Mutex::new(news_to))), None, Some(phone_sync.clone()));
        // Announced as the group's devices sign once both are in it.
        let door = announced.0.lock().unwrap().clone().expect("the door announced");
        phone.clone().watch(true);
        phone.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
        let until = |what: &str, ready: &dyn Fn(&Remote) -> bool| {
            let deadline = Instant::now() + nori_testdir::STUCK;
            while !ready(&phone) {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(news.recv_timeout(left).is_ok(), "waited for {what}");
            }
        };
        until("the iPhone listed", &|r| r.devices().iter().any(|d| d.id == iphone && d.name == super::DEVICE_NAME));
        phone.clone().pick(Some(iphone.clone()));
        until("the iPhone mirrored", &|r| r.active().is_some());

        // A queue handed over paused: the place shown is the iPhone's word alone, and stands still.
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Replace { songs, index: 0, position_ms: 12_000, play: false, order: None, shuffle: false, repeat: 0, transfer: None, listen: None, mix: None, marks: None, jam: None });
        // The song moves only while the test steps the clock: it steps while a command travels only with the
        // iPhone paused, and while playing only up to what it waits for.
        unit.play_until("the queue handed over", || seen(at, REPORT_SONG, |r| r.id == "a").is_some());
        until("the iPhone's place mirrored", &|r| r.active().is_some_and(|m| m.at == Some(0) && !m.playing && m.position_now() == 12_000));
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Play);
        // Stepped by what was heard alone: stepping until the report arrives could play the song out.
        unit.play_until("a second heard", || unit.heard_ms() >= 1_000);
        expect(at, REPORT_STATE, |r| r.state == STATE_PLAYING);
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Pause);
        expect(at, REPORT_STATE, |r| r.state == STATE_PAUSED);
        // Moved on the iPhone itself, the phone shows the place the iPhone says.
        let at = mark();
        super::nori_ios_seek(30_000);
        unit.play_until("the iPhone's own seek", || seen(at, REPORT_POSITION, |r| r.ms == 30_000).is_some());
        until("the iPhone's own seek mirrored", &|r| r.active().is_some_and(|m| !m.playing && m.position_now() == 30_000));

        // The volume: set from the phone, the app is told to set the system's; moved by the iPhone's own
        // buttons, the phone sees it.
        let volume = |r: &Remote| r.devices().into_iter().find(|d| d.id == iphone).and_then(|d| d.state?.volume);
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Volume { percent: 30 });
        expect(at, REPORT_VOLUME, |r| r.ms == 300);
        super::nori_ios_volume(0.55);
        until("the iPhone's own volume", &|r| volume(r) == Some(55));

        struct NoMarks;
        impl nori_core::library::StarsShown for NoMarks {
            fn moved(&self) {}
        }

        // The iPhone stars songs in its queue. For everything else the phone stars locally
        // and shares the mark over LAN, even when playback commands use the sync group.
        for (kind, id) in [(Starrable::Song, "a"), (Starrable::Song, "elsewhere"), (Starrable::Album, "a")] {
            for on in [true, false] {
                let at = mark();
                let mirrored = kind == Starrable::Song && phone.clone().star_where_playing(nori_core::ItemKey::own(id), on);
                assert_eq!(mirrored, kind == Starrable::Song && id == "a");
                if !mirrored {
                    nori_core::transport::block_on(client.star(kind, id.into(), on, Arc::new(NoMarks))).unwrap();
                }
                // A press is told more than once, so a late report of the one before may come first.
                let h = super::held().unwrap();
                expect(at, super::REPORT_STARRED, |_| h.core.starred(kind, id, !on) == on);
            }
        }

        let at = mark();
        phone.clone().send(iphone.clone(), Op::Seek { ms: 59_000 });
        unit.play_until("the phone's seek", || seen(at, REPORT_POSITION, |r| r.ms >= 59_000).is_some());
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Play);
        unit.play_until("the song's end", || seen(at, REPORT_STATE, |r| r.state == super::STATE_ENDED).is_some());
        let next_album = Song { duration: 1, album_id: Some("next-album".into()), ..song("b") };
        downloaded(std::slice::from_ref(&next_album), 1);
        let heard_before = unit.heard_ms();
        let at = mark();
        phone.clone().send(iphone.clone(), Op::Replace {
            songs: vec![next_album], index: 0, position_ms: 0, play: true, order: None, shuffle: false, repeat: 0, transfer: None, listen: None, mix: None, marks: None, jam: None,
        });
        unit.play_until("the new remote album heard after the old one ended", || {
            seen(at, REPORT_SONG, |r| r.id == "b").is_some() && unit.heard_ms() >= heard_before + 500
        });

        // The iPhone first: its door closing answers the phone's held poll.
        super::close();
        phone.clone().stop();
    }

    /// A request the server holds leaves the session free: while each door that asks the server waits for
    /// its answer, the door the main thread calls on every report answers at once.
    #[test]
    fn a_slow_server_never_holds_the_session() {
        use std::io::{Read, Write};
        use std::sync::mpsc::channel;
        let _one = one_session();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let (asked, requests) = channel::<String>();
        /// The connections the server holds unanswered; dropping it closes them, and the server answers
        /// no more (a closing session's last sends go at once).
        struct Held(std::sync::Arc<Mutex<Option<Vec<std::net::TcpStream>>>>);
        impl Drop for Held {
            fn drop(&mut self) {
                for conn in self.0.lock().unwrap_or_else(|p| p.into_inner()).take().into_iter().flatten() {
                    let _ = conn.shutdown(std::net::Shutdown::Both);
                }
            }
        }
        let held = std::sync::Arc::new(Mutex::new(Some(Vec::new())));
        let holds = held.clone();
        std::thread::spawn(move || {
            for mut conn in server.incoming().flatten() {
                let mut head = Vec::new();
                let mut b = [0u8];
                while !head.ends_with(b"\r\n\r\n") && conn.read(&mut b).is_ok_and(|n| n == 1) {
                    head.push(b[0]);
                }
                let mut trickle = conn.try_clone().unwrap();
                match holds.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                    Some(held) => held.push(conn),
                    None => continue,
                }
                // Answers a byte a second, so the request neither times out nor ends while it is held.
                let holding = holds.clone();
                std::thread::spawn(move || {
                    let _ = trickle.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
                    while holding.lock().unwrap_or_else(|p| p.into_inner()).is_some() && trickle.write_all(b" ").is_ok() {
                        std::thread::park_timeout(Duration::from_secs(1));
                    }
                });
                let _ = asked.send(String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string());
            }
        });
        let dir = nori_testdir::TempDir::new("ios-slow-server");
        let _close = Close;
        let _held = Held(held);
        super::start(
            dir.path(),
            SavedServer { url, ..profile() },
            Box::new(WavOutput::new(dir.path().join("heard.wav"), 2.0)),
            false,
            None,
        )
        .unwrap();
        let list = crate::pages::keep_list(81, vec![song("a")], None);
        let free = |p| unsafe { crate::value::nori_ios_value_free(p) };
        type Door = Box<dyn FnOnce() + Send>;
        let doors: [(&str, Door); 4] = [
            ("createShare", Box::new(move || free(crate::menu::nori_ios_song_share(list, 0, 3, 0, 0)))),
            ("getMusicFolders", Box::new(move || free(crate::pages::nori_ios_music_folders()))),
            ("getPlayQueue", Box::new(move || free(crate::offer::nori_ios_queue_offer()))),
            ("search3", Box::new(|| {
                let query = CString::new("slow").unwrap();
                unsafe { crate::pages::nori_ios_read(90, crate::pages::PAGE_SEARCH, query.as_ptr()) };
            })),
        ];
        for (endpoint, door) in doors {
            std::thread::spawn(door);
            let deadline = Instant::now() + nori_testdir::STUCK;
            while !requests.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("{endpoint} reached the server")).contains(endpoint) {}
            let (now, got_now) = channel();
            std::thread::spawn(move || {
                let raw = crate::pages::nori_ios_now();
                unsafe { crate::value::nori_ios_value_free(raw) };
                let _ = now.send(());
            });
            assert!(got_now.recv_timeout(nori_testdir::STUCK).is_ok(), "the main thread waited for {endpoint}");
        }
    }

    #[test]
    fn a_first_run_answer_sets_its_settings_in_the_open_session() {
        use nori_core::settings::AutoMixMode;
        let _one = one_session();
        let raw = crate::pages::nori_ios_setup();
        let questions = unsafe { crate::value::take(raw) };
        assert_eq!(questions[0]["step"], "Listening");
        let online = 2;
        assert_eq!(questions[online]["step"], "Online", "{questions}");
        assert!(questions.as_array().unwrap().iter().any(|q| q["step"] == "Data"), "{questions}");
        assert!(questions[online]["settings"].as_array().is_some_and(|s| s.iter().any(|n| n == "lyricsOnline") && s.iter().any(|n| n == "similarListenBrainz")), "{questions}");
        assert_eq!(questions[online + 1]["step"], "Look");
        assert_eq!(questions[0]["answers"], serde_json::json!(["NoMixing", "AutoMix"]));
        assert_eq!(crate::pages::nori_ios_setup_answer(0, 1), 0, "nothing open");

        let dir = nori_testdir::TempDir::new("ios-setup");
        let _close = Close;
        super::start(dir.path(), profile(), Box::new(WavOutput::new(dir.path().join("heard.wav"), 2.0)), true, None).unwrap();
        assert_eq!(crate::pages::nori_ios_setup_answer(0, 1), 1);
        assert_eq!(crate::pages::nori_ios_setup_answer(online as u32, 0), 0, "the online lookups offer no answers");
        assert_eq!(crate::pages::nori_ios_setup_answer(online as u32 + 1, 0), 0, "nor does the look");
        let prefs = super::with_session(|s| s.core.session.settings.current().unwrap()).unwrap();
        assert_eq!(prefs.auto_mix, AutoMixMode::Dj);
    }

    /// A directory whose database holds the test profile, in use.
    fn saved_profile(name: &str) -> nori_testdir::TempDir {
        let dir = nori_testdir::TempDir::new(name);
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&nori_host::db_path(dir.path())).unwrap();
        prefs.servers = vec![profile()];
        prefs.active_server_id = "test".into();
        settings.put(prefs);
        settings.writer.flush();
        dir
    }

    /// Opens a session with a file for its sound card.
    fn on_file(
        dir: &std::path::Path,
    ) -> impl FnOnce(std::sync::Arc<nori_core::queue::Session>, SavedServer) -> Result<(), nori_host::session::OpenError> + '_ {
        move |queue, profile| {
            super::start_queue(dir, queue, profile, Box::new(WavOutput::new(dir.join("heard.wav"), 2.0)), true, None, None, nori_host::session::Session::prepare)
        }
    }

    fn answer(p: *mut serde_json::Value) -> serde_json::Value {
        assert!(!p.is_null(), "opened");
        unsafe { crate::value::take(p) }
    }

    #[test]
    fn the_autoeq_picker_keeps_the_session_and_output_that_requested_the_curve() {
        use crate::sound::pick_curve;
        const BUDS: &str = "Bluetooth: Buds";
        const PRESET: &str = "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70\n";
        let _one = one_session();
        let dir = saved_profile("ios-picker");
        let _close = Close;
        let turns = super::Turns::new();
        let open = || super::reopen(dir.path(), &turns, on_file(dir.path())).unwrap();
        let speaker = nori_core::outputs::outputs_speaker();
        let arrive = |output: &str| {
            let s = super::held().unwrap();
            s.device_effect(output, s.core.device_arrive(output.into()));
        };
        let eq = || super::held().unwrap().core.session.settings.prefs(|p| p.eq_enabled);
        let profiles = || super::held().unwrap().core.profiles().unwrap();
        open();
        arrive(BUDS);
        let before = profiles();
        let route = std::cell::Cell::new(BUDS);
        let pick = |during: &dyn Fn()| {
            pick_curve(BUDS.into(), "Buds EQ".into(), || route.get().into(), |_| {
                during();
                Ok(Some(PRESET.into()))
            })
        };

        // The audio session can know the new route before the engine sees it.
        assert!(pick(&|| route.set(&speaker)).is_null());
        route.set(BUDS);
        assert!(pick(&|| {
            route.set(&speaker);
            arrive(&speaker);
        }).is_null());
        assert!(!eq());
        assert_eq!(profiles(), before);
        route.set(BUDS);
        arrive(BUDS);
        assert!(pick(&|| {
            arrive(&speaker);
            arrive(BUDS);
        }).is_null());
        assert!(pick(&|| {
            open();
            arrive(BUDS);
        }).is_null());
        assert_eq!(profiles(), before);
        assert!(!eq());

        // Choosing an inactive device still saves its binding without loading it.
        route.set(&speaker);
        arrive(&speaker);
        assert!(pick(&open).is_null());
        assert_eq!(profiles(), before);
        arrive(&speaker);
        assert_eq!(answer(pick(&|| {}))["value"], true);
        assert!(profiles().iter().any(|p| p.name == "Buds EQ" && p.outputs == [BUDS]));
        assert!(!eq());
        super::held().unwrap().core.device_forget(BUDS.into());
        route.set(BUDS);
        arrive(BUDS);
        assert!(!eq());
        assert_eq!(answer(pick(&|| {}))["value"], true);
        assert!(eq());
    }

    /// A profile switch that fails says why as the launch's open does: the kind the app words, and what
    /// went wrong.
    #[test]
    fn a_failed_reopen_says_why_as_an_open_does() {
        let _one = one_session();
        let dir = nori_testdir::TempDir::new("ios-reopen-none");
        let path = CString::new(dir.path().to_str().unwrap()).unwrap();
        let opened = answer(unsafe { super::nori_ios_open(path.as_ptr(), std::ptr::null()) });
        let reopened = answer(unsafe { super::nori_ios_reopen(path.as_ptr()) });
        assert_eq!(reopened, opened);
        assert_eq!((reopened["kind"].as_str(), reopened["said"].as_str()), (Some("other"), Some("no saved server")));
    }

    /// A panic while a profile opens answers a failure, never an open, and frees its turn.
    #[test]
    fn a_panic_while_opening_answers_a_failure() {
        let _one = one_session();
        let dir = saved_profile("ios-open-panic");
        let turns = super::Turns::new();
        let failed = answer(super::open_answer(|| super::reopen(dir.path(), &turns, |_, _| panic!("a bug"))));
        assert_eq!(failed["kind"], "other", "{failed}");
        assert!(super::held().is_none());
        let _close = Close;
        assert!(super::open_answer(|| super::reopen(dir.path(), &turns, on_file(dir.path()))).is_null(), "the next turn opens");
    }

    /// Two profile switches at once (two quick edits of the group in use) open one after the other: both
    /// open, and never two sessions at once.
    #[test]
    fn reopens_take_turns() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc::channel;
        let _one = one_session();
        let dir = saved_profile("ios-reopen-turns");
        let _close = Close;
        let turns = super::Turns::new();
        let (entered, first_in) = channel();
        let (go, first_go) = channel::<()>();
        let second_done = AtomicBool::new(false);
        let (dir, turns) = (&dir, &turns);
        std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                super::reopen(dir.path(), turns, |queue, profile| {
                    entered.send(()).unwrap();
                    first_go.recv_timeout(nori_testdir::STUCK).expect("let go");
                    on_file(dir.path())(queue, profile)
                })
            });
            first_in.recv_timeout(nori_testdir::STUCK).expect("the first reopen opens");
            let second = scope.spawn(|| {
                let opened = super::reopen(dir.path(), turns, on_file(dir.path()));
                second_done.store(true, Ordering::SeqCst);
                turns.look();
                opened
            });
            // The second waits for its turn, or (without turns) opens beside the first.
            turns.wait_until("the second reopen", |asked| asked >= 2 || second_done.load(Ordering::SeqCst));
            go.send(()).unwrap();
            let (first, second) = (first.join().unwrap(), second.join().unwrap());
            assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
        });
        assert!(super::held().is_some());
    }

}
