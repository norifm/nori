//! Downloads: the in-memory mirror of the downloads table ([`Held`]) and the tracker of what the
//! platform reports ([`Tracker`]): per-song progress, the batch, speed and time left, and the processing
//! after the bytes (lyrics, analysis, beat model). The platform moves the bytes and words the facts.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::task::{Poll, Waker};
use nori_time::Instant;

use nori_model::{alog, DownloadPhase, ItemKey, Keyed, Song};
use parking_lot::{Mutex, MutexGuard};
use rusqlite::{Connection, OptionalExtension};

/// Finished songs the downloads screen keeps listing this session.
pub const RECENT: usize = 50;
/// Songs downloaded at once; the rest queue in order.
pub const DOWNLOADS_AT_ONCE: usize = 4;

/// [`DOWNLOADS_AT_ONCE`], for the platform.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn downloads_at_once() -> u32 {
    DOWNLOADS_AT_ONCE as u32
}
/// Progress is passed on at most this often, and only after a whole percent.
const GATE_MS: i64 = 250;
const GATE_STEP: f32 = 0.01;
/// Progress against an estimated size stops short of full, since estimates can be low.
const ESTIMATE_CEILING: f32 = 0.97;
const UNKNOWN_SONG_BYTES: f64 = 8_000_000.0;
/// The batch speed's averaging time constant, its shortest sample, and how long it is measured before
/// a time left is given.
const RATE_TAU_MS: f64 = 10_000.0;
const RATE_SAMPLE_MS: i64 = 500;
const RATE_WARM_MS: f64 = 1_500.0;
/// Step guesses weigh as this many songs against timed steps.
const PACE_PRIOR: f64 = 2.0;
/// How long an analysis measured while downloading may run past the last byte.
const ANALYSIS_TAIL_S: f64 = 2.0;
/// Prior share of songs needing an analysis from disk.
const FROM_DISK_GUESS: f64 = 0.5;
/// How long songs may wait in a lane with no step running (its worker gone) before they are let go.
const LANE_IDLE_MS: i64 = 60_000;

// media3's `Download.STATE_*`.
pub const QUEUED: i32 = 0;
const STOPPED: i32 = 1;
pub const DOWNLOADING: i32 = 2;
pub const COMPLETED: i32 = 3;
pub const FAILED: i32 = 4;
pub const REMOVING: i32 = 5;
const RESTARTING: i32 = 7;

/// Flags [`Tracker::followed`] and [`Tracker::removed`] return.
pub const NEW_BATCH: i32 = 1;
pub const DRAINED: i32 = 2;
pub const MARKS: i32 = 4;

/// Work after the bytes. Lyrics run in one lane, analysis and beats share another (one decode feeds
/// both); each lane takes one song at a time, the two lanes in parallel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Lyrics,
    Analysis,
    Beats,
}

impl Work {
    const ALL: [Work; 3] = [Work::Lyrics, Work::Analysis, Work::Beats];

    fn lane(self) -> usize {
        (self != Work::Lyrics) as usize
    }

    /// How long one song's step may run before it is given up. Generous: steps run at the lowest
    /// priority, so this only catches a stuck step.
    fn limit_ms(self) -> i64 {
        [30_000, 180_000, 600_000][self as usize]
    }

    fn guess_ms(self) -> f64 {
        [3_000.0, 5_000.0, 40_000.0][self as usize]
    }
}

/// Why a download failed during this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DownloadFailure {
    Authentication,
    Forbidden,
    NotFound,
    Network,
    Timeout,
    Storage,
    Http { status: u16 },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Downloading,
    Failed(Option<DownloadFailure>),
    Done,
    /// Saved, with work still pending, by [`Work`].
    Processing([bool; 3]),
}

impl Phase {
    /// The phase the screens show; processing shows lyrics, else analysis, else beats.
    pub fn shown(self) -> DownloadPhase {
        match self {
            Phase::Downloading => DownloadPhase::Downloading,
            Phase::Failed(_) => DownloadPhase::Failed,
            Phase::Done => DownloadPhase::Done,
            Phase::Processing([true, ..]) => DownloadPhase::FindingLyrics,
            Phase::Processing([_, true, _]) => DownloadPhase::Analysing,
            Phase::Processing(_) => DownloadPhase::DetectingBeats,
        }
    }

    fn failure(self) -> Option<DownloadFailure> {
        match self {
            Phase::Failed(reason) => reason,
            _ => None,
        }
    }

    fn processing(pending: [bool; 3]) -> Phase {
        if pending.contains(&true) { Phase::Processing(pending) } else { Phase::Done }
    }

    fn pending(self) -> [bool; 3] {
        if let Phase::Processing(p) = self { p } else { [false; 3] }
    }

    fn waits(self, work: Work) -> bool {
        self.pending()[work as usize]
    }

    fn without(self, work: Work) -> Phase {
        match self {
            Phase::Processing(mut p) => {
                p[work as usize] = false;
                Phase::processing(p)
            }
            p => p,
        }
    }
}

/// A song's state as its audio is saved, for [`needs`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Saved {
    /// Not a radio stream.
    pub analysable: bool,
    /// Being analysed as its bytes arrive, not finished yet.
    pub measuring: bool,
    /// Has an analysis of the current version.
    pub analysed: bool,
    /// The beat model reads downloads (AutoMix on, in a build that has it).
    pub model_on: bool,
    /// The model has read both ends of the current analysis.
    pub beats_done: bool,
}

/// What a saved song still needs after its bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    pub analysis: bool,
    pub beats: bool,
}

/// What `s` needs once saved. Always an analysis (also used for lyrics sync and untagged loudness); the
/// beat model when it reads downloads and has not read the current analysis.
pub fn needs(s: Saved) -> Needs {
    if !s.analysable {
        return Needs::default();
    }
    let fresh = s.measuring || !s.analysed;
    Needs { analysis: fresh, beats: s.model_on && (fresh || !s.beats_done) }
}

/// Monotonic ms for timing steps.
fn mono_ms() -> i64 {
    nori_time::monotonic().as_millis() as i64
}

/// What a batch still needs ([`Tracker::to_come`]).
struct ToCome {
    bytes: f64,
    lyrics: i32,
    beats: i32,
    analysing: bool,
}

/// A song's details, read once.
#[derive(Debug, Clone, Default)]
struct Info {
    title: String,
    album: String,
    artist: String,
    /// The cover's id, or empty.
    cover: String,
    /// Expected size, bytes (0 unknown).
    estimate: i64,
}

#[derive(Debug, Clone)]
struct Slot {
    id: ItemKey,
    estimate: i64,
    length: i64,
    bytes: i64,
    started_at: i64,
    /// The last progress passed on, NaN before the first.
    gate_value: f32,
    gate_at: i64,
    speed_bytes: i64,
    speed_at: i64,
    rate: f64,
}

/// Everything queued since the queue was last empty. Its total stays fixed while songs finish ("12 of 49").
#[derive(Debug, Default)]
struct Batch {
    /// The songs still to come, each with its expected size, 0 while unknown.
    open: HashMap<ItemKey, i64>,
    /// Those sizes together and how many are known, kept as songs come and go: the notification asks about
    /// a whole library's songs at every change.
    expected_bytes: i64,
    expected_sized: i64,
    failed_ids: HashSet<ItemKey>,
    labels: HashMap<ItemKey, String>,
    total: i32,
    done: i32,
    failed: i32,
    /// Total size and count of sized finished songs, for guessing the rest.
    done_bytes: i64,
    done_sized: i64,
}

impl Batch {
    fn finished(&self) -> i32 {
        self.done + self.failed
    }

    /// A song queued, `expected` bytes (0 unknown); true when it starts a new batch. A failed song queued again
    /// is not counted twice.
    fn queued(&mut self, id: &ItemKey, label: &str, expected: i64) -> bool {
        if self.open.contains_key(id) {
            return false;
        }
        let fresh = self.open.is_empty();
        if fresh {
            *self = Batch::default();
        }
        if self.failed_ids.remove(id) {
            self.failed -= 1;
        } else {
            self.total += 1;
        }
        self.open.insert(id.clone(), 0);
        self.expects(id, expected);
        if !label.trim().is_empty() {
            self.labels.insert(id.clone(), label.to_string());
        }
        fresh
    }

    /// Open song `id` is expected to have `bytes`.
    fn expects(&mut self, id: &ItemKey, bytes: i64) {
        let Some(known) = self.open.get_mut(id) else { return };
        let before = std::mem::replace(known, bytes.max(0));
        self.expected_bytes += bytes.max(0) - before;
        self.expected_sized += (bytes > 0) as i64 - (before > 0) as i64;
    }

    /// Song `id` is open no more; whether it was.
    fn closed(&mut self, id: &ItemKey) -> bool {
        self.expects(id, 0);
        self.open.remove(id).is_some()
    }

    fn completed(&mut self, id: &ItemKey) {
        if self.closed(id) {
            self.done += 1;
        }
    }

    fn failed(&mut self, id: &ItemKey) {
        if self.closed(id) {
            self.failed += 1;
            self.failed_ids.insert(id.clone());
        }
    }

    /// Cancelled or a failure given up on: no longer counted.
    fn removed(&mut self, id: &ItemKey) {
        if self.closed(id) {
            self.total -= 1;
        } else if self.failed_ids.remove(id) {
            self.failed -= 1;
            self.total -= 1;
        }
        self.labels.remove(id);
    }

    /// The album every song of the batch shares, if any.
    fn label(&self) -> Option<&str> {
        if (self.labels.len() as i32) < self.total {
            return None;
        }
        let mut names = self.labels.values();
        let first = names.next()?;
        names.all(|n| n == first).then_some(first.as_str())
    }

    /// Progress 0..1: finished songs plus in-flight fractions.
    fn fraction(&self, in_flight: f64) -> f32 {
        if self.total <= 0 {
            return 0.0;
        }
        (((self.finished() as f64 + in_flight) / self.total as f64) as f32).clamp(0.0, 1.0)
    }
}

/// The running batch's notification facts ([`Tracker::notice`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Notice {
    pub kind: NoticeKind,
    /// The song in flight, from 1, of `total`.
    pub position: i32,
    pub total: i32,
    pub permille: i32,
    /// Bytes a second, and seconds left (-1 unknown).
    pub speed_bps: i64,
    pub eta_s: i64,
    /// The in-flight song's title, artist and cover id, each empty when unknown.
    pub current: String,
    pub artist: String,
    pub cover: String,
    /// The batch's shared album when it has several songs, or empty.
    pub label: String,
}

/// What a second's [`Tracker::notice`] found; the discriminant is what Kotlin's `progressNotification` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeChange {
    Same = 0,
    /// Read [`Tracker::notice_facts`].
    Changed = 1,
    BatchOver = 2,
}

/// Which running-batch notification title applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum NoticeKind {
    /// "Waiting for a network".
    #[default]
    Waiting,
    /// "Downloading “Title”".
    OneNamed,
    /// "Downloading 1 song".
    One,
    /// "Downloading: 12 of 49".
    Many,
}

/// The batch speed: an exponential average normalised by its accumulated weight, so the first seconds
/// are the plain average.
#[derive(Debug, Default)]
struct Throughput {
    ema: f64,
    weight: f64,
    at: i64,
    bytes: i64,
}

impl Throughput {
    /// Starts the next sample here, discarding the idle stretch.
    fn restart(&mut self, now: i64, bytes: i64) {
        (self.at, self.bytes) = (now, bytes);
    }

    /// `bytes` is the running total received at `now`.
    fn sample(&mut self, now: i64, bytes: i64) {
        let dt = now - self.at;
        if dt < RATE_SAMPLE_MS {
            return;
        }
        let instant = (bytes - self.bytes).max(0) as f64 * 1000.0 / dt as f64;
        let a = 1.0 - (-(dt as f64) / RATE_TAU_MS).exp();
        self.ema += a * (instant - self.ema);
        self.weight += a * (1.0 - self.weight);
        self.restart(now, bytes);
    }

    fn rate(&self) -> f64 {
        if self.weight > 0.0 { self.ema / self.weight } else { 0.0 }
    }

    fn settled(&self) -> bool {
        self.weight >= 1.0 - (-RATE_WARM_MS / RATE_TAU_MS).exp()
    }
}

/// Mean duration of one song's step of a [`Work`], blended with its guess. Lyrics that end without a step
/// count as 0 ms, so a platform that looks none up converges to nothing.
#[derive(Debug, Default, Clone, Copy)]
struct Pace {
    took_ms: i64,
    done: i64,
}

/// The `app_kv` key of this device's learned [`Pace`]s, kept across runs: `took_ms done` per [`Work`].
const PACES_KEY: &str = "work_paces";

fn paces_text(paces: &[Pace; 3]) -> String {
    paces.iter().map(|p| format!("{} {}", p.took_ms, p.done)).collect::<Vec<_>>().join(" ")
}

/// Unreadable text is no learning: the guesses stand.
fn paces_from(text: &str) -> [Pace; 3] {
    let n: Vec<i64> = text.split(' ').filter_map(|v| v.parse().ok()).collect();
    if n.len() != 6 || n.iter().any(|v| *v < 0) {
        return [Pace::default(); 3];
    }
    [0, 1, 2].map(|i| Pace { took_ms: n[2 * i], done: n[2 * i + 1] })
}

impl Pace {
    fn per_song_s(&self, work: Work) -> f64 {
        ((self.took_ms as f64 + work.guess_ms() * PACE_PRIOR) / (self.done as f64 + PACE_PRIOR) / 1000.0).min(work.limit_ms() as f64 / 1000.0)
    }
}

/// One lane: the running step (song, work, start) and when the lane last moved.
#[derive(Debug, Default)]
struct Lane {
    step: Option<(ItemKey, Work, i64)>,
    since: i64,
}

/// The displayed time left: counts down steadily while the fresh estimate stays within 10 % (or 2 s),
/// easing towards it; jumps to it otherwise.
#[derive(Debug)]
struct Countdown {
    /// Seconds, negative unknown.
    secs: f64,
    at: i64,
    /// The estimate last given to [`Countdown::holding`], negative none.
    estimate: f64,
}

impl Default for Countdown {
    fn default() -> Self {
        Countdown { secs: -1.0, at: 0, estimate: -1.0 }
    }
}

impl Countdown {
    fn next(&mut self, fresh: f64, now: i64) -> i64 {
        if fresh <= 0.0 {
            self.secs = -1.0;
            return -1;
        }
        let mut secs = fresh;
        if self.secs >= 0.0 {
            let expected = (self.secs - (now - self.at) as f64 / 1000.0).max(0.0);
            if (fresh - expected).abs() <= (expected * 0.1).max(2.0) {
                secs = expected + (fresh - expected) * 0.2;
            }
        }
        (self.secs, self.at) = (secs, now);
        secs.ceil() as i64
    }

    /// As [`Countdown::next`], with a step running: the count goes no lower than `floor`, the time left with
    /// that step done, and holds there while the step runs long. Counting on past it would only jump back up
    /// when the step ended and the next estimate came.
    fn holding(&mut self, fresh: f64, floor: Option<f64>, now: i64) -> i64 {
        let expected = (self.secs - (now - self.at) as f64 / 1000.0).max(0.0);
        let grew = fresh > self.estimate + 0.5;
        self.estimate = fresh;
        // Behind the estimate but not given more to do: down with the clock, as far as the floor.
        if let Some(floor) = floor.filter(|_| self.secs >= 0.0 && fresh > expected && !grew) {
            let secs = expected.max(floor);
            (self.secs, self.at) = (secs, now);
            return secs.ceil() as i64;
        }
        self.next(fresh, now)
    }
}

/// Input to [`time_left`], by [`Work`]: songs waiting, songs still to come that will need it, and
/// seconds per song. `tail`: an analysis measured while downloading may run past the last byte.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct After {
    waiting: [f64; 3],
    to_come: [f64; 3],
    per: [f64; 3],
    tail: bool,
}

/// Seconds until everything is done (-1: unknown). `download_s`: the remaining bytes at the batch speed.
/// Each lane runs serially, the lanes in parallel; the last song's steps follow its last byte.
fn time_left(download_s: Option<f64>, a: &After) -> f64 {
    let Some(dl) = download_s else { return -1.0 };
    let mut end = dl;
    for lane in 0..2 {
        let (mut queue, mut last) = (0.0, 0.0);
        for i in Work::ALL.into_iter().filter(|w| w.lane() == lane).map(|w| w as usize) {
            queue += (a.waiting[i] + a.to_come[i]) * a.per[i];
            last += a.to_come[i].min(1.0) * a.per[i];
        }
        if queue > 0.0 {
            end = end.max(if last > 0.0 { queue.max(dl + last) } else { queue });
        }
    }
    if a.tail {
        end = end.max(dl + ANALYSIS_TAIL_S);
    }
    end
}

/// Expected download size: duration at the transcode bitrate, or the file size at original quality.
pub fn expected_bytes(size_bytes: i64, duration_s: i64, bitrate_kbps: i32) -> i64 {
    if bitrate_kbps > 0 && duration_s > 0 { duration_s * bitrate_kbps as i64 * 125 } else { size_bytes }
}

/// Progress against the stated length, else the estimate (capped below 1), else -1.
pub fn fraction(length: i64, bytes: i64, estimate: i64) -> f32 {
    if length > 0 {
        (bytes as f64 / length as f64).clamp(0.0, 1.0) as f32
    } else if estimate > 0 {
        ((bytes as f64 / estimate as f64) as f32).clamp(0.0, ESTIMATE_CEILING)
    } else {
        -1.0
    }
}

/// Whether progress `f` (negative: unknown) is worth drawing after `last` (NaN: nothing yet) shown at
/// `last_at`: the first value, a switch to or from unknown, the finish, else a whole percent at most every
/// [`GATE_MS`].
fn gate(last: f32, last_at: i64, f: f32, now: i64) -> bool {
    if last.is_nan() || (f < 0.0) != (last < 0.0) {
        true
    } else if f < 0.0 {
        false
    } else if f >= 1.0 {
        last < 1.0
    } else {
        now - last_at >= GATE_MS && (f - last).abs() >= GATE_STEP
    }
}

/// A running song's row facts on the downloads screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowFacts {
    /// Whole percent, -1 when the size is not known.
    pub percent: i32,
    /// Bytes a second (0 unknown) and seconds left (-1 unknown).
    pub speed_bps: i64,
    pub eta_s: i64,
}

/// Saved songs waiting for each kind of work, and seconds left (-1 unknown), for the notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Processing {
    pub lyrics: i32,
    pub analysing: i32,
    pub beats: i32,
    pub eta_s: i64,
    /// The work finished of this run's work so far, 0..1000: the notification's bar.
    pub permille: i32,
}

/// What the downloads are doing, for a client that draws its own progress ([`Tracker::progress`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// A batch's bytes arrive.
    Fetching(Notice),
    /// Saved songs are worked on; `after_fetching`: a batch downloaded first, its stage already done.
    Processing { work: Processing, after_fetching: bool },
}

impl Progress {
    /// Songs wait for a network and nothing else is under way: it stands still, so a client need not ask again.
    pub fn held(&self) -> bool {
        matches!(self, Progress::Fetching(n) if n.kind == NoticeKind::Waiting)
    }
}

/// Which finished-batch notification title applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SummaryTitle {
    /// "`failed` songs couldn’t be downloaded".
    Failed,
    /// "“`label`” downloaded": more than one song, all from one album, none failed.
    Album,
    /// "`done` songs downloaded".
    Downloaded,
}

/// The line under a finished batch's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SummaryText {
    None,
    /// Some failed, some did not: "`done` downloaded · tap to see what failed".
    SomeFailed,
    /// All failed: "Tap to try again".
    TryAgain,
}

/// How a batch went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub title: SummaryTitle,
    pub text: SummaryText,
    pub done: i32,
    pub failed: i32,
    /// The album, for [`SummaryTitle::Album`]; empty otherwise.
    pub label: String,
}

/// Parallel lists of changed ids, their phases, failure causes, and phase start times.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadMarks {
    pub ids: Vec<ItemKey>,
    pub phases: Vec<Option<DownloadPhase>>,
    pub failures: Vec<Option<DownloadFailure>>,
    pub at: Vec<i64>,
}

/// Every reported download, the batch, the processing after the bytes and the notification state.
#[derive(Debug, Default)]
pub struct Tracker {
    /// Where song details are read from when [`Tracker::know`] was not told.
    db: Option<Arc<Mutex<Connection>>>,
    /// Each download transferring by its slot ([`Tracker::open`]); a closed one's is free.
    slots: Vec<Option<Slot>>,
    batch: Batch,
    marks: HashMap<ItemKey, (Phase, i64)>,
    /// Songs whose mark changed since [`Tracker::marks_changed`].
    changed: HashSet<ItemKey>,
    info: HashMap<ItemKey, Info>,
    /// Songs being analysed as their bytes arrive.
    analysing: HashSet<ItemKey>,
    /// The beat model reads downloads once saved, as the batch was queued ([`Tracker::set_beats_ahead`]).
    beats_ahead: bool,
    /// Waiters on mark changes, woken after the lock is released when `wake` is set.
    wakers: Vec<Waker>,
    wake: bool,
    /// The platform follows another core's downloads now: waiting on these marks ends at once.
    let_go: bool,
    download_kbps: i32,
    speed_bps: i64,
    eta_s: i64,
    notice: Notice,
    /// Bytes received in this process (a resumed download's earlier bytes excluded).
    received: i64,
    rate: Throughput,
    paces: [Pace; 3],
    lanes: [Lane; 2],
    /// Songs saved in this process, and how many needed an analysis from disk.
    saved: i64,
    from_disk: i64,
    countdown: Countdown,
    /// The notification's time left while bytes arrive: the download's own, the work after it has its own notification.
    download_countdown: Countdown,
    /// Steps of work finished since the last time none was waiting: how far the processing notification's bar is.
    processed: i32,
    /// [`Tracker::progress`] showed bytes arriving since the work was last all done.
    fetched: bool,
    /// The platform's last `now` and when it was given, to extrapolate the platform clock.
    clock: Option<(i64, Instant)>,
    /// Actual vs estimated size of finished songs, to scale remaining estimates.
    sized_actual: i64,
    sized_estimate: i64,
}

impl Tracker {
    /// The queued `songs`' titles and sizes, so reports about them never wait for the database.
    pub fn know(&mut self, songs: &[Song]) {
        songs.iter().for_each(|s| self.keep_info(&s.key(), Some(s)));
    }

    /// Follows the download bitrate setting for size estimates; a change drops the cached estimates.
    pub fn follow_quality(&mut self, kbps: i32) {
        if self.download_kbps != kbps {
            self.download_kbps = kbps;
            self.info.clear();
            (self.sized_actual, self.sized_estimate) = (0, 0);
        }
    }

    /// What [`Tracker::know`] was told about `id`, else what the database says when it is free: callers
    /// include the main thread and `@CriticalNative` doors, which must not wait. None while it is busy.
    fn info(&mut self, id: &ItemKey) -> Option<&Info> {
        if !self.info.contains_key(id) {
            let c = self.db.as_ref()?.try_lock()?;
            let sql = format!(concat!("SELECT {} FROM downloads i WHERE ", nori_db::of_key!()), nori_db::items::SONG);
            let song = c.prepare_cached(&sql).and_then(|mut st| st.query_row(nori_db::key_params(id), |r| nori_db::items::song(r, 0))).ok();
            drop(c);
            self.keep_info(id, song.as_ref());
        }
        self.info.get(id)
    }

    fn keep_info(&mut self, id: &ItemKey, found: Option<&Song>) {
        let info = found.map_or_else(Info::default, |s| Info {
            estimate: expected_bytes(s.size as i64, s.duration as i64, self.download_kbps),
            title: s.title.replace('\n', " "),
            album: s.album.replace('\n', " "),
            artist: s.artist.replace('\n', " "),
            cover: s.cover_art.clone().unwrap_or_default(),
        });
        self.batch.expects(id, info.estimate);
        self.info.insert(id.clone(), info);
    }

    fn slot_of(&self, id: &ItemKey) -> Option<usize> {
        self.slots.iter().position(|s| s.as_ref().is_some_and(|s| s.id == *id))
    }

    /// The downloads transferring.
    fn open_slots(&self) -> impl Iterator<Item = &Slot> {
        self.slots.iter().flatten()
    }

    fn close(&mut self, id: &ItemKey) {
        if let Some(i) = self.slot_of(id) {
            self.slots[i] = None;
        }
    }

    fn mark(&mut self, id: &ItemKey, phase: Phase, now: i64) -> bool {
        if phase == Phase::Downloading && self.marks.get(id).is_some_and(|m| m.0 == phase) {
            return false;
        }
        self.marks.insert(id.clone(), (phase, now));
        self.changed.insert(id.clone());
        self.wake = true;
        if phase == Phase::Done {
            self.recent_only();
        }
        true
    }

    fn unmark(&mut self, id: &ItemKey) -> bool {
        let had = self.marks.remove(id).is_some();
        if had {
            self.changed.insert(id.clone());
            self.wake = true;
        }
        had
    }

    /// Drops finished marks beyond the latest [`RECENT`].
    fn recent_only(&mut self) {
        let mut done: Vec<(i64, ItemKey)> = self.marks.iter().filter(|(_, m)| m.0 == Phase::Done).map(|(id, m)| (m.1, id.clone())).collect();
        if done.len() > RECENT {
            done.sort();
            for (_, id) in &done[..done.len() - RECENT] {
                self.unmark(id);
            }
        }
    }

    pub fn phase(&self, id: &ItemKey) -> Option<DownloadPhase> {
        self.marks.get(id).map(|m| m.0.shown())
    }

    /// The cause of this session's failed download, when the downloader reported one.
    pub fn failure(&self, id: &ItemKey) -> Option<DownloadFailure> {
        self.marks.get(id).and_then(|m| m.0.failure())
    }

    /// Every song marked, those done only from `since` on, with its phase and, while its bytes arrive, their
    /// facts: for a client that reads the marks together now and then.
    pub fn marks_since(&self, since: i64) -> Vec<(ItemKey, DownloadPhase, Option<RowFacts>)> {
        self.marks
            .iter()
            .filter(|(_, m)| m.0 != Phase::Done || m.1 >= since)
            .map(|(id, m)| (id.clone(), m.0.shown(), if m.0 == Phase::Downloading { row_facts(&self.slots, id) } else { None }))
            .collect()
    }

    /// Songs marked finished or processing this session.
    pub fn saved_ids(&self) -> Vec<ItemKey> {
        self.marks.iter().filter(|(_, m)| matches!(m.0, Phase::Done | Phase::Processing(_))).map(|(id, _)| id.clone()).collect()
    }

    /// Saved songs waiting for each [`Work`].
    fn processing(&self) -> [i32; 3] {
        let mut n = [0; 3];
        for m in self.marks.values() {
            for w in Work::ALL {
                n[w as usize] += m.0.waits(w) as i32;
            }
        }
        n
    }

    /// The work left after the bytes: the saved songs', plus `to_come` songs needing lyrics (and an
    /// analysis at the observed from-disk share) and `beats_to_come` needing the model. `tail`: a
    /// downloading song is being analysed as it arrives.
    fn after(&self, to_come: i32, beats_to_come: i32, tail: bool) -> After {
        let n = self.processing();
        // Songs analysed while downloading only wait for a short tail, not a full analysis.
        let arriving = self.marks.iter().filter(|(id, m)| m.0.waits(Work::Analysis) && self.analysing.contains(*id)).count() as f64;
        let share = (self.from_disk as f64 + FROM_DISK_GUESS) / (self.saved as f64 + 1.0);
        After {
            waiting: [n[0] as f64, (n[1] as f64 - arriving).max(0.0), n[2] as f64],
            to_come: [to_come as f64, to_come as f64 * share, beats_to_come as f64],
            per: Work::ALL.map(|w| self.paces[w as usize].per_song_s(w)),
            tail: tail || arriving > 0.0,
        }
    }

    /// The platform's clock reads `now`.
    fn saw(&mut self, now: i64) {
        self.clock = Some((now, Instant::now()));
    }

    /// The platform's clock now, extrapolated from its last reading.
    fn platform_now(&self) -> Option<i64> {
        self.clock.map(|(at, instant)| at + instant.elapsed().as_millis() as i64)
    }

    /// Reconcile the engine's waiting list. A newly opened profile can have thousands
    /// of uncached songs. Read those together, leaving sparse misses to `info`.
    pub fn follow_pending(&mut self, ids: &[ItemKey], waiting: impl Fn(&ItemKey) -> bool, now: i64) {
        let waiting = ids.iter().filter(|id| waiting(id));
        if self.info.len() < ids.len() / 2 {
            let missing: HashSet<_> = waiting.clone().filter(|id| !self.info.contains_key(*id)).collect();
            if missing.len() > ids.len() / 2 {
                self.read_pending(&missing);
            }
        }
        for (index, id) in waiting.enumerate() {
            if index == 0 {
                self.saw(now);
            }
            // An open entry can still need its estimate after a quality change,
            // or its mark cleared when the platform queues it again.
            if self.batch.open.contains_key(id) && self.info.contains_key(id) {
                self.unmark(id);
            } else {
                self.followed(id, QUEUED, now);
            }
        }
    }

    fn read_pending(&mut self, missing: &HashSet<&ItemKey>) {
        let Some(db) = self.db.clone() else { return };
        let Some(c) = db.try_lock() else { return };
        let sql = format!(concat!("SELECT {} FROM downloads i WHERE +server ", nori_db::in_profile!(), " AND done=0"), nori_db::items::SONG);
        // Any unread rows still go through the ordinary per-song fallback.
        let Ok(mut st) = c.prepare_cached(&sql) else { return };
        let Ok(mut rows) = st.query([]) else { return };
        while let Ok(Some(row)) = rows.next() {
            let Ok(song) = nori_db::items::song(row, 0) else { continue };
            let id = song.key();
            if missing.contains(&id) {
                self.keep_info(&id, Some(&song));
            }
        }
    }

    /// The platform reported `id` in `state` at its clock's `now`. Returns [`NEW_BATCH`], [`DRAINED`]
    /// and [`MARKS`] flags.
    pub fn followed(&mut self, id: &ItemKey, state: i32, now: i64) -> i32 {
        self.follow(id, state, now, None)
    }

    /// Records a terminal download failure and its cause.
    pub fn failed(&mut self, id: &ItemKey, reason: DownloadFailure, now: i64) {
        self.follow(id, FAILED, now, Some(reason));
    }

    fn follow(&mut self, id: &ItemKey, state: i32, now: i64, reason: Option<DownloadFailure>) -> i32 {
        self.saw(now);
        let was_open = self.batch.open.contains_key(id);
        let mut flags = 0;
        match state {
            QUEUED | DOWNLOADING | RESTARTING | STOPPED => {
                let (label, expected) = self.info(id).map(|i| (i.album.clone(), i.estimate)).unwrap_or_default();
                if self.batch.queued(id, &label, expected) {
                    flags |= NEW_BATCH;
                }
            }
            COMPLETED => {
                // Its size, for estimating the rest.
                if let (true, Some(s)) = (was_open, self.slot_of(id).and_then(|i| self.slots[i].as_ref())) {
                    let size = if s.length > 0 { s.length } else { s.bytes };
                    if size > 0 {
                        self.batch.done_bytes += size;
                        self.batch.done_sized += 1;
                        if s.estimate > 0 {
                            self.sized_actual += size;
                            self.sized_estimate += s.estimate;
                        }
                    }
                }
                self.batch.completed(id)
            }
            FAILED => self.batch.failed(id),
            _ => {}
        }
        let phase = match state {
            DOWNLOADING => Some(Phase::Downloading),
            // Its lyrics are looked up; other needs come later through `plan`.
            COMPLETED => Some(Phase::processing([true, self.analysing.contains(id), false])),
            FAILED => Some(Phase::Failed(reason)),
            _ => None,
        };
        if matches!(state, COMPLETED | FAILED) {
            self.close(id);
        }
        if let Some(p) = phase {
            self.entered(p.pending(), mono_ms());
        }
        let moved = match phase {
            Some(p) => self.mark(id, p, now),
            None => self.unmark(id),
        };
        if moved {
            flags |= MARKS;
            match phase {
                Some(Phase::Downloading) => alog::info(&format!("start {id}: {} downloading at once", self.marks.values().filter(|m| m.0 == Phase::Downloading).count())),
                Some(Phase::Failed(_)) => alog::info(&format!("download failed for {id}")),
                _ => {}
            }
        }
        flags | self.drained_if(was_open)
    }

    /// [`DRAINED`] when the batch's last open song (`was_open`) settled; speed and time left reset then,
    /// as [`Tracker::notice`] no longer updates them.
    fn drained_if(&mut self, was_open: bool) -> i32 {
        if !was_open || !self.batch.open.is_empty() {
            return 0;
        }
        (self.speed_bps, self.eta_s) = (0, -1);
        self.countdown = Countdown::default();
        self.download_countdown = Countdown::default();
        DRAINED
    }

    /// Work arrived; an idle lane starts its idle timer at `now` (monotonic).
    fn entered(&mut self, pending: [bool; 3], now: i64) {
        for (lane, came) in [(0, pending[0]), (1, pending[1])] {
            if came && self.lanes[lane].step.is_none() {
                self.lanes[lane].since = now;
            }
        }
    }

    /// Speed and time left at `now`. While bytes arrive [`Tracker::notice`] computes them; after, this
    /// counts down the remaining processing (speed 0, -1 when nothing is left).
    fn speed_eta_at(&mut self, now: i64) -> (i64, i64) {
        if self.batch.open.is_empty() {
            let after = self.after(0, 0, false);
            let fresh = time_left(Some(0.0), &after);
            // The longest step running could be about to end: the count may go that far below the estimate.
            let running = self.lanes.iter().filter_map(|l| l.step.as_ref().map(|(_, w, _)| after.per[*w as usize])).fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.max(p))));
            self.speed_bps = 0;
            self.eta_s = self.countdown.holding(fresh, running.map(|p| (fresh - p).max(0.0)), now);
        }
        (self.speed_bps, self.eta_s)
    }

    /// The batch speed (bytes a second) and seconds left (-1 unknown), at the extrapolated platform clock.
    pub fn speed_eta(&mut self) -> (i64, i64) {
        match self.platform_now() {
            Some(now) => self.speed_eta_at(now),
            None => (self.speed_bps, self.eta_s),
        }
    }

    /// `id` is being analysed as it downloads, until [`Tracker::analysing_ended`].
    pub fn analysing_began(&mut self, id: &ItemKey) {
        self.analysing.insert(id.clone());
    }

    /// The streaming analysis of `id` ended. If `stored`, the song no longer waits for an analysis;
    /// otherwise it waits for one from disk.
    pub fn analysing_ended(&mut self, id: &ItemKey, stored: bool) {
        self.analysing.remove(id);
        if stored {
            self.work_done_at(id, Work::Analysis, mono_ms());
        }
    }

    /// `id`'s step of `work` starts; its lane is busy and timed until [`Tracker::work_done`].
    pub fn working(&mut self, id: &ItemKey, work: Work) {
        self.working_at(id, work, mono_ms());
    }

    fn working_at(&mut self, id: &ItemKey, work: Work, now: i64) {
        self.lanes[work.lane()] = Lane { step: Some((id.clone(), work, now)), since: now };
    }

    /// Stores the paces when the database is free; a later step stores what this one missed.
    fn keep_paces(&self) {
        let Some(c) = self.db.as_ref().and_then(|d| d.try_lock()) else { return };
        let _ = c.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [PACES_KEY, &paces_text(&self.paces)]);
    }

    /// Seconds to read back `analyses` songs needing the classical analysis (the beat model reading their
    /// ends in the same decode when `beats`) and `beats_only` needing only the model, one at a time at the
    /// learned paces.
    pub fn read_back_s(&self, analyses: u32, beats_only: u32, beats: bool) -> i64 {
        let per = |w: Work| self.paces[w as usize].per_song_s(w);
        let each = per(Work::Analysis) + if beats { per(Work::Beats) } else { 0.0 };
        (analyses as f64 * each + beats_only as f64 * per(Work::Beats)).round() as i64
    }

    /// Whether saved song `id` still waits for `work`.
    pub fn waits(&self, id: &ItemKey, work: Work) -> bool {
        self.marks.get(id).is_some_and(|m| m.0.waits(work))
    }

    /// `work` ended for `id` (succeeded or not); true when its phase changed.
    pub fn work_done(&mut self, id: &ItemKey, work: Work) -> bool {
        self.work_done_at(id, work, mono_ms())
    }

    fn work_done_at(&mut self, id: &ItemKey, work: Work, now: i64) -> bool {
        let lane = &mut self.lanes[work.lane()];
        let timed = match &lane.step {
            Some((s, w, at)) if s == id && *w == work => Some(now - at),
            _ => None,
        };
        if timed.is_some() {
            *lane = Lane { step: None, since: now };
        }
        let Some(&(phase, at)) = self.marks.get(id).filter(|m| m.0.waits(work)) else { return false };
        self.processed += 1;
        // A lyrics lookup ended without a step took 0 ms; an unneeded analysis or model run is not timed.
        if let Some(ms) = timed.or((work == Work::Lyrics).then_some(0)) {
            let pace = &mut self.paces[work as usize];
            pace.took_ms += ms.max(0);
            pace.done += 1;
            self.keep_paces();
        }
        self.mark(id, phase.without(work), at)
    }

    /// Adds `needs` to saved song `id`'s processing. `saved`: Some(from_disk) for a fresh download (teaches
    /// the from-disk share), None for a song reprocessed later.
    pub fn plan(&mut self, id: &ItemKey, needs: Needs, saved: Option<bool>) -> bool {
        self.plan_at(id, needs, saved, mono_ms())
    }

    fn plan_at(&mut self, id: &ItemKey, needs: Needs, saved: Option<bool>, mono: i64) -> bool {
        if let Some(from_disk) = saved {
            self.saved += 1;
            self.from_disk += from_disk as i64;
        }
        if !needs.analysis && !needs.beats {
            return false;
        }
        let (phase, at) = match self.marks.get(id) {
            Some(&(p @ (Phase::Processing(_) | Phase::Done), at)) => (p, at),
            // Downloading or failed: nothing saved yet.
            Some(_) => return false,
            None => (Phase::Done, self.platform_now().unwrap_or(0)),
        };
        let [lyrics, analysing, beats] = phase.pending();
        self.entered([false, true, false], mono);
        self.mark(id, Phase::processing([lyrics, analysing || needs.analysis, beats || needs.beats]), at)
    }

    /// Gives up steps past their [`Work::limit_ms`] and releases songs in a lane idle for
    /// [`LANE_IDLE_MS`], at monotonic `now`. Returns ms until the next deadline, -1 when nothing is
    /// processing.
    fn expire(&mut self, now: i64) -> i64 {
        let mut next: Option<i64> = None;
        for lane in 0..2 {
            let works = Work::ALL.into_iter().filter(|w| w.lane() == lane);
            let waiting: Vec<(ItemKey, Work)> = self.marks.iter().flat_map(|(id, m)| works.clone().filter(|w| m.0.waits(*w)).map(|w| (id.clone(), w))).collect();
            if waiting.is_empty() {
                self.lanes[lane].step = None;
                continue;
            }
            let step = self.lanes[lane].step.clone();
            let limit = step.as_ref().map_or(LANE_IDLE_MS, |s| s.1.limit_ms());
            let deadline = self.lanes[lane].since + limit;
            let wait = if now < deadline {
                deadline - now
            } else {
                match step.filter(|(id, w, _)| self.waits(id, *w)) {
                    Some((id, w, _)) => {
                        alog::info(&format!("{w:?} of {id} took over {} s: given up", limit / 1000));
                        self.work_done_at(&id, w, now);
                        self.lanes[lane].step = Some((id, w, now));
                    }
                    // Idle for its whole spell: the worker is gone; release everything waiting.
                    None => {
                        alog::info(&format!("{} songs left waiting with nothing working on them: let go", waiting.len()));
                        for (id, w) in waiting {
                            if let Some(&(phase, at)) = self.marks.get(&id) {
                                self.mark(&id, phase.without(w), at);
                            }
                        }
                        self.lanes[lane].step = None;
                    }
                }
                self.lanes[lane].since = now;
                limit
            };
            next = Some(next.map_or(wait, |n| n.min(wait)));
        }
        if self.processing() == [0; 3] { -1 } else { next.unwrap_or(0) }
    }

    /// [`Tracker::expire`] at the platform's `now`.
    pub fn expire_at(&mut self, now: i64) -> i64 {
        self.saw(now);
        self.expire(mono_ms())
    }

    /// The pending processing at the platform's `now`; None when there is none.
    pub fn processing_at(&mut self, now: i64) -> Option<Processing> {
        let [lyrics, analysing, beats] = self.processing();
        let waiting = lyrics + analysing + beats;
        if waiting == 0 {
            self.processed = 0;
            return None;
        }
        self.saw(now);
        let (_, eta_s) = self.speed_eta_at(now);
        let permille = (self.processed as i64 * 1000 / (self.processed + waiting) as i64) as i32;
        Some(Processing { lyrics, analysing, beats, eta_s, permille })
    }

    /// The marks changed since the last call, with their phase now.
    pub fn marks_changed(&mut self) -> DownloadMarks {
        let mut m = DownloadMarks { ids: Vec::new(), phases: Vec::new(), failures: Vec::new(), at: Vec::new() };
        for id in self.changed.drain() {
            let (p, at) = self.marks.get(&id).map_or((None, 0), |(p, at)| (Some(*p), *at));
            m.failures.push(p.and_then(Phase::failure));
            m.ids.push(id);
            m.phases.push(p.map(Phase::shown));
            m.at.push(at);
        }
        m
    }

    /// Whether the beat model reads the songs downloading now once saved, for the time left.
    pub fn set_beats_ahead(&mut self, on: bool) {
        self.beats_ahead = on;
    }

    /// An earlier process left `id` failed: marked so, unless this one already marked it. Returns its
    /// progress from the platform's `length` and `bytes`.
    pub fn failed_before(&mut self, id: &ItemKey, length: i64, bytes: i64) -> f32 {
        let estimate = self.info(id).map_or(0, |i| i.estimate);
        if !self.marks.contains_key(id) {
            self.mark(id, Phase::Failed(None), 0);
        }
        fraction(length, bytes, estimate)
    }

    /// `id` left the queue for good. Returns flags as [`Tracker::followed`].
    pub fn removed(&mut self, id: &ItemKey) -> i32 {
        let was_open = self.batch.open.contains_key(id);
        self.batch.removed(id);
        self.info.remove(id);
        self.forget(id) | self.drained_if(was_open)
    }

    /// Forgets `id`'s mark and slot (requeued or cancelled); [`MARKS`] when it had a mark.
    pub fn forget(&mut self, id: &ItemKey) -> i32 {
        self.close(id);
        if self.unmark(id) { MARKS } else { 0 }
    }

    /// Initial progress: 0, or -1 when the size is unknown.
    pub fn start_fraction(&mut self, id: &ItemKey) -> f32 {
        if self.info(id).is_some_and(|i| i.estimate > 0) { 0.0 } else { -1.0 }
    }

    /// A download starts transferring; returns the slot for [`Tracker::note`].
    pub fn open(&mut self, id: &ItemKey, now: i64) -> i32 {
        // A resumed download replaces its old slot.
        self.close(id);
        // After an idle stretch, measure speed from now.
        if self.open_slots().next().is_none() && self.received == self.rate.bytes {
            self.rate.restart(now, self.received);
        }
        let estimate = self.info(id).map_or(0, |i| i.estimate);
        let slot = Slot { id: id.clone(), estimate, length: 0, bytes: 0, started_at: now, gate_value: f32::NAN, gate_at: 0, speed_bytes: 0, speed_at: now, rate: 0.0 };
        match self.slots.iter().position(Option::is_none) {
            Some(i) => {
                self.slots[i] = Some(slot);
                i as i32
            }
            None => {
                self.slots.push(Some(slot));
                self.slots.len() as i32 - 1
            }
        }
    }

    /// A chunk arrived on `slot`: `bytes` so far of `length` (0 unknown). Returns the progress to show, or
    /// NaN when not worth redrawing. Called per chunk: allocates nothing.
    pub fn note(&mut self, slot: i32, length: i64, bytes: i64, now: i64) -> f32 {
        let Some(s) = usize::try_from(slot).ok().and_then(|i| self.slots.get_mut(i)).and_then(Option::as_mut) else { return f32::NAN };
        // A resumed download's first report is its existing bytes, not new ones.
        if s.gate_value.is_nan() && s.bytes == 0 {
            s.speed_bytes = bytes;
        } else if bytes > s.bytes {
            self.received += bytes - s.bytes;
        }
        s.bytes = bytes;
        if length > 0 {
            s.length = length;
        }
        // Per-song rate: samples of at least 0.4 s in a running average.
        let dt = (now - s.speed_at) as f64 / 1000.0;
        if dt >= 0.4 && bytes >= s.speed_bytes {
            let instant = (bytes - s.speed_bytes) as f64 / dt;
            s.rate = if s.rate <= 0.0 { instant } else { s.rate * 0.7 + instant * 0.3 };
            (s.speed_bytes, s.speed_at) = (bytes, now);
        }
        let f = fraction(s.length, bytes, s.estimate);
        if !gate(s.gate_value, s.gate_at, f, now) {
            return f32::NAN;
        }
        (s.gate_value, s.gate_at) = (f, now);
        f
    }

    /// What the batch's `total` songs (`listed` of them known to the platform) still need: the bytes,
    /// each open song's length (else its scaled estimate) minus its bytes, and the average song size for
    /// unsized and unreported songs; the lyrics lookups and beat model runs; whether one is analysed as
    /// it arrives.
    fn to_come(&self, total: i32, listed: i32) -> ToCome {
        let ratio = if self.sized_estimate > 0 { (self.sized_actual as f64 / self.sized_estimate as f64).clamp(0.5, 2.0) } else { 1.0 };
        let batch = &self.batch;
        let open = batch.open.len() as i64;
        // All as expected first, then the few transferring as they are: a library's songs are not walked.
        let (mut expected, mut expected_n) = (batch.expected_bytes, batch.expected_sized);
        let (mut moving, mut moving_left, mut moving_n, mut unsized_had) = (0f64, 0f64, 0i64, 0i64);
        for s in self.open_slots() {
            let Some(&estimate) = batch.open.get(&s.id) else { continue };
            expected -= estimate;
            expected_n -= (estimate > 0) as i64;
            let size = if s.length > 0 { s.length as f64 } else { estimate as f64 * ratio };
            if size > 0.0 {
                moving += size;
                moving_n += 1;
                moving_left += (size - s.bytes as f64).max(0.0);
            } else {
                unsized_had += s.bytes;
            }
        }
        let expected = expected as f64 * ratio;
        let (known_sum, known_n) = (batch.done_bytes as f64 + expected + moving, batch.done_sized + expected_n + moving_n);
        let mut remaining = expected + moving_left;
        let sizeless = open - expected_n - moving_n;
        let (lyrics_to_come, beats_to_come) = (open as i32, if self.beats_ahead { open as i32 } else { 0 });
        let analysing = self.analysing.iter().any(|id| batch.open.contains_key(id));
        let avg = if known_n == 0 { UNKNOWN_SONG_BYTES } else { known_sum / known_n as f64 };
        let unreported = (total - self.batch.finished() - listed).max(0);
        remaining += (sizeless as f64 * avg - unsized_had as f64).max(0.0) + unreported as f64 * avg;
        ToCome { bytes: remaining, lyrics: lyrics_to_come + unreported, beats: beats_to_come, analysing }
    }

    /// Updates the notification facts for `listed` downloads the platform knows (`waiting`: no network).
    /// Called every second; allocates only when the title or album changes.
    pub fn notice(&mut self, listed: i32, waiting: bool, now: i64) -> NoticeChange {
        let total = self.batch.total.max(self.batch.finished() + listed);
        if total == 0 {
            return NoticeChange::BatchOver;
        }
        let (mut in_flight, mut current) = (0f64, None::<usize>);
        for (i, s) in self.slots.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i, s))) {
            in_flight += fraction(s.length, s.bytes, s.estimate).max(0.0) as f64;
            if current.is_none_or(|c| self.slots[c].as_ref().is_some_and(|c| s.started_at < c.started_at)) {
                current = Some(i);
            }
        }
        // Batch speed from all bytes received (not the sum of per-song rates, which dip between songs).
        // Waiting for a network, or idle, is not sampled.
        let idle = waiting || current.is_none() && self.received == self.rate.bytes;
        if idle {
            self.rate.restart(now, self.received);
        } else {
            self.rate.sample(now, self.received);
        }
        let rate = self.rate.rate();
        self.speed_bps = if idle { 0 } else { rate as i64 };
        let permille = (self.batch.fraction(in_flight) * 1000.0) as i32;
        let position = (self.batch.finished() + 1).min(total.max(1));
        let ToCome { bytes: remaining, lyrics, beats, analysing } = self.to_come(total, listed);
        let after = self.after(lyrics, beats, analysing);
        self.saw(now);
        let download_s = if remaining < 1.0 {
            Some(0.0)
        } else {
            (rate > 0.0 && self.rate.settled()).then_some(remaining / rate)
        };
        self.eta_s = self.countdown.next(if waiting { -1.0 } else { time_left(download_s, &after) }, now);
        // The notification says how long the bytes take; the lyrics and analysis after them have their own.
        let download_eta = self.download_countdown.next(if waiting { -1.0 } else { download_s.unwrap_or(-1.0) }, now);
        let song = current.and_then(|i| self.slots[i].as_ref()).and_then(|s| self.info.get(&s.id));
        let (current, artist, cover) = song.map_or(("", "", ""), |i| (i.title.as_str(), i.artist.as_str(), i.cover.as_str()));
        let kind = match (waiting, total) {
            (true, _) => NoticeKind::Waiting,
            (false, 1) if !current.is_empty() => NoticeKind::OneNamed,
            (false, 1) => NoticeKind::One,
            _ => NoticeKind::Many,
        };
        let label = if total != 1 { self.batch.label().unwrap_or("") } else { "" };
        let n = &mut self.notice;
        let facts = (kind, position, total, permille, self.speed_bps, download_eta);
        if (n.kind, n.position, n.total, n.permille, n.speed_bps, n.eta_s) == facts && (n.current.as_str(), n.artist.as_str(), n.cover.as_str(), n.label.as_str()) == (current, artist, cover, label) {
            return NoticeChange::Same;
        }
        // Reuse the kept strings' buffers.
        for (kept, now) in [(&mut n.current, current), (&mut n.artist, artist), (&mut n.cover, cover), (&mut n.label, label)] {
            if kept != now {
                kept.clear();
                kept.push_str(now);
            }
        }
        (n.kind, n.position, n.total, n.permille, n.speed_bps, n.eta_s) = facts;
        NoticeChange::Changed
    }

    /// The notification facts as [`Tracker::notice`] last computed them.
    pub fn notice_facts(&self) -> &Notice {
        &self.notice
    }

    /// A batch's bytes arrive: some song of it is still open.
    pub fn fetching(&self) -> bool {
        !self.batch.open.is_empty()
    }

    /// [`Tracker::processing_at`] the platform's clock now; None before it has one.
    pub fn processing_now(&mut self) -> Option<Processing> {
        let now = self.platform_now()?;
        self.processing_at(now)
    }

    /// What the downloads are doing at the platform's `now` (`waiting` for a network):
    /// the batch's bytes while any song of it is open, then the work on the saved songs; None once all is done.
    /// While the batch waits, the work on the songs already saved comes first.
    pub fn progress(&mut self, waiting: bool, now: i64) -> Option<Progress> {
        if !self.batch.open.is_empty() && !(waiting && self.processing() != [0; 3]) {
            // The engine reports every queued song. Unfinished rows on disk also include past failures.
            self.notice(self.batch.open.len() as i32, waiting, now);
            self.fetched = true;
            return Some(Progress::Fetching(self.notice.clone()));
        }
        let Some(work) = self.processing_at(now) else {
            self.fetched = false;
            return None;
        };
        Some(Progress::Processing { work, after_fetching: self.fetched })
    }

    /// How the batch's downloads went; None when nothing finished.
    pub fn summary(&self) -> Option<Summary> {
        let (done, failed) = (self.batch.done, self.batch.failed);
        if done == 0 && failed == 0 {
            return None;
        }
        let album = self.batch.label().filter(|_| done > 1 && failed == 0);
        let title = match (failed > 0, album) {
            (true, _) => SummaryTitle::Failed,
            (false, Some(_)) => SummaryTitle::Album,
            (false, None) => SummaryTitle::Downloaded,
        };
        let text = match (failed > 0, done > 0) {
            (true, true) => SummaryText::SomeFailed,
            (true, false) => SummaryText::TryAgain,
            (false, _) => SummaryText::None,
        };
        Some(Summary { title, text, done, failed, label: album.unwrap_or("").to_string() })
    }

    /// A downloads screen row: the song's artist (empty when unknown; never blocks on the database) and
    /// its facts while running.
    pub fn row(&mut self, id: &ItemKey) -> (&str, Option<RowFacts>) {
        let facts = row_facts(&self.slots, id);
        (self.info(id).map_or("", |i| i.artist.as_str()), facts)
    }

    /// The downloads screen's lists: `pending` (newest first) split into active, queued and failed in queue
    /// order (oldest first), and this session's finished songs newest first, found in `pending` or `done`
    /// so a just-finished song shows before the index catches up. Each song is listed once, by its key, in
    /// the first list that has it: one saved as `pending` was read may be in `done` too.
    /// How many of `waiting` downloads not finished are still to come, and how many failed, `held` telling a
    /// marked song's row: only the marks are gone through, however many wait.
    pub fn queue_counts(&self, waiting: u32, held: impl Fn(&ItemKey) -> HeldState) -> DownloadQueueCounts {
        let (mut left, mut failed) = (waiting, 0);
        for (id, (phase, _)) in &self.marks {
            match (phase, held(id)) {
                (Phase::Failed(_), HeldState::Pending) => (left, failed) = (left.saturating_sub(1), failed + 1),
                (Phase::Done, HeldState::Pending) => left = left.saturating_sub(1),
                // Saved, and still worked on.
                (Phase::Processing(_), HeldState::Done) => left += 1,
                _ => {}
            }
        }
        DownloadQueueCounts { waiting: left, failed }
    }

    /// Whether each of `ids`, a download not finished, is still to come: not failed.
    pub fn still_to_come(&self, id: &ItemKey) -> bool {
        !matches!(self.marks.get(id), Some((Phase::Failed(_) | Phase::Done, _)))
    }

    pub fn sections<T: Clone>(&self, pending: &[T], done: &[T], id: impl Fn(&T) -> ItemKey) -> [Vec<T>; 4] {
        sections(pending, done, &self.marks, id)
    }
}

fn row_facts(slots: &[Option<Slot>], id: &ItemKey) -> Option<RowFacts> {
    let s = slots.iter().flatten().find(|s| s.id == *id)?;
    let f = fraction(s.length, s.bytes, s.estimate);
    let total = if s.length > 0 { s.length } else { s.estimate };
    let speed = s.rate as i64;
    let eta = if speed > 0 && total > s.bytes { (total - s.bytes) / speed } else { -1 };
    Some(RowFacts { percent: if f >= 0.0 { (f * 100.0).round() as i32 } else { -1 }, speed_bps: speed, eta_s: eta })
}

fn sections<T: Clone>(pending: &[T], done: &[T], marks: &HashMap<ItemKey, (Phase, i64)>, id: impl Fn(&T) -> ItemKey) -> [Vec<T>; 4] {
    let phase = |song: &T| marks.get(&id(song)).copied();
    // Saved songs still processing come first.
    let mut active: Vec<T> = done.iter().filter(|s| matches!(phase(s), Some((Phase::Processing(_), _)))).cloned().collect();
    let (mut queued, mut failed) = (Vec::new(), Vec::new());
    for song in pending.iter().rev() {
        match phase(song).map(|m| m.0) {
            Some(Phase::Downloading | Phase::Processing(_)) => active.push(song.clone()),
            Some(Phase::Failed(_)) => failed.push(song.clone()),
            Some(Phase::Done) => {}
            None => queued.push(song.clone()),
        }
    }
    let mut finished: Vec<(i64, &T)> = pending.iter().chain(done).filter_map(|s| phase(s).filter(|m| m.0 == Phase::Done).map(|m| (m.1, s))).collect();
    finished.sort_by_key(|f| std::cmp::Reverse(f.0));
    let finished = finished.into_iter().map(|(_, s)| s.clone()).collect();
    let mut seen = HashSet::new();
    [active, queued, failed, finished].map(|list| list.into_iter().filter(|s| seen.insert(id(s))).collect())
}

/// How a download's file is named in the platform's store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    /// By its song's id alone, as each view named its own songs' downloads up to 1.2.
    Song,
    /// By its song's id and the profile whose rows hold it ([`download_name`]): one name, whichever
    /// profile or group plays it.
    Owner,
}

impl Named {
    /// What the `named` column holds for it.
    pub fn stored(self) -> i64 {
        self as i64
    }

    /// What the `named` column holds; None for a row from before the column, not yet settled
    /// ([`Held::settle`]).
    pub fn of_stored(stored: Option<i64>) -> Option<Named> {
        stored.map(|n| if n == 0 { Named::Song } else { Named::Owner })
    }
}

/// The name of the download of song `id` in profile `owner`'s rows, whose `named` column holds `stored`.
pub fn stored_name(id: &str, owner: &str, stored: Option<i64>) -> String {
    match Named::of_stored(stored) {
        Some(Named::Owner) => download_name(id, owner),
        Some(Named::Song) | None => id.to_string(),
    }
}

/// The name of song `id`'s download in the rows of profile `owner`, where it is [`Named::Owner`]: the
/// song's key as a group has it ([`ItemKey::text`]), so what a group saved before keeps its name.
pub fn download_name(id: &str, owner: &str) -> String {
    ItemKey { source: Some(owner.to_string()), id: id.to_string() }.text().into_owned()
}

/// The profile whose rows hold the download saved as `name` ([`download_name`]): its requests go through
/// that profile's connections alone. None for a name from before 1.3, a song's id, which names no profile.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn download_owner(name: &str) -> Option<String> {
    ItemKey::from_text(name).source
}

/// Files to remove or mark for deletion before forgetting this profile's rows.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_download_names(db_path: &str, server: &str) -> nori_model::Result<Vec<String>> {
    Ok(profile_files(&nori_db::open(db_path, server)?, server)?)
}

/// Forget the removed profile once its files have been accounted for.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_forget(db_path: &str, server: &str) -> nori_model::Result<()> {
    Ok(nori_db::forget_server(&nori_db::open(db_path, server)?, server)?)
}

/// The names of profile `server`'s downloads that no other profile's row names. A row from before 1.3 whose
/// name is not settled may be saved under either name ([`Held::unsettled`]); a song's id alone is another
/// profile's too where one of its rows has that id and is named by it, or not settled.
fn profile_files(c: &Connection, server: &str) -> rusqlite::Result<Vec<String>> {
    let mut st = c.prepare(
        "SELECT id, named, EXISTS(SELECT 1 FROM downloads o WHERE o.server<>d.server AND o.id=d.id AND coalesce(o.named, 0)=0)
         FROM downloads d WHERE server=?1",
    )?;
    let rows = st.query_map([server], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, bool>(2)?)))?;
    let mut names = Vec::new();
    for (id, named, shared) in nori_db::decoded(rows, "downloads")? {
        let named = Named::of_stored(named);
        if named != Some(Named::Song) {
            names.push(download_name(&id, server));
        }
        if named != Some(Named::Owner) && !shared {
            names.push(id);
        }
    }
    Ok(names)
}

/// A name a download from before 1.3 may be saved under, asked of the platform's store: `whole`, a
/// finished file (the row says it finished), else a part, its own bytes so far. Another account's finished
/// file of the same name is no waiting download's part.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SavedName {
    pub name: String,
    pub whole: bool,
}

/// What is known about a finished download's quality, for deciding whether an online stream at a
/// higher setting should replace it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DownloadQuality {
    /// No recorded download setting and not yet probed: keep using the download.
    #[default]
    Unknown,
    /// The server's original file (downloaded at Original, lossless, or untouched by transcoding).
    Original,
    /// A lossy transcode. When `exact` is true, `bit_rate` and `format` are the requested download
    /// setting (`dl_quality`); when false, they come from probing a legacy file (`size` in bytes).
    Transcoded { bit_rate: u32, format: String, exact: bool, size: u64 },
}

impl DownloadQuality {
    /// Parses a stored `dl_quality` string (`"0:"` or `"<kbps>:<format>"`).
    pub fn from_stored(s: &str) -> Option<Self> {
        let (kbps, fmt) = s.split_once(':')?;
        let bit_rate = kbps.parse::<u32>().ok()?;
        if bit_rate == 0 {
            Some(Self::Original)
        } else {
            Some(Self::Transcoded { bit_rate, format: fmt.to_string(), exact: true, size: 0 })
        }
    }

    /// Formats a requested quality (`bit_rate` 0 means original) for `downloads.dl_quality`.
    pub fn format_stored(bit_rate: u32, format: &str) -> String {
        if bit_rate == 0 {
            "0:".into()
        } else {
            format!("{bit_rate}:{format}")
        }
    }

    /// Reconstructs quality from a `downloads` row's columns.
    pub fn from_row(dl_quality: Option<&str>, probed: bool, suffix: &str, bit_rate: u32, size: u64) -> Self {
        if let Some(q) = dl_quality.and_then(Self::from_stored) {
            return q;
        }
        if !probed {
            return Self::Unknown;
        }
        if nori_model::is_lossless(suffix) {
            return Self::Original;
        }
        if bit_rate > 0 {
            return Self::Transcoded { bit_rate, format: suffix.to_string(), exact: false, size };
        }
        Self::Unknown
    }
}

/// One row of the downloads table.
#[derive(Debug, Clone)]
struct Row {
    done: bool,
    /// None: a row from before 1.3 whose name is not settled yet; its file is looked for as [`Named::Song`].
    named: Option<Named>,
    /// Whether the saved file's actual quality has been probed and stored on the row.
    probed: bool,
    /// The quality kept on disk.
    quality: RowQuality,
}

/// A [`DownloadQuality`] as the table holds one for every download: most are the original, which has
/// nothing more to it.
#[derive(Debug, Clone)]
enum RowQuality {
    Unknown,
    Original,
    Transcoded(Box<DownloadQuality>),
}

impl From<DownloadQuality> for RowQuality {
    fn from(q: DownloadQuality) -> Self {
        match q {
            DownloadQuality::Unknown => Self::Unknown,
            DownloadQuality::Original => Self::Original,
            q => Self::Transcoded(Box::new(q)),
        }
    }
}

impl RowQuality {
    fn whole(&self) -> DownloadQuality {
        match self {
            Self::Unknown => DownloadQuality::Unknown,
            Self::Original => DownloadQuality::Original,
            Self::Transcoded(q) => DownloadQuality::clone(q),
        }
    }
}

/// In-memory mirror of the downloads table (id -> finished, and how its file is named), so rows and
/// tracks are answered without the database. Every table write updates it.
#[derive(Debug, Default)]
pub struct Held {
    /// The id the profile's own rows are kept under.
    own: String,
    /// The profile's other sources, in order.
    sources: Vec<String>,
    ids: HashMap<ItemKey, Row>,
    done: u32,
    /// Bumped on every change, so the platform sees changed counts.
    version: u64,
}

/// A song's state in the downloads table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldState {
    Absent,
    /// Queued or failed.
    Pending,
    Done,
}

impl HeldState {
    /// The code Kotlin's `DownloadsJni` reads.
    pub fn code(self) -> i32 {
        self as i32
    }
}

/// Downloaded and pending counts, with the version they were read at.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadCounts {
    pub done: u32,
    pub pending: u32,
    pub version: u64,
}

impl Held {
    /// The own rows of the profile whose rows are kept under `own`; each of its other sources' come as
    /// it is added ([`Held::read`]).
    fn load(c: &Connection, own: &str) -> nori_model::Result<Held> {
        let mut held = Held { own: own.to_string(), ..Held::default() };
        held.read(c, None)?;
        Ok(held)
    }

    /// Takes in the rows of `source` (None: the profile's own), each keyed as the profile keys it. A row
    /// whose values are not its columns' kinds (a damaged file SQLite still reads) is left out.
    fn read(&mut self, c: &Connection, source: Option<&str>) -> nori_model::Result<()> {
        let mut st = c.prepare("SELECT id, done, named, probed, dl_quality, suffix, bit_rate, size FROM downloads WHERE server=coalesce(?1, sid())")?;
        let rows = st.query_map([source], |r| {
            let probed = r.get::<_, Option<bool>>(3)?.unwrap_or(false);
            let dl_quality: Option<String> = r.get(4)?;
            let suffix = r.get::<_, Option<String>>(5)?.unwrap_or_default();
            let bit_rate = r.get::<_, Option<u32>>(6)?.unwrap_or(0);
            let size = r.get::<_, Option<i64>>(7)?.unwrap_or(0).max(0) as u64;
            let quality = DownloadQuality::from_row(dl_quality.as_deref(), probed, &suffix, bit_rate, size);
            Ok((
                ItemKey { source: source.map(str::to_string), id: r.get(0)? },
                Row { done: r.get(1)?, named: Named::of_stored(r.get(2)?), probed, quality: quality.into() },
            ))
        })?;
        for (id, row) in nori_db::decoded(rows, "downloads")? {
            let done = row.done;
            if self.ids.insert(id, row).is_none() {
                self.done += done as u32;
            }
        }
        self.sources.extend(source.map(str::to_string));
        self.version += 1;
        Ok(())
    }

    pub fn state(&self, id: &ItemKey) -> HeldState {
        self.ids.get(id).map_or(HeldState::Absent, |r| if r.done { HeldState::Done } else { HeldState::Pending })
    }

    pub fn counts(&self) -> DownloadCounts {
        DownloadCounts { done: self.done, pending: self.ids.len() as u32 - self.done, version: self.version }
    }

    pub fn queued(&mut self, id: &ItemKey) {
        self.queued_with_quality(id, DownloadQuality::Unknown);
    }

    pub fn queued_with_quality(&mut self, id: &ItemKey, quality: DownloadQuality) {
        if !self.ids.contains_key(id) {
            self.ids.insert(id.clone(), Row { done: false, named: Some(Named::Owner), probed: false, quality: quality.into() });
            self.version += 1;
        }
    }

    /// Quality of finished download `id`; [`DownloadQuality::Unknown`] when absent or not finished.
    pub fn quality(&self, id: &ItemKey) -> DownloadQuality {
        self.ids.get(id).filter(|r| r.done).map_or(DownloadQuality::Unknown, |r| r.quality.whole())
    }

    /// Updates `id`'s recorded download quality in memory.
    pub fn set_quality(&mut self, id: &ItemKey, quality: DownloadQuality) {
        if let Some(r) = self.ids.get_mut(id) {
            r.quality = quality.into();
        }
    }

    pub fn finished(&mut self, id: &ItemKey) {
        if let Some(r) = self.ids.get_mut(id).filter(|r| !r.done) {
            r.done = true;
            self.done += 1;
            self.version += 1;
        }
    }

    pub fn removed(&mut self, id: &ItemKey) {
        if let Some(r) = self.ids.remove(id) {
            self.done -= r.done as u32;
            self.version += 1;
        }
    }

    /// Whether `id` is a finished download whose file quality has not been probed yet.
    pub fn needs_probe(&self, id: &ItemKey) -> bool {
        self.ids.get(id).is_some_and(|r| r.done && !r.probed)
    }

    /// Whether `id` is a finished download whose actual file quality has been probed.
    pub fn is_probed(&self, id: &ItemKey) -> bool {
        self.ids.get(id).is_some_and(|r| r.done && r.probed)
    }

    /// Marks `id`'s download row as having its actual file quality recorded, updating its quality if given.
    pub fn probed(&mut self, id: &ItemKey) {
        self.probed_with_quality(id, None);
    }

    pub fn probed_with_quality(&mut self, id: &ItemKey, quality: Option<DownloadQuality>) {
        if let Some(r) = self.ids.get_mut(id) {
            r.probed = true;
            if let Some(q) = quality {
                r.quality = q.into();
            }
        }
    }

    /// The profile whose rows hold `id`'s download.
    fn owner<'a>(&'a self, id: &'a ItemKey) -> &'a str {
        id.source.as_deref().unwrap_or(&self.own)
    }

    /// The name `id`'s download is saved under in the platform's store, the same from the profile that
    /// holds it and from every group it is a member of. A song not in the table is named as a new
    /// download is.
    pub fn name(&self, id: &ItemKey) -> String {
        match self.ids.get(id).map(|r| r.named) {
            Some(Some(Named::Song) | None) => id.id.clone(),
            Some(Some(Named::Owner)) | None => download_name(&id.id, self.owner(id)),
        }
    }

    /// The song whose download is saved as `name`, as this profile keys it; None for another profile's.
    /// A name without a row here is read as a new download's would be.
    pub fn of_name(&self, name: &str) -> Option<ItemKey> {
        let named = ItemKey::from_text(name);
        let Some(owner) = &named.source else {
            let by_song = |key: &ItemKey| self.ids.get(key).is_some_and(|r| r.named != Some(Named::Owner));
            let held = std::iter::once(None).chain(self.sources.iter().cloned().map(Some)).map(|source| ItemKey { source, id: named.id.clone() }).find(by_song);
            // A bare id in the platform's queue may be another profile's old download.
            // Only fall back to our own song if it has no row specifying a different name.
            return held.or_else(|| (!self.ids.contains_key(&named)).then_some(named));
        };
        let key = match owner == &self.own {
            true => ItemKey::own(named.id),
            false => self.sources.contains(owner).then_some(named)?,
        };
        self.ids.get(&key).is_none_or(|r| r.named == Some(Named::Owner)).then_some(key)
    }

    /// The names the downloads from before 1.3 whose names are not settled may be saved under, for the
    /// platform to say which its store holds ([`Held::settled`]): the name a group gave it and its song's
    /// id, whole for a finished one.
    pub fn unsettled(&self) -> Vec<SavedName> {
        let rows = self.ids.iter().filter(|(_, r)| r.named.is_none());
        let mut asked: Vec<SavedName> = rows.flat_map(|(id, r)| [download_name(&id.id, self.owner(id)), id.id.clone()].map(|name| SavedName { name, whole: r.done })).collect();
        asked.sort();
        asked.dedup();
        asked
    }

    /// How the downloads from before 1.3 are named, by the names of [`Held::unsettled`] the store holds
    /// (`present`): by song and owner where that name is there, else by its song where that one is, as the
    /// profile that held it saved it. A finished one with neither whole is left as it is (None), found by its
    /// song until one is; one still waiting with no part saved is named as a new download. Each row not settled.
    pub fn settled(&self, present: &HashSet<SavedName>) -> Vec<(ItemKey, Option<Named>)> {
        let rows = self.ids.iter().filter(|(_, r)| r.named.is_none());
        rows.map(|(id, r)| {
            let has = |name: String| present.contains(&SavedName { name, whole: r.done });
            let named = if has(download_name(&id.id, self.owner(id))) {
                Some(Named::Owner)
            } else if has(id.id.clone()) {
                Some(Named::Song)
            } else if r.done {
                None
            } else {
                Some(Named::Owner)
            };
            (id.clone(), named)
        })
        .collect()
    }

    /// `id`'s download is named `named` from now on, as its row says.
    pub fn settle(&mut self, id: &ItemKey, named: Named) {
        if let Some(r) = self.ids.get_mut(id) {
            r.named = Some(named);
        }
    }
}

/// One core's downloads: its table's mirror and the tracker of what the platform reports.
#[derive(Debug)]
pub struct Downloads {
    tracker: Mutex<Tracker>,
    held: Mutex<Held>,
}

impl Downloads {
    /// The downloads of the profile whose rows `db` keeps under `own`.
    pub fn load(db: &Arc<Mutex<Connection>>, own: &str) -> nori_model::Result<Downloads> {
        let c = db.lock();
        let held = Held::load(&c, own)?;
        let paces: Option<String> = c.query_row("SELECT value FROM app_kv WHERE key=?1", [PACES_KEY], |r| r.get(0)).optional()?;
        let paces = paces.map_or([Pace::default(); 3], |t| paces_from(&t));
        let tracker = Tracker { db: Some(db.clone()), paces, ..Tracker::default() };
        Ok(Downloads { tracker: Mutex::new(tracker), held: Mutex::new(held) })
    }

    /// The profile reads other source `source`'s rows from now on, on `c`: its downloads are the
    /// profile's too.
    pub fn source_added(&self, c: &Connection, source: &str) -> nori_model::Result<()> {
        self.held.lock().read(c, Some(source))
    }

    /// The platform let these downloads go and follows another core's from now on: whoever waits for
    /// their marks to move ([`Downloads::marks_moved`]) waits no longer.
    pub fn let_go(&self) {
        self.with(|t| {
            t.let_go = true;
            t.wake = true;
        });
    }

    /// Runs `f` on the tracker, then wakes mark waiters after the lock is released.
    pub fn with<R>(&self, f: impl FnOnce(&mut Tracker) -> R) -> R {
        let mut t = self.tracker.lock();
        let r = f(&mut t);
        let wakers = if std::mem::take(&mut t.wake) { std::mem::take(&mut t.wakers) } else { Vec::new() };
        drop(t);
        wakers.into_iter().for_each(Waker::wake);
        r
    }

    pub fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock()
    }

    /// Resolves once a mark changed since the last [`Tracker::marks_changed`], or these downloads were
    /// let go.
    pub async fn marks_moved(&self) {
        std::future::poll_fn(|cx| self.poll_moved(cx)).await
    }

    fn poll_moved(&self, cx: &mut std::task::Context) -> Poll<()> {
        let mut t = self.tracker.lock();
        if t.changed.is_empty() && !t.let_go {
            t.wakers.push(cx.waker().clone());
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

/// The result of queueing songs: `fresh` were added in order; `again` were already queued but unfinished
/// and are requested again. Finished songs are skipped.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadQueued {
    pub fresh: Vec<ItemKey>,
    pub again: Vec<ItemKey>,
}

/// A download in the platform's queue: media3 state, length (-1 unknown) and bytes.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadKnown {
    pub id: ItemKey,
    pub state: i32,
    pub length: i64,
    pub bytes: i64,
}

/// A download an earlier process left failed, with its progress.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadFailed {
    pub id: ItemKey,
    pub progress: f32,
}

/// An earlier process's unfinished downloads, sorted out (see `Core::download_recover`).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadRecovery {
    /// Never reached the platform's queue: request again.
    pub lost: Vec<ItemKey>,
    /// Failed there: marked failed here.
    pub failed: Vec<DownloadFailed>,
    /// Finished there but not recorded here: recorded now (their streamed copies can go).
    pub finished: Vec<ItemKey>,
    /// Some are queued or interrupted: the platform's queue must be started.
    pub unfinished: bool,
}

/// The downloads screen's lists, in queue order, each the first of its songs ([`SHOWN`], [`SHOWN_DONE`])
/// and how many more it has: a big batch shows the head of its queue, not a thousand rows.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadSections {
    pub active: Vec<Song>,
    /// The first `saved` of `active` are downloaded already, their lyrics or analysis still to come:
    /// nothing of them is left to stop.
    pub saved: u32,
    pub queued: Vec<Song>,
    pub queued_more: u32,
    pub failed: Vec<Song>,
    pub failed_more: u32,
    /// This session's finished songs, newest first.
    pub finished: Vec<Song>,
    pub finished_more: u32,
}

/// How many waiting or failed songs the downloads screen lists.
pub const SHOWN: usize = 20;
/// How many of this session's finished songs it lists.
pub const SHOWN_DONE: usize = 10;

impl DownloadSections {
    /// The screen's sections of `lists` (downloading, waiting, failed, finished), each cut to what it shows
    /// and those songs alone read by `song`; `saved` is the caller's to count.
    pub fn shown<E>([active, queued, failed, finished]: [Vec<ItemKey>; 4], mut song: impl FnMut(&ItemKey) -> Result<Option<Song>, E>) -> Result<DownloadSections, E> {
        let mut cut = |ids: Vec<ItemKey>, n: usize| {
            let songs = ids.iter().take(n).filter_map(|id| song(id).transpose()).collect::<Result<Vec<Song>, E>>()?;
            Ok((songs, ids.len().saturating_sub(n) as u32))
        };
        let (active, _) = cut(active, usize::MAX)?;
        let ((queued, queued_more), (failed, failed_more), (finished, finished_more)) = (cut(queued, SHOWN)?, cut(failed, SHOWN)?, cut(finished, SHOWN_DONE)?);
        Ok(DownloadSections { active, saved: 0, queued, queued_more, failed, failed_more, finished, finished_more })
    }

    /// This session's finished songs, listed or not.
    pub fn finished_count(&self) -> usize {
        self.finished.len() + self.finished_more as usize
    }

    /// The songs downloading, waiting or failed, listed or not: what Stop all stops.
    pub fn unfinished(&self) -> u32 {
        (self.active.len() + self.queued.len() + self.failed.len()) as u32 + self.queued_more + self.failed_more
    }
}

/// [`DownloadSections::unfinished`], for a client holding the record.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn downloads_unfinished(sections: DownloadSections) -> u32 {
    sections.unfinished()
}

/// More songs than this ask before they download ([`download_ask`]).
const ASK_SONGS: u32 = 200;
/// More bytes than this (5 GB) ask before they download.
const ASK_BYTES: u64 = 5_000_000_000;

/// What downloading some songs asks first: how many aren't downloaded yet, about how many bytes they take,
/// the room left where they go (None: unknown), and whether they fit in it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadAsk {
    pub songs: u32,
    pub bytes: u64,
    pub free_bytes: Option<u64>,
    pub fits: bool,
}

/// The ask before downloading `songs` new songs of about `bytes` with `free_bytes` left; None when they
/// are few and small enough to start at once.
pub fn download_ask(songs: u32, bytes: u64, free_bytes: Option<u64>) -> Option<DownloadAsk> {
    let fits = free_bytes.is_none_or(|free| bytes <= free);
    (songs > ASK_SONGS || bytes > ASK_BYTES || !fits).then_some(DownloadAsk { songs, bytes, free_bytes, fits })
}

/// The sizes of [`DownloadSections`]' queue: downloading or queued, and failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadQueueCounts {
    pub waiting: u32,
    pub failed: u32,
}

/// Queues the new `songs` behind everything queued, to be saved at `quality` (as stored); unfinished ones already queued are returned as
/// `again`, finished ones skipped.
pub fn queue_rows(c: &mut Connection, songs: impl IntoIterator<Item = Song>, quality: Option<&str>) -> nori_model::Result<DownloadQueued> {
    let tx = c.transaction()?;
    let out = queue_rows_in(&tx, songs, quality)?;
    tx.commit()?;
    Ok(out)
}

/// [`queue_rows`] in the transaction that also saves the library membership.
pub fn queue_rows_in(tx: &rusqlite::Transaction<'_>, songs: impl IntoIterator<Item = Song>, quality: Option<&str>) -> nori_model::Result<DownloadQueued> {
    let mut out = DownloadQueued::default();
    {
        // The queue is ordered by `ts`; counting on from the newest keeps order even if the clock goes back.
        let newest: i64 = tx.query_row(concat!("SELECT coalesce(max(ts), 0) FROM downloads WHERE server ", nori_db::in_profile!(), ""), [], |r| r.get(0))?;
        let mut ts = newest.max(nori_db::now_ms());
        let mut done = tx.prepare_cached(concat!("SELECT done FROM downloads WHERE ", nori_db::of_key!()))?;
        let mut add = tx.prepare_cached(&nori_db::items::add_download_sql())?;
        let mut forget = tx.prepare_cached("DELETE FROM kept_brought WHERE server=coalesce(?1, sid()) AND song=?2")?;
        let mut seen = HashSet::new();
        for song in songs.into_iter().filter(|s| seen.insert(s.key())) {
            let key = song.key();
            match done.query_row(nori_db::key_params(&key), |r| r.get::<_, bool>(0)).optional()? {
                None => {
                    // A new copy cannot inherit a pending removal from an interrupted playlist sync.
                    // Keeping a playlist records ownership of its fresh downloads after queueing.
                    forget.execute(nori_db::key_params(&key))?;
                    ts += 1;
                    add.execute(rusqlite::params_from_iter(nori_db::items::download_params(&song, ts, quality)))?;
                    out.fresh.push(key);
                }
                Some(false) => out.again.push(key),
                Some(true) => {}
            }
        }
    }
    Ok(out)
}

/// Sorts `pending` by the platform queue's states; failed ones are returned with length and bytes.
pub fn recovery(pending: &[ItemKey], known: &[DownloadKnown]) -> (DownloadRecovery, Vec<(ItemKey, i64, i64)>) {
    let by_id: HashMap<&ItemKey, &DownloadKnown> = known.iter().map(|k| (&k.id, k)).collect();
    let mut r = DownloadRecovery::default();
    let mut failed = Vec::new();
    for id in pending {
        match by_id.get(id) {
            None => r.lost.push(id.clone()),
            Some(k) => match k.state {
                REMOVING => r.lost.push(id.clone()),
                COMPLETED => r.finished.push(id.clone()),
                FAILED => failed.push((id.clone(), k.length, k.bytes)),
                _ => r.unfinished = true,
            },
        }
    }
    (r, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_pending_downloads_preserves_sources_marks_and_estimates() {
        let db = Arc::new(Mutex::new(nori_db::open("", "p").unwrap()));
        nori_db::source_read(&db.lock(), "s", true).unwrap();
        let own = Song { id: "same".into(), album: "Own".into(), duration: 100, size: 4000, ..Song::default() };
        let member = Song { source: Some("s".into()), album: "Member".into(), cover_art: Some("art".into()), ..own.clone() };
        let busy = Song { id: "busy".into(), ..own.clone() };
        let ids = queue_rows(&mut db.lock(), [own.clone(), member.clone(), busy.clone()], None).unwrap().fresh;
        let running = busy.key();
        let mut t = Tracker { db: Some(db.clone()), ..Tracker::default() };
        t.follow_pending(&ids, |id| *id != running, 1);
        assert_eq!(t.batch.total, 2);
        assert_eq!(t.batch.expected_bytes, 8000);
        assert_eq!(t.batch.labels[&own.key()], "Own");
        assert_eq!(t.batch.labels[&member.key()], "Member");
        assert_eq!(t.info[&member.key()].cover, ItemKey { source: Some("s".into()), id: "art".into() }.text());
        assert!(!t.info.contains_key(&busy.key()));

        t.followed(&own.key(), DOWNLOADING, 2);
        t.follow_pending(&ids, |id| *id != running, 3);
        assert!(!t.marks.contains_key(&own.key()));
        t.followed(&member.key(), FAILED, 4);
        t.follow_quality(192);
        t.follow_pending(&ids, |id| *id != running, 5);
        assert_eq!((t.batch.total, t.batch.failed), (2, 0));
        assert_eq!(t.batch.expected_bytes, 4_800_000, "two 100-second songs at 192 kbps");
    }

    #[test]
    fn rate_gate() {
        let (mut last, mut at) = (f32::NAN, 0i64);
        let mut offer = |f: f32, now: i64| {
            let pass = gate(last, at, f, now);
            if pass {
                (last, at) = (f, now);
            }
            pass
        };
        assert!(offer(0.0, 1_000), "the first figure always shows");
        assert!(!offer(0.05, 1_100), "too soon");
        assert!(offer(0.05, 1_250));
        assert!(!offer(0.055, 1_600), "under a percent");
        assert!(offer(0.07, 1_600));
        let passed = (0..2_000).filter(|&t| offer(0.07 + t as f32 * 0.0004, 2_000 + t as i64)).count();
        assert_eq!(passed, 8, "one update per quarter second while the download advances");

        // Gate passes finish and unknown.
        assert!(gate(0.995, 0, 1.0, 10), "the finish is not held back by the interval");
        assert!(!gate(1.0, 10, 1.0, 1_000), "and only once");
        assert!(gate(f32::NAN, 0, -1.0, 0));
        assert!(!gate(-1.0, 0, -1.0, 5_000), "still unknown: nothing to redraw");
        assert!(gate(-1.0, 5_000, 0.2, 5_001), "the size arriving shows at once");
        assert!(gate(0.2, 5_001, -1.0, 5_002));
    }

    #[test]
    fn sizes() {
        assert_eq!(fraction(200, 100, 999), 0.5);
        assert_eq!(fraction(-1, 100, 400), 0.25);
        assert!(fraction(-1, 900, 400) < 1.0, "an estimate that is too low never reads as finished");
        assert_eq!(fraction(-1, 100, 0), -1.0);
        assert_eq!(expected_bytes(9_000_000, 240, 0), 9_000_000);
        assert_eq!(expected_bytes(9_000_000, 240, 192), 5_760_000);
        assert_eq!(expected_bytes(9_000_000, 0, 192), 9_000_000);

        // Unstarted songs are sized by finished ones: estimates scaled by actual/estimate, else the average.
        let mut t = tracker(&["ext-w-a", "ext-w-b"], 4_000_000);
        t.info.insert(ItemKey::own("ext-w-c"), Info::default());
        for id in ["ext-w-a", "ext-w-b", "ext-w-c"] {
            t.followed(&ItemKey::own(id), QUEUED, 0);
        }
        t.followed(&ItemKey::own("ext-w-a"), DOWNLOADING, 0);
        let a = t.open(&ItemKey::own("ext-w-a"), 0);
        t.note(a, 5_000_000, 0, 0);
        t.note(a, 5_000_000, 5_000_000, 10_000);
        t.followed(&ItemKey::own("ext-w-a"), COMPLETED, 10_000);
        // b was estimated at 4 MB, and a, estimated the same, weighed 5; c has no estimate: the average.
        assert_eq!(t.to_come(3, 2).bytes as i64, 5_000_000 + 5_000_000);

        // Batch counts.
        let mut b = Batch::default();
        assert!(b.queued(&ItemKey::own("a"), "Blue", 0), "the first song starts a batch");
        assert!(!b.queued(&ItemKey::own("a"), "Blue", 0), "counted once");
        for id in ["b", "c", "d"] {
            b.queued(&ItemKey::own(id), "Blue", 0);
        }
        assert_eq!(b.label(), Some("Blue"));
        b.completed(&ItemKey::own("a"));
        assert!((b.fraction(0.5) - 0.375).abs() < 1e-6);
        b.failed(&ItemKey::own("b"));
        assert!((b.fraction(1.0) - 0.75).abs() < 1e-6);
        b.queued(&ItemKey::own("b"), "Blue", 0);
        assert_eq!((b.total, b.done, b.failed), (4, 1, 0), "a retry is the same song");
        b.failed(&ItemKey::own("b"));
        b.removed(&ItemKey::own("b"));
        b.removed(&ItemKey::own("c"));
        b.removed(&ItemKey::own("x"));
        assert_eq!((b.total, b.failed), (2, 0), "cancelled songs leave the count");
        b.queued(&ItemKey::own("e"), "", 0);
        assert_eq!(b.label(), None, "a song without an album name");
        b.completed(&ItemKey::own("d"));
        b.completed(&ItemKey::own("e"));
        assert!(b.queued(&ItemKey::own("f"), "Red", 0), "a drained batch starts over");
        assert_eq!((b.total, b.done, b.label()), (1, 0, Some("Red")));
    }
    /// What is to come, counted as songs come and go, is what walking every open song counts.
    #[test]
    fn the_batch_adds_up() {
        let walked = |t: &Tracker, total: i32, listed: i32| {
            let ratio = if t.sized_estimate > 0 { (t.sized_actual as f64 / t.sized_estimate as f64).clamp(0.5, 2.0) } else { 1.0 };
            let (mut left, mut sum, mut n, mut sizeless, mut had) = (0f64, t.batch.done_bytes as f64, t.batch.done_sized, 0i64, 0i64);
            for id in t.batch.open.keys() {
                let (length, bytes) = t.open_slots().find(|s| s.id == *id).map_or((0, 0), |s| (s.length, s.bytes));
                let size = if length > 0 { length as f64 } else { t.info.get(id).map_or(0, |i| i.estimate) as f64 * ratio };
                if size > 0.0 {
                    (sum, n, left) = (sum + size, n + 1, left + (size - bytes as f64).max(0.0));
                } else {
                    (sizeless, had) = (sizeless + 1, had + bytes);
                }
            }
            let avg = if n == 0 { UNKNOWN_SONG_BYTES } else { sum / n as f64 };
            left + (sizeless as f64 * avg - had as f64).max(0.0) + (total - t.batch.finished() - listed).max(0) as f64 * avg
        };
        let ids: Vec<String> = (0..12).map(|i| format!("ext-s-{i}")).collect();
        let mut t = tracker(&[], 0);
        for (i, id) in ids.iter().enumerate() {
            t.info.insert(ItemKey::own(id), Info { estimate: [0, 3_000_000, 7_000_000][i % 3], ..Info::default() });
        }
        let mut seed = 7u64;
        for step in 0..600i64 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let id = ItemKey::own(&ids[(seed >> 33) as usize % ids.len()]);
            match (seed >> 50) % 6 {
                0 | 1 => _ = t.followed(&id, QUEUED, step),
                2 => {
                    t.followed(&id, DOWNLOADING, step);
                    let slot = t.open(&id, step);
                    t.note(slot, [0, 5_000_000][step as usize % 2], 1_000_000, step);
                }
                3 => _ = t.followed(&id, COMPLETED, step),
                4 => _ = t.followed(&id, FAILED, step),
                _ => {
                    t.keep_info(&id, Some(&Song { size: (seed >> 40) as u32 as _, ..Song::default() }));
                }
            }
            let (ours, theirs) = (t.to_come(14, 3).bytes, walked(&t, 14, 3));
            assert!((ours - theirs).abs() < 1.0, "step {step}: {ours} for {theirs}");
        }
    }


    fn marks(list: &[(&str, Phase, i64)]) -> HashMap<ItemKey, (Phase, i64)> {
        list.iter().map(|&(id, p, at)| (ItemKey::own(id), (p, at))).collect()
    }

    #[test]
    fn section_order() {
        let pending = ["e", "d", "c", "b", "a"].map(String::from);
        let done = ["x", "y", "old"].map(String::from);
        let m = marks(&[("a", Phase::Downloading, 0), ("c", Phase::Downloading, 0), ("b", Phase::Failed(None), 0), ("x", Phase::Done, 5), ("y", Phase::Done, 9)]);
        let [active, queued, failed, finished] = sections(&pending, &done, &m, |s: &String| ItemKey::own(s.as_str()));
        assert_eq!(active, ["a", "c"]);
        assert_eq!(queued, ["d", "e"], "a failure does not hold up the songs behind it");
        assert_eq!(failed, ["b"]);
        assert_eq!(finished, ["y", "x"], "newest first, and only this session's");

        // Just finished song listed.
        let pending = ["b", "a"].map(String::from);
        let [_, queued, _, finished] = sections(&pending, &[], &marks(&[("a", Phase::Done, 0)]), |s: &String| ItemKey::own(s.as_str()));
        assert_eq!((queued, finished), (vec!["b".to_string()], vec!["a".to_string()]));
    }

    #[test]
    fn processing_marks() {
        let mut t = Tracker::default();
        t.analysing_began(&ItemKey::own("a"));
        t.followed(&ItemKey::own("a"), DOWNLOADING, 0);
        assert_eq!(t.phase(&ItemKey::own("a")), Some(DownloadPhase::Downloading));
        assert_eq!(t.marks_since(0).iter().map(|(id, phase, _)| (id.id.as_str(), *phase)).collect::<Vec<_>>(), [("a", DownloadPhase::Downloading)]);
        t.followed(&ItemKey::own("a"), COMPLETED, 1_000);
        assert_eq!(t.marks[&ItemKey::own("a")], (Phase::Processing([true, true, false]), 1_000));
        assert!(t.plan(&ItemKey::own("a"), Needs { analysis: true, beats: true }, Some(false)));
        assert_eq!(t.phase(&ItemKey::own("a")), Some(DownloadPhase::FindingLyrics));
        assert!(t.work_done(&ItemKey::own("a"), Work::Lyrics));
        assert_eq!(t.phase(&ItemKey::own("a")), Some(DownloadPhase::Analysing));
        // The streaming analysis was not stored: it waits for one from disk.
        t.analysing_ended(&ItemKey::own("a"), false);
        assert!(t.waits(&ItemKey::own("a"), Work::Analysis));
        assert!(t.work_done(&ItemKey::own("a"), Work::Analysis));
        assert_eq!(t.phase(&ItemKey::own("a")), Some(DownloadPhase::DetectingBeats));
        assert!(t.work_done(&ItemKey::own("a"), Work::Beats));
        assert_eq!(t.marks[&ItemKey::own("a")], (Phase::Done, 1_000), "done, at its saved time");
        assert!(!t.work_done(&ItemKey::own("a"), Work::Lyrics), "done stays done");

        t.followed(&ItemKey::own("ext-b"), COMPLETED, 0);
        assert_eq!(t.phase(&ItemKey::own("ext-b")), Some(DownloadPhase::FindingLyrics), "a provider's song downloaded gets its lyrics too");

        // A stored streaming analysis leaves nothing to analyse.
        t.analysing_began(&ItemKey::own("c"));
        t.followed(&ItemKey::own("c"), COMPLETED, 0);
        t.analysing_ended(&ItemKey::own("c"), true);
        assert!(!t.waits(&ItemKey::own("c"), Work::Analysis));
        assert_eq!(t.phase(&ItemKey::own("c")), Some(DownloadPhase::FindingLyrics));
        assert_eq!(t.sections(&[], &["c".to_string()], |s: &String| ItemKey::own(s.as_str()))[0], ["c"], "listed as active");

        // A downloaded song reprocessed later: no lyrics step.
        assert!(t.plan(&ItemKey::own("d"), Needs { analysis: true, beats: false }, None));
        assert_eq!(t.phase(&ItemKey::own("d")), Some(DownloadPhase::Analysing));
        assert!(!t.plan(&ItemKey::own("e"), Needs::default(), None), "nothing to do: no mark");
        assert_eq!(t.phase(&ItemKey::own("e")), None);

        // After the bytes, the time left follows each lane's work, and step times are learned (instant
        // lyrics lookups pull the lyrics estimate towards zero).
        let mut t = tracker(&["ly-a", "ly-b"], 1_000_000);
        for id in ["ly-a", "ly-b"] {
            t.followed(&ItemKey::own(id), DOWNLOADING, 0);
            let slot = t.open(&ItemKey::own(id), 0);
            t.note(slot, 1_000_000, 0, 0);
            t.note(slot, 1_000_000, 1_000_000, 2_000);
        }
        t.notice(2, false, 2_000);
        for id in ["ly-a", "ly-b"] {
            t.followed(&ItemKey::own(id), COMPLETED, 2_000);
            // Neither was measured as it came; both are wanted by the beat model.
            t.plan_at(&ItemKey::own(id), Needs { analysis: true, beats: true }, Some(true), 0);
        }
        assert_eq!((t.saved, t.from_disk), (2, 2));
        let s = t.summary().unwrap();
        assert_eq!((s.title, s.done), (SummaryTitle::Downloaded, 2));
        assert_eq!(t.processing(), [2, 2, 2], "saved, not done");
        // At the guesses: two lookups beside two analyses and two model runs.
        t.notice(0, false, 3_000);
        assert_eq!(t.eta_s, (2.0 * 5.0 + 2.0f64 * 40.0) as i64);
        // Song by song: each lookup takes 4 s, each analysis 2 s, each model run 20 s.
        let mut clock = 0;
        let mut step = |t: &mut Tracker, id: &str, w: Work, ms: i64| {
            t.working_at(&ItemKey::own(id), w, clock);
            clock += ms;
            assert!(t.work_done_at(&ItemKey::own(id), w, clock));
        };
        step(&mut t, "ly-a", Work::Lyrics, 4_000);
        step(&mut t, "ly-a", Work::Analysis, 2_000);
        assert_eq!(t.processing(), [1, 1, 2], "the counts go down song by song");
        step(&mut t, "ly-a", Work::Beats, 20_000);
        assert_eq!(t.marks[&ItemKey::own("ly-a")].0, Phase::Done);
        step(&mut t, "ly-b", Work::Lyrics, 4_000);
        step(&mut t, "ly-b", Work::Analysis, 2_000);
        assert_eq!(t.processing(), [0, 0, 1]);
        assert_eq!(t.phase(&ItemKey::own("ly-b")), Some(DownloadPhase::DetectingBeats), "detecting beats");
        step(&mut t, "ly-b", Work::Beats, 20_000);
        assert_eq!(t.processing(), [0, 0, 0]);
        // Learned: 8 s over two lookups, 4 s over two analyses, 40 s over two model runs, each with its guess.
        let per = |t: &Tracker, w: Work| t.paces[w as usize].per_song_s(w);
        assert!((per(&t, Work::Lyrics) - (8.0 + 2.0 * 3.0) / 4.0).abs() < 1e-9);
        assert!((per(&t, Work::Analysis) - (4.0 + 2.0 * 5.0) / 4.0).abs() < 1e-9);
        assert!((per(&t, Work::Beats) - (40.0 + 2.0 * 40.0) / 4.0).abs() < 1e-9);
        // The next batch's allowance is the learned one.
        t.followed(&ItemKey::own("ly-c"), COMPLETED, 60_000);
        t.plan(&ItemKey::own("ly-c"), Needs { analysis: true, beats: true }, Some(true));
        let a = t.after(0, 0, false);
        assert_eq!(a.waiting, [1.0, 1.0, 1.0]);
        assert!((time_left(Some(0.0), &a) - (per(&t, Work::Analysis) + per(&t, Work::Beats))).abs() < 1e-9);
        for w in Work::ALL {
            t.work_done(&ItemKey::own("ly-c"), w);
        }
        let before = per(&t, Work::Lyrics);
        for i in 0..20 {
            let id = format!("ly-d{i}");
            t.marks.insert(ItemKey::own(id.clone()), (Phase::Processing([true, false, false]), 0));
            t.work_done(&ItemKey::own(id), Work::Lyrics);
        }
        assert!(per(&t, Work::Lyrics) < before / 4.0, "lookups ended at once weigh it down: {}", per(&t, Work::Lyrics));
        // An analysis found done without a step (measured as it came) says nothing of how long one takes.
        let analysis = per(&t, Work::Analysis);
        t.marks.insert(ItemKey::own("ly-e"), (Phase::Processing([false, true, false]), 0));
        t.work_done(&ItemKey::own("ly-e"), Work::Analysis);
        assert_eq!(per(&t, Work::Analysis), analysis);

        // Processing facts follow the marks.
        let mut t = Tracker::default();
        assert!(t.processing_at(0).is_none());
        t.plan(&ItemKey::own("a"), Needs { analysis: true, beats: true }, None);
        t.plan(&ItemKey::own("b"), Needs { analysis: false, beats: true }, None);
        let p = t.processing_at(1_000).unwrap();
        assert_eq!((p.lyrics, p.analysing, p.beats), (0, 1, 2));
        assert!(p.eta_s > 0);
        assert_eq!(p.permille, 0, "nothing done yet");
        let moved = t.marks_changed();
        let b = moved.ids.iter().position(|i| i.id == "b").unwrap();
        assert!(moved.ids.contains(&ItemKey::own("a")) && moved.phases[b] == Some(DownloadPhase::DetectingBeats));
        t.work_done(&ItemKey::own("a"), Work::Analysis);
        assert_eq!(t.processing_at(1_500).unwrap().permille, 333, "one of three steps done");
        t.work_done(&ItemKey::own("a"), Work::Beats);
        t.work_done(&ItemKey::own("b"), Work::Analysis);
        t.work_done(&ItemKey::own("b"), Work::Beats);
        assert_eq!(t.marks[&ItemKey::own("b")].0, Phase::Done);
        assert!(t.processing_at(2_000).is_none());
        // The next run's bar starts empty.
        t.plan(&ItemKey::own("c"), Needs { analysis: true, beats: false }, None);
        assert_eq!(t.processing_at(3_000).unwrap().permille, 0);
    }

    #[test]
    fn steps() {
        let base = Saved { analysable: true, ..Saved::default() };
        let needs_of = |s: Saved| (needs(s).analysis, needs(s).beats);
        assert_eq!(needs_of(Saved { measuring: true, ..base }), (true, false), "streaming analysis in progress");
        assert_eq!(needs_of(base), (true, false), "no current analysis");
        assert_eq!(needs_of(Saved { analysed: true, ..base }), (false, false));
        let ml = Saved { model_on: true, ..base };
        assert_eq!(needs_of(ml), (true, true));
        assert_eq!(needs_of(Saved { analysed: true, ..ml }), (false, true));
        assert_eq!(needs_of(Saved { analysed: true, beats_done: true, ..ml }), (false, false));
        assert_eq!(needs_of(Saved { analysed: true, beats_done: true, measuring: true, ..ml }), (true, true), "measured again: its ends too");
        assert_eq!(needs_of(Saved { model_on: false, ..ml }), (true, false), "the model is off");
        assert_eq!(needs_of(Saved { analysable: false, ..ml }), (false, false), "a radio stream");

        // A timed-out step is given up; an idle lane is released; a slow live step finishes and is timed.
        let mut t = Tracker::default();
        for id in ["ex-a", "ex-b"] {
            t.followed(&ItemKey::own(id), COMPLETED, 0);
            t.plan_at(&ItemKey::own(id), Needs { analysis: true, beats: id == "ex-a" }, Some(true), 0);
        }
        assert_eq!(t.processing(), [2, 2, 1]);
        // A lookup that never answers, and an analysis that runs.
        t.working_at(&ItemKey::own("ex-a"), Work::Lyrics, 0);
        t.working_at(&ItemKey::own("ex-a"), Work::Analysis, 0);
        let lyrics_ms = Work::Lyrics.limit_ms();
        assert_eq!(t.expire(20_000), lyrics_ms - 20_000, "the lookup's deadline comes first");
        t.expire(lyrics_ms);
        assert!(!t.waits(&ItemKey::own("ex-a"), Work::Lyrics), "the lookup is given up");
        assert!(t.waits(&ItemKey::own("ex-a"), Work::Analysis), "the analysis runs on");
        assert!(t.waits(&ItemKey::own("ex-b"), Work::Lyrics), "the next lookup waits its turn");
        // The analysis is slow but alive: it ends well past the lookup's time, within its own.
        assert!(t.work_done_at(&ItemKey::own("ex-a"), Work::Analysis, 100_000));
        t.working_at(&ItemKey::own("ex-a"), Work::Beats, 100_000);
        assert!((t.paces[Work::Analysis as usize].per_song_s(Work::Analysis) - (100.0 + 2.0 * 5.0) / 3.0).abs() < 1e-9, "learned from the step");
        // The lyrics lane moved on to nothing for its whole spell: what waits there is let go.
        t.expire(100_000);
        assert!(!t.waits(&ItemKey::own("ex-b"), Work::Lyrics));
        assert!(t.waits(&ItemKey::own("ex-b"), Work::Analysis), "the measuring lane is busy with ex-a's beats, not stuck");
        // The beat model's run ends; ex-b's analysis follows.
        assert!(t.work_done_at(&ItemKey::own("ex-a"), Work::Beats, 160_000));
        assert_eq!(t.marks[&ItemKey::own("ex-a")].0, Phase::Done);
        t.working_at(&ItemKey::own("ex-b"), Work::Analysis, 160_000);
        assert_eq!(t.expire(160_000 + Work::Analysis.limit_ms()), -1, "given up at its time: nothing is left processing");
        assert_eq!(t.marks[&ItemKey::own("ex-b")].0, Phase::Done);
    }

    #[test]
    fn mark_changes() {
        let mut t = Tracker::default();
        t.mark(&ItemKey::own("a"), Phase::Downloading, 1);
        let b = ItemKey::own("b");
        t.followed(&b, DOWNLOADING, 1);
        t.failed(&b, DownloadFailure::Forbidden, 2);
        let mine = |m: &DownloadMarks, id: &str| m.ids.iter().position(|i| i.id == id).map(|i| m.phases[i]);
        let m = t.marks_changed();
        assert_eq!((mine(&m, "a"), mine(&m, "b")), (Some(Some(DownloadPhase::Downloading)), Some(Some(DownloadPhase::Failed))));
        let b_mark = m.ids.iter().position(|id| id == &b).unwrap();
        assert_eq!(m.failures[b_mark], Some(DownloadFailure::Forbidden));
        t.unmark(&ItemKey::own("a"));
        let m = t.marks_changed();
        assert_eq!((mine(&m, "a"), mine(&m, "b")), (Some(None), None), "removed, and b did not move");

        // The notification's title, the last song settling the batch, and the finished marks kept.
        let mut t = tracker(&["ext-a", "ext-b"], 1_000_000);
        t.info.get_mut(&ItemKey::own("ext-a")).unwrap().title = "Song".into();
        assert_eq!((t.start_fraction(&ItemKey::own("ext-a")), t.start_fraction(&ItemKey::own("ext-x"))), (0.0, -1.0));
        assert_eq!(t.followed(&ItemKey::own("ext-a"), QUEUED, 0), NEW_BATCH);
        t.open(&ItemKey::own("ext-a"), 0);
        t.notice(1, false, 0);
        assert_eq!(t.notice.kind, NoticeKind::OneNamed);
        t.notice(1, true, 500);
        assert_eq!(t.notice.kind, NoticeKind::Waiting);
        t.followed(&ItemKey::own("ext-b"), QUEUED, 0);
        t.notice(2, false, 1_000);
        assert_eq!((t.notice.kind, t.notice.total), (NoticeKind::Many, 2));
        assert_eq!(t.removed(&ItemKey::own("ext-b")), 0, "one still open");
        t.followed(&ItemKey::own("ext-a"), DOWNLOADING, 0);
        assert_eq!(t.removed(&ItemKey::own("ext-a")), MARKS | DRAINED);
        assert_eq!(t.forget(&ItemKey::own("ext-a")), 0);
        for i in 0..RECENT as i64 + 2 {
            t.followed(&ItemKey::own(format!("ext-d{i}")), COMPLETED, i);
            t.work_done(&ItemKey::own(format!("ext-d{i}")), Work::Lyrics);
        }
        assert_eq!(t.marks.len(), RECENT, "only the latest finished marks stay");
        assert!(!t.marks.contains_key(&ItemKey::own("ext-d0")) && t.marks.contains_key(&ItemKey::own("ext-d2")));

        // Downloads let go (a server switch) wake the platform's waiter, so it waits on the new core's marks.
        use std::future::Future;
        struct Woke(std::sync::atomic::AtomicBool);
        impl std::task::Wake for Woke {
            fn wake(self: Arc<Self>) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let old = Downloads::load(&Arc::new(Mutex::new(nori_db::open("", "t").unwrap())), "t").unwrap();
        let woke = Arc::new(Woke(Default::default()));
        let waker = Waker::from(woke.clone());
        let mut moved = std::pin::pin!(old.marks_moved());
        assert!(moved.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending());
        old.let_go();
        assert!(woke.0.load(std::sync::atomic::Ordering::SeqCst));
        assert!(moved.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_ready(), "and waits no longer");
    }

    /// Profile `p`, with source `s`, over rows as 1.3 writes them, rows from before (`named` NULL) and rows
    /// settled as named by their song: each download's name, and the song each name is read back as.
    #[test]
    fn a_download_is_named_as_its_row_says() {
        let db = Arc::new(Mutex::new(nori_db::open("", "p").unwrap()));
        {
            let c = db.lock();
            for (source, id) in [(None, "o-new"), (Some("s"), "s-new"), (None, "both"), (Some("s"), "both-too"), (Some("t"), "t-1")] {
                let song = Song { id: id.into(), source: source.map(str::to_string), ..Song::default() };
                c.execute(&nori_db::items::add_download_sql(), rusqlite::params_from_iter(nori_db::items::download_params(&song, 0, None))).unwrap();
            }
            let before = [("p", "o-old", None), ("p", "o-song", Some(0)), ("s", "s-old", None), ("s", "s-song", Some(0)), ("s", "both", Some(0)), ("p", "both-too", None)];
            for (server, id, named) in before {
                c.execute("INSERT INTO downloads(server, id, ts, named) VALUES(?1, ?2, 0, ?3)", rusqlite::params![server, id, named]).unwrap();
            }
        }
        let downloads = Downloads::load(&db, "p").unwrap();
        downloads.source_added(&db.lock(), "s").unwrap();
        let mut held = downloads.held();
        held.queued(&ItemKey::own("o-queued"));
        let of_s = |id: &str| ItemKey { source: Some("s".into()), id: id.into() };

        // (what, the song as `p` keys it, its download's name)
        let named = [
            ("own, new", ItemKey::own("o-new"), "o-new\u{1f}p"),
            ("own, queued now", ItemKey::own("o-queued"), "o-queued\u{1f}p"),
            ("the source's, new", of_s("s-new"), "s-new\u{1f}s"),
            ("own, from before", ItemKey::own("o-old"), "o-old"),
            ("own, by its song", ItemKey::own("o-song"), "o-song"),
            ("the source's, from before", of_s("s-old"), "s-old"),
            ("the source's, by its song", of_s("s-song"), "s-song"),
            ("one id in two places: own, new", ItemKey::own("both"), "both\u{1f}p"),
            ("one id in two places: the source's, by its song", of_s("both"), "both"),
            ("one id in two places: own, from before", ItemKey::own("both-too"), "both-too"),
            ("one id in two places: the source's, new", of_s("both-too"), "both-too\u{1f}s"),
            ("no row: own", ItemKey::own("none"), "none\u{1f}p"),
            ("no row: the source's", of_s("none"), "none\u{1f}s"),
        ];
        for (what, key, name) in named {
            assert_eq!(held.name(&key), name, "{what}");
            assert_eq!(held.of_name(name), Some(key), "{what}: read back");
        }

        // (what, a name, the song it is read as)
        let read = [
            ("a profile neither own nor a source", "t-1\u{1f}t", None),
            ("a bare id for a pending download named by its owner", "o-new", None),
            ("the owner's form of a row named by its song", "s-song\u{1f}s", None),
            ("the owner's form of a row from before", "o-old\u{1f}p", None),
            ("a song's form without a row", "none", Some(ItemKey::own("none"))),
        ];
        for (what, name, key) in read {
            assert_eq!(held.of_name(name), key, "{what}");
        }
    }

    #[test]
    fn rows_and_lanes() {
        let slot = Some(Slot { id: ItemKey::own("r"), estimate: 0, length: 1000, bytes: 450, started_at: 0, gate_value: 0.0, gate_at: 0, speed_bytes: 0, speed_at: 0, rate: 0.0 });
        assert_eq!(row_facts(std::slice::from_ref(&slot), &ItemKey::own("r")), Some(RowFacts { percent: 45, speed_bps: 0, eta_s: -1 }));
        assert_eq!(row_facts(std::slice::from_ref(&slot), &ItemKey::own("other")), None);

        // Time left lanes.
        let per = [3.0, 5.0, 40.0];
        let after = |waiting: [f64; 3], to_come: [f64; 3], tail: bool| After { waiting, to_come, per, tail };
        assert_eq!(time_left(None, &after([1.0; 3], [1.0; 3], true)), -1.0, "no speed yet");
        assert_eq!(time_left(Some(10.0), &after([0.0; 3], [0.0; 3], false)), 10.0);
        // The last song's lookup comes after its last byte.
        assert_eq!(time_left(Some(10.0), &after([0.0; 3], [2.0, 0.0, 0.0], false)), 13.0);
        // Many lookups queued up take longer than the bytes.
        assert_eq!(time_left(Some(10.0), &after([4.0, 0.0, 0.0], [2.0, 0.0, 0.0], false)), 18.0);
        assert_eq!(time_left(Some(0.0), &after([3.0, 0.0, 0.0], [0.0; 3], false)), 9.0, "the bytes are in; the lookups are left");
        assert_eq!(time_left(Some(5.0), &after([0.0; 3], [0.0; 3], true)), 5.0 + ANALYSIS_TAIL_S);
        // The measuring lane runs beside the lookups: two analyses and three model runs, one song at a time.
        assert_eq!(time_left(Some(0.0), &after([3.0, 2.0, 3.0], [0.0; 3], false)), 2.0 * 5.0 + 3.0 * 40.0, "the longer lane");
        // Songs still to come: the last one's analysis and model run come after the last byte.
        assert_eq!(time_left(Some(100.0), &after([0.0; 3], [0.0, 0.5, 1.0], false)), 100.0 + 0.5 * 5.0 + 40.0);
        assert_eq!(time_left(Some(10.0), &after([0.0, 0.0, 4.0], [0.0, 0.0, 2.0], false)), 6.0 * 40.0, "the model's queue outlasts the bytes");

        // No slot notes nothing.
        let mut t = Tracker::default();
        let slot = t.open(&ItemKey::own("a"), 0);
        assert!(t.note(-1, 1000, 500, 10).is_nan());
        assert_eq!(t.slots[slot as usize].as_ref().map(|s| s.bytes), Some(0));
    }

    #[test]
    fn a_removed_profiles_files_are_its_own_names() {
        let c = nori_db::open("", "a").unwrap();
        let add = |server: &str, id: &str, named: Option<i64>| {
            c.execute("INSERT INTO downloads(server, id, ts, named) VALUES(?1, ?2, 0, ?3)", rusqlite::params![server, id, named]).unwrap();
        };
        add("a", "own", Some(1));
        add("a", "bare", Some(0));
        add("a", "both", Some(0));
        add("b", "both", None);
        add("a", "unsettled", None);
        add("b", "theirs", Some(1));
        let mut names = profile_files(&c, "a").unwrap();
        names.sort();
        assert_eq!(names, ["bare", "own\u{1f}a", "unsettled", "unsettled\u{1f}a"], "a song's id another profile's row may name stays");
    }

    #[test]
    fn a_download_name_says_its_profile() {
        assert_eq!(download_owner(&download_name("song", "p1")).as_deref(), Some("p1"));
        assert_eq!(download_owner(&stored_name("song", "p1", None)), None, "a name from before 1.3 names no profile");
    }

    #[test]
    fn sections_list_each_song_once_by_its_key() {
        let own = ItemKey::own("x");
        let member = ItemKey { source: Some("m2".into()), id: "x".into() };
        let saved = ItemKey::own("saved");
        let marks = HashMap::from([
            (own.clone(), (Phase::Downloading, 0)),
            (member.clone(), (Phase::Failed(None), 0)),
            (saved.clone(), (Phase::processing([true, false, false]), 0)),
        ]);
        let pending = [saved.clone(), member.clone(), own.clone()];
        let [active, queued, failed, finished] = sections(&pending, std::slice::from_ref(&saved), &marks, ItemKey::clone);
        assert_eq!(active, [saved, own], "a song saved as the lists were read shows once");
        assert_eq!(failed, [member], "another source's song of the same id has its own row");
        assert!(queued.is_empty() && finished.is_empty());
    }

    /// A tracker knowing `ids` weigh `size` each (0 unknown).
    fn tracker(ids: &[&str], size: i64) -> Tracker {
        let mut t = Tracker::default();
        for id in ids {
            t.info.insert(ItemKey::own(*id), Info { estimate: size, ..Info::default() });
        }
        t
    }

    #[test]
    fn the_notice_names_the_song_in_flight() {
        let mut t = tracker(&["ext-n"], 1_000_000);
        t.info.get_mut(&ItemKey::own("ext-n")).unwrap().clone_from(&Info { title: "Blue".into(), artist: "Ada".into(), cover: "al-7".into(), estimate: 1_000_000, ..Info::default() });
        t.followed(&ItemKey::own("ext-n"), QUEUED, 0);
        t.open(&ItemKey::own("ext-n"), 0);
        assert_eq!(t.notice(1, false, 0), NoticeChange::Changed);
        let n = t.notice_facts();
        assert_eq!((n.kind, n.current.as_str(), n.artist.as_str(), n.cover.as_str()), (NoticeKind::OneNamed, "Blue", "Ada", "al-7"));
    }

    #[test]
    fn progress_is_the_bytes_then_the_work_after_them() {
        let mut t = tracker(&["ext-p"], 1_000_000);
        t.info.get_mut(&ItemKey::own("ext-p")).unwrap().title = "Blue".into();
        assert_eq!(t.progress(false, 0), None);
        t.followed(&ItemKey::own("ext-p"), QUEUED, 0);
        t.open(&ItemKey::own("ext-p"), 0);
        assert!(matches!(t.progress(false, 0), Some(Progress::Fetching(n)) if n.current == "Blue"));
        t.followed(&ItemKey::own("ext-p"), COMPLETED, 1_000);
        let Some(Progress::Processing { work, after_fetching: true }) = t.progress(false, 1_000) else { panic!("its lyrics follow the bytes") };
        assert_eq!(work.lyrics, 1);
        t.work_done(&ItemKey::own("ext-p"), Work::Lyrics);
        assert_eq!(t.progress(false, 2_000), None);
        // Measuring the downloads again, nothing downloads first.
        t.plan(&ItemKey::own("ext-p"), Needs { analysis: true, beats: false }, None);
        assert!(matches!(t.progress(false, 3_000), Some(Progress::Processing { after_fetching: false, .. })));
        // Another waits for a network: the work on this one is shown until it is done, then the wait.
        t.followed(&ItemKey::own("ext-q"), QUEUED, 4_000);
        assert!(matches!(t.progress(true, 4_000), Some(Progress::Processing { .. })));
        t.work_done(&ItemKey::own("ext-p"), Work::Analysis);
        assert!(t.progress(true, 5_000).is_some_and(|p| p.held()));
        assert!(t.progress(false, 6_000).is_some_and(|p| !p.held()), "the network is back");
    }

    #[test]
    fn speed_holds_between_songs() {
        let mut t = tracker(&["ext-a", "ext-b"], 1_000_000);
        t.followed(&ItemKey::own("ext-a"), QUEUED, 0);
        t.followed(&ItemKey::own("ext-b"), QUEUED, 0);
        let slot = t.open(&ItemKey::own("ext-a"), 0);
        t.note(slot, 1_000_000, 0, 0);
        assert_eq!(Tracker::default().notice(0, false, 0), NoticeChange::BatchOver);
        assert_eq!(t.notice(2, false, 0), NoticeChange::Changed);
        assert_eq!(t.notice(2, false, 0), NoticeChange::Same);
        t.note(slot, 1_000_000, 500_000, 1_000);
        t.notice(2, false, 1_000);
        assert!(t.speed_bps > 0);
        t.note(slot, 1_000_000, 1_000_000, 1_500);
        t.followed(&ItemKey::own("ext-a"), COMPLETED, 1_600);
        t.notice(2, false, 2_000);
        assert!(t.speed_bps > 0, "the bytes came this second: the next song is not open yet, the batch still moves");
    }

    #[test]
    fn a_slow_step_holds_the_count_rather_than_jumping_back() {
        let mut c = Countdown::default();
        // Five seconds of work said, three of them the step running; it runs long and the estimate stays.
        let said: Vec<i64> = (0..8).map(|s| c.holding(5.0, Some(2.0), s * 1_000)).collect();
        assert_eq!(said, [5, 4, 3, 2, 2, 2, 2, 2], "down to the rest of the work, then held: not 5 4 3 5 4 3");
        // The step ends and the rest is learned to take longer: up, once, then down with time.
        assert_eq!(c.holding(15.0, Some(10.0), 8_000), 15);
        assert_eq!(c.holding(15.0, Some(10.0), 9_000), 14);
        // With nothing running it counts as it always has.
        let (mut free, mut plain) = (Countdown::default(), Countdown::default());
        for s in 0..6 {
            assert_eq!(free.holding(5.0, None, s * 1_000), plain.next(5.0, s * 1_000));
        }
    }

    #[test]
    fn speed_and_eta() {
        // Two concurrent songs: the batch speed sums them and the time left follows.
        {
            let mut t = tracker(&["ext-sp-a", "ext-sp-b"], 1_000_000);
            for id in ["ext-sp-a", "ext-sp-b"] {
                t.followed(&ItemKey::own(id), DOWNLOADING, 0);
            }
            let (a, b) = (t.open(&ItemKey::own("ext-sp-a"), 0), t.open(&ItemKey::own("ext-sp-b"), 0));
            for k in 0..=4i64 {
                t.note(a, 1_000_000, k * 100_000, k * 500);
                t.note(b, 1_000_000, k * 50_000, k * 500);
            }
            t.notice(2, false, 2_000);
            let (speed, eta) = (t.speed_bps, t.eta_s);
            assert!((290_000..=310_000).contains(&speed), "200 kB/s and 100 kB/s together: {speed}");
            // 600 kB and 800 kB still to come at 300 kB/s, then two lyrics lookups of about 3 s.
            assert!((10..=11).contains(&eta), "{eta} s left");
            // The notification counts the bytes alone: 1.4 MB at 300 kB/s.
            assert!((4..=5).contains(&t.notice_facts().eta_s), "{} s left in the notification", t.notice_facts().eta_s);
        }

        // Six 2 MB songs, two at a time at 200 kB/s each: speed stays ~400 kB/s and the time left counts
        // down steadily as songs end and start.
        {
            let ids: Vec<String> = (0..6).map(|i| format!("ext-st-{i}")).collect();
            let names: Vec<&str> = ids.iter().map(String::as_str).collect();
            let mut t = tracker(&names, 2_000_000);
            // Lyrics and analyses done at once, as they have been many times: the bytes alone.
            for w in [Work::Lyrics, Work::Analysis] {
                t.paces[w as usize] = Pace { took_ms: 0, done: 1_000 };
            }
            for id in &names {
                t.followed(&ItemKey::own(*id), QUEUED, 0);
            }
            let mut next = 0;
            // (song, slot, bytes)
            let mut running: Vec<(usize, i32, i64)> = Vec::new();
            let mut start = |t: &mut Tracker, running: &mut Vec<(usize, i32, i64)>, now: i64| {
                if next < names.len() {
                    t.followed(&ItemKey::own(names[next]), DOWNLOADING, now);
                    let slot = t.open(&ItemKey::own(names[next]), now);
                    t.note(slot, 2_000_000, 0, now);
                    running.push((next, slot, 0));
                    next += 1;
                }
            };
            start(&mut t, &mut running, 0);
            start(&mut t, &mut running, 0);
            let mut said = Vec::new();
            for tick in 1..=120i64 {
                let now = tick * 250;
                for r in running.iter_mut() {
                    r.2 += 50_000;
                    t.note(r.1, 2_000_000, r.2, now);
                }
                while let Some(i) = running.iter().position(|r| r.2 >= 2_000_000) {
                    let (song, _, _) = running.remove(i);
                    t.followed(&ItemKey::own(names[song]), COMPLETED, now);
                    start(&mut t, &mut running, now);
                }
                if now % 1_000 == 0 && !running.is_empty() {
                    t.notice(names.len() as i32 - t.batch.done, false, now);
                    said.push((now, t.speed_bps, t.eta_s));
                }
            }
            assert!(said.len() > 20);
            for &(now, speed, eta) in said.iter().filter(|s| s.0 >= 2_000) {
                assert!((380_000..=420_000).contains(&speed), "{speed} B/s at {now} ms");
                let truth = 30 - now / 1_000;
                assert!((eta - truth).abs() <= 2, "{eta} s left at {now} ms, {truth} s really");
            }
            for w in said.windows(2).filter(|w| w[0].0 >= 2_000) {
                let step = w[0].2 - w[1].2;
                assert!((0..=2).contains(&step), "a second on, the time left went from {} to {}", w[0].2, w[1].2);
            }
        }

        // Resumed download no speed burst.
        {
            let mut t = tracker(&["ext-r"], 8_000_000);
            t.followed(&ItemKey::own("ext-r"), DOWNLOADING, 0);
            let slot = t.open(&ItemKey::own("ext-r"), 0);
            for k in 0..=6i64 {
                t.note(slot, 8_000_000, 3_000_000 + k * 100_000, k * 500);
            }
            t.notice(1, false, 3_000);
            assert!((190_000..=210_000).contains(&t.speed_bps), "{} B/s", t.speed_bps);
            // Asked for again after it stopped: one slot, not two.
            t.open(&ItemKey::own("ext-r"), 3_000);
            assert_eq!(t.open_slots().count(), 1);
        }

        // After the last byte: no speed, the time left counts down the pending lyrics, then -1.
        {
            let mut t = tracker(&["af-a", "af-b"], 1_000_000);
            for id in ["af-a", "af-b"] {
                t.followed(&ItemKey::own(id), DOWNLOADING, 0);
                let slot = t.open(&ItemKey::own(id), 0);
                t.note(slot, 1_000_000, 0, 0);
                t.note(slot, 1_000_000, 1_000_000, 2_000);
            }
            t.notice(2, false, 2_000);
            assert!(t.speed_bps > 0);
            for id in ["af-a", "af-b"] {
                t.followed(&ItemKey::own(id), COMPLETED, 2_000);
            }
            // The platform's last notice, asked after the bytes were in.
            t.notice(0, false, 2_500);
            assert_eq!(t.speed_bps, 0, "nothing is coming");
            // Two lookups at the 3 s guess, read a second apart: it counts down.
            let (speed, first) = t.speed_eta_at(3_000);
            assert_eq!((speed, first), (0, 6));
            assert_eq!(t.speed_eta_at(4_000), (0, 5));
            t.work_done(&ItemKey::own("af-a"), Work::Lyrics);
            let (_, one_left) = t.speed_eta_at(5_000);
            assert!((1..=4).contains(&one_left), "one lookup left: {one_left}");
            t.work_done(&ItemKey::own("af-b"), Work::Lyrics);
            assert_eq!(t.speed_eta_at(6_000), (0, -1), "all processed");
            assert_eq!(t.speed_eta_at(60_000), (0, -1), "and it stays so");
        }

        // Countdown smooths jitter.
        {
            let mut c = Countdown::default();
            let mut said = vec![c.next(60.0, 0)];
            for k in 1..=20i64 {
                let jitter = if k % 2 == 0 { 1.5 } else { -1.5 };
                said.push(c.next(60.0 - k as f64 + jitter, k * 1_000));
            }
            for w in said.windows(2) {
                assert!((0..=2).contains(&(w[0] - w[1])), "{said:?}");
            }
            // Twice as far to go: said at once.
            assert_eq!(c.next(80.0, 21_000), 80);
            assert_eq!(c.next(-1.0, 22_000), -1);
        }
    }

}
