//! The platform-free player: walks the queue one song at a time, feeds the transition engine in
//! bursts, and outputs through [`Sink`] (media3's AudioSink with nori's processors) into a [`Track`].
//! `sim` and `nori-engine` both run this with their own [`Songs`], [`Track`], [`App`] and clock.

use crate::apart::{Passage, Spans};
use crate::burst::{Burst, Fed, BUFFER_US};
use crate::engine::{Heard, Host, Outgoing, Planning, Plans, StreamFormat, StreamId, TransitionEngine};
use crate::heard::{HeardTracker, PlayerNow, Seen, StreamAt};
use crate::key::ItemKey;
use crate::pcm::Format;
use crate::played::PickupFallback;
use crate::playlist::Playlist;
use crate::queue::{measure_ahead, ErrorRun, OnError, PlaybackError};
use crate::stage::{no_facts, Preparing, SongFacts, SongStages, StageSpec, Tap};
use std::sync::Arc;
use crate::transitions::{Parting, WindowSong};
use crate::types::TransitionPlan;
use nori_time::Moment;

pub use crate::sink::{blended, ChainSettings, Remake, Sink, Sound, Track, BLEND_US};

/// Start of the renderer's timeline, as in media3.
pub(crate) const BASE_OFFSET_US: i64 = 1_000_000_000_000;
/// The next song is read once the current one's end is this close.
pub(crate) const READ_AHEAD_US: i64 = 10_000_000;
/// Singers are taken out of what a mix needs without them once it is this close: time enough for a slow phone, and nothing
/// done for songs skipped before.
const APART_AHEAD_US: i64 = 120_000_000;
/// Whether the old song's ending is had without its singer is settled this long before the mix, which leaves the next song's
/// opening time.
const SETTLED_AHEAD_US: i64 = 30_000_000;
/// How often a passage is asked for while the song's bytes are still coming.
const APART_AGAIN_MS: i64 = 1_000;
/// Most buffers offered per turn.
pub(crate) const BUFFERS_PER_TURN: usize = 256;

/// One song opened for reading, as decoded interleaved buffers (16-bit, or float for high quality).
pub trait Reading {
    fn format(&self) -> Format;
    /// Length, µs, as far as known (exact once read to the end).
    fn duration_us(&self) -> i64;
    /// Open and the next buffer's bytes have arrived. Asked again next turn if not; nothing else is
    /// called before the first `true`.
    fn ready(&mut self) -> bool {
        true
    }
    /// Why the song cannot play on (failed to open, or its bytes stopped for good). Asked once ready
    /// and at the end.
    fn error(&self) -> Option<(PlaybackError, String)> {
        None
    }
    /// Take the identity of a failed alternate recording for a single retry of the original.
    fn take_alternate(&mut self) -> Option<String> {
        None
    }
    /// Decodes the next buffer; false at the end.
    fn fill(&mut self) -> bool;
    /// The buffer [`Reading::fill`] made.
    fn buffer(&self) -> &[u8];
    /// Song time of the buffer's start, µs.
    fn at_us(&self) -> i64;
    /// Its samples are, frame for frame, those of a reading from the song's start: not of one entered where an estimate or
    /// the server put the place.
    fn in_step(&self) -> bool {
        true
    }
    /// Bits per sample stored in the file (0 unknown).
    fn bits(&self) -> u32 {
        0
    }
    /// Actual file facts of the stream being read, once open.
    fn file_quality(&self) -> Option<crate::types::FileQuality> {
        None
    }
    /// Every byte up to its end is here, [`Reading::fill`] has each buffer at once, and [`Reading::duration_us`] is to the
    /// frame what comes out: it can be read beside another song without ever keeping it waiting.
    fn whole(&mut self) -> bool {
        false
    }
    /// Decodes and drops everything before `ms`, before the first buffer is handed out. False if it
    /// cannot (the song is then reopened there).
    fn skip_to_ms(&mut self, _ms: i64) -> bool {
        false
    }
    /// Its bytes are no longer coming in (all here, or as many as it holds at once): the network is
    /// free for the next song's.
    fn fetched(&mut self) -> bool {
        true
    }
}

/// How long an opening song's server is asked again while it answers with an error that may pass (a
/// gateway restarting: 5xx, 429). A song read on from where its bytes broke always gets the full time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Patience {
    /// Asked again over seconds: the first song a run of failures reaches.
    #[default]
    Full,
    /// Asked once more: a song tried because the one before just failed, by the queue's skip or by Next on
    /// the song playback stopped at. A server failing every song stops playback in seconds.
    Short,
}

/// A provider answers on its own worker, then wakes the engine. Dropping the
/// answer (including a plugin trap) lets the entry start at zero.
pub struct Resume {
    answer: std::sync::Weak<std::sync::OnceLock<i64>>,
    wake: Option<Box<dyn FnOnce() + Send>>,
    duration_ms: i64,
}

impl Resume {
    pub fn new(duration_ms: i64, wake: impl FnOnce() + Send + 'static) -> (Self, Arc<std::sync::OnceLock<i64>>) {
        let result = Arc::new(std::sync::OnceLock::new());
        (Self { answer: Arc::downgrade(&result), wake: Some(Box::new(wake)), duration_ms }, result)
    }

    pub fn answer(mut self, ms: Option<u64>) {
        let position = ms.and_then(|ms| i64::try_from(ms).ok()).filter(|&ms| {
            ms < i64::MAX / 1_000_000 && (self.duration_ms <= 0 || ms < self.duration_ms)
        }).unwrap_or(0);
        self.finish(position);
    }

    fn finish(&mut self, ms: i64) {
        if let (Some(wake), Some(answer)) = (self.wake.take(), self.answer.upgrade()) {
            let _ = answer.set(ms);
            wake();
        }
    }
}

impl Drop for Resume {
    fn drop(&mut self) {
        self.finish(0);
    }
}

/// A fresh queue entry may need a position before it can open. A seek or
/// decoder handoff already has a position and bypasses the provider.
pub enum Entry<R> {
    Waiting { id: ItemKey, position: Arc<std::sync::OnceLock<i64>>, patience: Patience },
    Open(R),
}

impl<R> Entry<R> {
    pub fn new<S: Songs>(tracks: &mut S, id: &ItemKey, patience: Patience, open: impl FnOnce(&mut S) -> R) -> Self {
        match tracks.resume_position(id) {
            Some(position) => Self::Waiting { id: id.clone(), position, patience },
            None => Self::Open(open(tracks)),
        }
    }

    pub fn resolve(&mut self, ms: &mut i64, open: impl FnOnce(&ItemKey, i64, Patience) -> R) -> Option<&mut R> {
        if let Self::Waiting { id, position, patience } = self {
            *ms = *position.get()?;
            *self = Self::Open(open(id, *ms, *patience));
        }
        let Self::Open(r) = self else { unreachable!() };
        Some(r)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProgressState {
    Playing,
    Paused,
    Stopped,
    Ended,
}

/// Opens the songs a queue names.
pub trait Songs {
    type Reading: Reading + Send + 'static;
    fn resume_position(&self, _id: &ItemKey) -> Option<Arc<std::sync::OnceLock<i64>>> { None }
    /// Opens `id` from `from_ms`, its server waited for as `patience` says. An error is a song that will
    /// not play.
    fn open(&mut self, id: &ItemKey, from_ms: i64, patience: Patience) -> Result<Self::Reading, (PlaybackError, String)>;
    /// An alternative stream failed. The original can take over at the same position.
    fn original(&mut self, _id: &ItemKey, _ms: i64, _alternate: &str) -> Option<Self::Reading> {
        None
    }
    /// Length as tagged, album and track number, for the planner and seek bar.
    fn about(&self, id: &ItemKey) -> WindowSong;
    /// Identifies a network-dependent source choice. Compare only when handing a
    /// prepared reader to output, never while rendering the current song.
    fn source_key(&self, _id: &ItemKey) -> Option<String> {
        None
    }
    /// Works `passage` out of song `id` ([`crate::apart::Work`]) from its own sample-accurate reading,
    /// away from the player's thread or between its turns. False while the bytes it needs are not here: asked again later.
    fn apart(&mut self, _id: &ItemKey, _passage: &Arc<Passage>) -> bool {
        false
    }
    /// `id` plays next; a platform may prefetch it.
    fn upcoming(&mut self, _id: &ItemKey) {}
}

/// The app around the player: planner, analysis store, log.
pub trait App: Host {
    /// An already prepared alternative using the same held ending, if the
    /// next singer is still there when the next stream is opened.
    fn sung_opening(&mut self, _pair: (u64, u64), _plan: &crate::engine::Plan) -> Option<TransitionPlan> {
        None
    }

    /// The clock for the next engine calls ([`Host::now_ms`] returns it).
    fn clock(&mut self, now_ms: i64);
    /// AutoMix is on (upcoming songs are measured).
    fn auto_mix(&self) -> bool;
    /// The planner's window: the ids of the previous song, then the current and following in play
    /// order, and their entries' sequence numbers. `songs` describes them.
    fn window<S: Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool);
    /// Measures the unmeasured songs among `ids`.
    fn measure_ahead<S: Songs>(&mut self, _songs: &mut S, _ids: &[ItemKey]) {}
    /// How work the app does on threads of its own wakes the player's thread (through its clock, which a
    /// test moves), and tells that clock when a thread works on something the player waits for (true) and
    /// no longer does; given before the first call.
    fn wakes_with(&mut self, _wake: Arc<dyn Fn() + Send + Sync>, _working: Arc<dyn Fn(bool) + Send + Sync>) {}
    /// A plan [`Host::ask_plan`] had none of yet was worked out since the last call.
    fn planned(&mut self) -> bool {
        false
    }
    /// Distinct device changes reported by the output but not yet handled by `output_changed`.
    /// An app fetching a sound for the current connection must know when it has already ended.
    fn pending_outputs(&self) -> Option<Arc<std::sync::atomic::AtomicUsize>> {
        None
    }
    /// Output moved to a device: its key and its bound sound, if any. `None` when the app does not
    /// track devices.
    fn output_changed(&mut self, _kind: crate::outputs::OutputKind, _name: &str) -> Option<(String, Option<Sound>)> {
        None
    }
    /// Song `id` is heard at `ms`, going on at `speed` (0 while it stands still): how long the songs prepared in the
    /// background still have.
    fn placed(&mut self, _id: &ItemKey, _ms: i64, _speed: f32) {}
    /// Songs were measured in the background since last asked: replan.
    fn measured(&mut self) -> bool {
        false
    }
    /// The output forbids touching samples, so the planner disables transitions.
    fn transitions_off(&mut self, _off: bool) {}
    /// Other devices play in step with this one (a hosted jam's guests listening along): its place is
    /// said wherever the music written moves it a few ms.
    fn listened_along(&self) -> bool {
        false
    }
    /// A start at `ms` is of music that others go on hearing meanwhile (a jam's, handed to this device): how
    /// long ago it was there, µs. It starts where they are by then. Told once.
    fn runs_on(&mut self, _ms: i64) -> Option<i64> {
        None
    }
    /// What to do about a failed song when the app tracks the failure run itself; `None` uses the
    /// player's [`ErrorRun`].
    fn on_error(&mut self, _kind: PlaybackError, _has_next: bool) -> Option<OnError> {
        None
    }
    /// Audio is coming out: resets the failure run.
    fn playing(&mut self) {}
    /// What a change of the audio focus does where nori would do `nori`; a plugin may answer instead.
    fn audio_focus(&mut self, _focus: crate::focus::Focus, nori: crate::focus::FocusAct) -> crate::focus::FocusAct {
        nori
    }
    /// ReplayGain for index `index` of `list`, the queue as the player holds it (capped by
    /// [`Player::gain_max`]), applied per song by [`TransitionEngine::set_gain`].
    fn gain(&mut self, _list: &Playlist, _index: usize) -> f32 {
        1.0
    }
    /// Song `id`'s measured integrated loudness, LUFS, for the stages; asked only while there are any.
    fn loudness(&mut self, _id: &ItemKey) -> Option<f32> {
        None
    }
    /// The sound changed (`what`: the chain or the gain) from output frame `at.output`, made from input
    /// frame `at.input` (frames since the last flush).
    fn spliced(&mut self, what: &str, at: Splice) {
        self.log(&format!("the {what} changes from output frame {} (input frame {})", at.output, at.input));
    }
}

/// Where a sound change starts: frames since the last flush, of the chain's input and of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub input: u64,
    pub output: u64,
}

/// Where the playlist is kept: the player's own, or the core's.
pub trait Queue {
    fn read<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R;
    /// The player moved to `index` by itself.
    fn moved_to(&mut self, index: usize);
    /// A pause cancels a Next waiting on the queue's refill.
    fn next_cancelled(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> { None }
    fn cancel_waiting_next(&self) {
        if let Some(cancelled) = self.next_cancelled() {
            cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    /// Arriving on index `index` of `list` would skip it (explicit song, skip setting on).
    fn skips(&self, _list: &Playlist, _index: usize) -> bool {
        false
    }
}

/// The queue as the player last took it ([`Player::queue_changed`]): another thread edits `live`, and
/// the indexes the player holds keep naming songs of the list it reads until it is told.
pub struct Known<Q> {
    pub live: Q,
    list: Playlist,
}

impl<Q: Queue> Known<Q> {
    fn new(live: Q) -> Self {
        let list = live.read(Playlist::to_play);
        Known { live, list }
    }

    fn take_edits(&mut self) {
        self.list = self.live.read(Playlist::to_play);
    }

    pub fn read<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R {
        f(&self.list)
    }

    pub fn moved_to(&mut self, index: usize) {
        self.list.moved_to(index);
        self.live.moved_to(index);
    }

    /// The client already set `mode` on the live queue; a press told late must not overwrite a newer one.
    fn set_repeat(&mut self, mode: u8) {
        self.list.set_repeat(mode);
    }

    pub fn skips(&self, index: usize) -> bool {
        self.live.skips(&self.list, index)
    }

    /// The next song both output paths should open, including when fetching ahead.
    pub fn next_playable(&self, i: usize, stop_after: Option<usize>) -> Option<usize> {
        if stop_after == Some(i) {
            return None;
        }
        self.list.next_of(i, self.list.repeat()).map(|n| self.playable(n))
    }

    /// Only a different entry needs prefetching, even when repeat starts another stream.
    pub fn prefetch_after(&self, i: usize, stop_after: Option<usize>) -> Option<usize> {
        self.next_playable(i, stop_after).filter(|&n| n != i)
    }

    /// `i`, or the first song after it that is not skipped on arrival. Repeat One applies
    /// to the song we actually play, so it must not trap the search on a skipped song.
    pub fn playable(&self, i: usize) -> usize {
        self.list.playable_from(i, |at| self.skips(at))
    }
}

impl Queue for Playlist {
    fn read<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R {
        f(self)
    }

    fn moved_to(&mut self, index: usize) {
        Playlist::moved_to(self, index);
    }
}

/// A stream handed to the output: song index, start in renderer time, length, applied gain, and the
/// serial that tells it from another stream of the same song ([`StreamId`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Period {
    index: usize,
    seq: u64,
    /// The first frame in renderer time. A resumed track's time zero can
    /// precede the previous entry, but its audible boundary never does.
    boundary_us: i64,
    offset_us: i64,
    duration_us: i64,
    gain: f32,
    serial: u64,
    // The entrance belongs to this play, even after the outgoing stream is gone.
    mix_in_ms: Option<i64>,
}

impl Period {
    fn after(periods: &[Period], serial: u64) -> Option<&Period> {
        periods.iter().filter(|p| p.serial > serial).min_by_key(|p| p.serial)
    }
}

/// A place in renderer time, and the start of the period it was taken in.
#[derive(Debug, Clone, Copy)]
struct Mark {
    at_us: i64,
    period_us: i64,
}

impl Mark {
    /// Whether the clock at `at_us`, in the period starting at `period_us`, has passed it. A place past
    /// its song's end is passed once a later song is heard: the clock never reaches it in its own.
    fn passed(self, at_us: i64, period_us: Option<i64>) -> bool {
        at_us > self.at_us || period_us.is_some_and(|p| p > self.period_us)
    }
}

/// How far a [`Reader`] has read its song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bytes {
    Flowing,
    /// The last turn found the next buffer's bytes still missing.
    Missing,
    /// Read to its end.
    Ended,
}

/// The song being read and its start in renderer time.
struct Reader<R> {
    index: usize,
    /// Its queue entry ([`Playlist::seqs`]), which an edit never moves onto another song.
    seq: u64,
    offset_us: i64,
    r: R,
    pos: usize,
    bytes: Bytes,
    /// The song slot's stages, each buffer read through them once.
    stages: Option<SongStages>,
    /// Where plugins hear the song as it is read, and the buffer it is converted in.
    tap: Option<Box<dyn Tap>>,
    heard: Vec<f32>,
}

/// A song opened from `from_ms`, not ready yet.
struct Opening<R> {
    index: usize,
    from_ms: i64,
    offset_us: i64,
    r: R,
    /// Read again to end alone: it is not held for a mix once more ([`Player::sing_again`]).
    alone: bool,
}

impl<R: Reading> Reader<R> {
    fn new(index: usize, seq: u64, offset_us: i64, r: R, stages: Option<SongStages>, tap: Option<Box<dyn Tap>>) -> Reader<R> {
        Reader { index, seq, offset_us, r, pos: 0, bytes: Bytes::Flowing, stages, tap, heard: Vec::new() }
    }

    /// Decodes the next buffer: heard by the tap as it is, then run through the song slot's stages.
    fn fill(&mut self) -> bool {
        self.pos = 0;
        let got = self.r.fill();
        self.bytes = if got { Bytes::Flowing } else { Bytes::Ended };
        match (got, self.tap.as_mut()) {
            (true, Some(t)) => {
                // Only a longer buffer grows it.
                self.heard.clear();
                crate::pcm::to_f32(self.r.buffer(), self.r.format().encoding, &mut self.heard);
                t.samples(&self.heard);
            }
            (false, Some(t)) => {
                if self.r.error().is_none() {
                    t.end();
                }
                self.tap = None;
            }
            (_, None) => {}
        }
        if let (true, Some(s)) = (got, self.stages.as_mut()) {
            s.run(self.r.buffer());
        }
        got
    }

    /// The buffer read, as the song slot made it.
    fn buffer(&self) -> &[u8] {
        match &self.stages {
            Some(s) => s.last(),
            None => self.r.buffer(),
        }
    }

    fn left(&self) -> bool {
        self.pos < self.buffer().len()
    }

    fn ended(&self) -> bool {
        self.bytes == Bytes::Ended
    }
}

/// The old song of a mix, read on beside the new one.
impl<R: Reading> Outgoing for Reader<R> {
    fn read(&mut self) -> Option<(&[u8], i64)> {
        self.fill().then(|| (self.buffer(), self.r.at_us()))
    }
}

/// What follows the song being read.
enum After<R> {
    Unopened,
    /// The next song, opened once this one was read to its end; `waited`: the last turn would have
    /// moved on to it but its first bytes were missing.
    Opened { index: usize, r: Entry<OpenResult<R>>, from_ms: i64, waited: bool, key: Option<String> },
    /// The song read or the next will not play: raised once everything before it has played.
    Failed { index: usize, kind: PlaybackError, why: String, alternate: Option<String> },
}

type OpenResult<R> = Result<R, (PlaybackError, String)>;

fn open_next<S: Songs>(tracks: &mut S, id: &ItemKey, index: usize, previous: usize, patience: Patience) -> After<S::Reading> {
    let key = tracks.source_key(id);
    let r = if previous == index {
        Entry::Open(tracks.open(id, 0, patience))
    } else {
        Entry::new(tracks, id, patience, |t| t.open(id, 0, patience))
    };
    After::Opened { index, r, from_ms: 0, waited: false, key }
}

/// A song being read, what follows it, and the audible song opened again to make its ending anew
/// ([`Player::replan_ending`]).
struct Read<R> {
    reader: Reader<R>,
    after: After<R>,
    remaking: Option<Opening<R>>,
}

/// Whether the player makes music and plays it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Paused,
    /// Paused, the music made ready for a start at a set moment.
    Priming,
    Playing,
}

/// Why playback stopped at a failed song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// The failure rules stopped it.
    Stop,
    /// It failed for lack of network and the offline bridge takes over.
    Bridge,
    /// It failed for lack of network with no bridge: it waits for the network.
    Wait,
}

/// Where reading is.
// One per player, inline: boxed, each song read would allocate on the audio path.
#[allow(clippy::large_enum_variant)]
enum Head<R> {
    Idle,
    /// A song to read after a jump or seek, still opening.
    Opening(Opening<Entry<OpenResult<R>>>),
    Reading(Read<R>),
    /// Stopped at failed song `index`, `ms` into it; nothing is read until a jump or seek.
    Stopped { index: usize, ms: i64, halt: Halt },
}

impl<R> Head<R> {
    fn read(&self) -> Option<&Read<R>> {
        match self {
            Head::Reading(r) => Some(r),
            _ => None,
        }
    }

    fn read_mut(&mut self) -> Option<&mut Read<R>> {
        match self {
            Head::Reading(r) => Some(r),
            _ => None,
        }
    }

    fn reader(&self) -> Option<&Reader<R>> {
        self.read().map(|r| &r.reader)
    }

    fn reader_mut(&mut self) -> Option<&mut Reader<R>> {
        self.read_mut().map(|r| &mut r.reader)
    }

    /// The song being read or opening.
    fn index(&self) -> Option<usize> {
        match self {
            Head::Reading(r) => Some(r.reader.index),
            Head::Opening(o) => Some(o.index),
            _ => None,
        }
    }

    fn failed(&self) -> bool {
        self.read().is_some_and(|r| matches!(r.after, After::Failed { .. }))
    }
}

/// A passage asked for without its singer ([`Songs::apart`]).
struct Aside {
    id: ItemKey,
    /// Of the bytes it is worked out from ([`Songs::source_key`]).
    key: Option<String>,
    passage: Arc<Passage>,
    asked_ms: i64,
    /// It is being worked out.
    taken: bool,
}

/// The passage of a mix from `start_us` on the player's clock, in `slot`, asked for once that is near. `busy`: another is
/// being worked out. One no mix needs any more is given up.
fn work_out<S: Songs>(slot: &mut Option<Aside>, wanted: Option<(&ItemKey, Spans, i64)>, busy: bool, (now, at_us): (i64, i64), tracks: &mut S) {
    slot.take_if(|a| wanted.as_ref().is_none_or(|(id, spans, _)| a.id != **id || !a.passage.holds(spans)));
    let Some((id, spans, start_us)) = wanted else { return };
    if slot.as_ref().is_some_and(|a| a.at_work() || now < a.asked_ms + APART_AGAIN_MS) {
        return;
    }
    if let Some(a) = slot.as_mut().filter(|a| a.taken) {
        a.asked_ms = now;
        // Worked out, or its bytes ran out: again only from another copy of the song, a download that came in between.
        if a.key == tracks.source_key(&a.id) {
            return;
        }
        *slot = None;
    }
    if busy || start_us - at_us > APART_AHEAD_US {
        return;
    }
    let a = slot.get_or_insert_with(|| Aside { id: id.clone(), key: None, passage: Passage::new(spans.passage()), asked_ms: now, taken: false });
    (a.key, a.asked_ms) = (tracks.source_key(&a.id), now);
    a.taken = tracks.apart(&a.id, &a.passage);
}

impl Aside {
    fn at_work(&self) -> bool {
        self.taken && self.passage.done().is_none()
    }
}

/// The player: a queue, one song read at a time, and the transition engine in front of the output.
/// Every engine call goes through [`Fed`] with the player's clock.
pub struct Player<S: Songs, T: Track, A: App, Q: Queue> {
    pub now_ms: i64,
    pub engine: TransitionEngine,
    pub burst: Burst,
    pub sink: Sink<T>,
    pub app: A,
    pub queue: Known<Q>,
    pub tracks: S,
    pub tracker: HeardTracker,
    /// Measure upcoming songs whenever the queue moves (with AutoMix on).
    pub measure_on_move: bool,
    /// The app still has a nonempty window to check when songs arrive on disk.
    measuring: bool,
    /// ReplayGain off (bit-perfect output). Call [`Player::gain_changed`] after changing it.
    pub gain_off: bool,
    /// Maximum gain: 1 unless float output with the limiter allows boosting (`nori_player::gain`).
    pub gain_max: f32,
    head: Head<S::Reading>,
    /// The next song to prefetch ([`Songs::upcoming`]) and the queue entry whose reader must
    /// have its bytes first ([`Player::fetch_when_free`]).
    upcoming: Option<ItemKey>,
    fetch_after: Option<u64>,
    /// The next song's opening, and the ending of the one read.
    apart: Option<Aside>,
    ending: Option<Aside>,
    /// Where the song being read started; cleared once the clock passes it (audio is audible).
    heard_from: Option<Mark>,
    /// Where playing went on from a pause; cleared once the clock passes it, behind the output's latency.
    resumed_at: Option<Mark>,
    periods: Vec<Period>,
    mode: Mode,
    /// Renderer position: from a seek or start, then from the engine once the output has a clock.
    position_us: Option<i64>,
    /// When `position_us` was read or set: a turn reads it before it renders, which takes a while.
    placed_at: Moment,
    current: Option<usize>,
    /// Song changes with their time; the platform drains them.
    pub changes: Vec<(i64, usize)>,
    /// Failed songs (id, reason); the platform drains them.
    pub failures: Vec<(ItemKey, PlaybackError, String)>,
    pub errors: ErrorRun,
    /// Stop at the end of this song ([`Player::pause_at_end`]).
    stop_after: Option<usize>,
    /// The last turn hit [`BUFFERS_PER_TURN`] with the output still taking.
    hungry: bool,
    /// Start of the stream the clock is in; a new stream of the same song is a repeat-one loop.
    heard_period: Option<i64>,
    /// The serial of the stream the clock is in, and the last serial given.
    on_serial: Option<u64>,
    serials: u64,
    /// Repeat-one loops heard.
    pub loops: u32,
    /// Queue entries as last seen, to map indexes across edits.
    seqs: Arc<Vec<u64>>,
    /// Plugins' song-slot stages, made for each song read.
    song_stages: Vec<StageSpec>,
    /// What plugins make of the songs read, and made.
    preparing: Option<Arc<dyn Preparing>>,
    /// What the stages read of each stream's song, by its serial, while there are stages.
    facts: Vec<(u64, Arc<SongFacts>)>,
    /// Actual file facts of each opened stream, by its serial and song.
    file_qualities: Vec<(u64, ItemKey, crate::types::FileQuality)>,
}

impl<S: Songs, T: Track, A: App, Q: Queue> Player<S, T, A, Q> {
    /// A player over `queue`, idle, writing into `track` through the deep buffer.
    pub fn build(tracks: S, queue: Q, app: A, track: T) -> Self {
        let mut p = Player {
            now_ms: 1_000,
            engine: TransitionEngine::new(),
            burst: Burst::default(),
            sink: Sink::new(BUFFER_US, ChainSettings::default(), track),
            app,
            queue: Known::new(queue),
            tracks,
            tracker: HeardTracker::new(),
            measure_on_move: true,
            measuring: false,
            gain_off: false,
            gain_max: 1.0,
            head: Head::Idle,
            upcoming: None,
            fetch_after: None,
            apart: None,
            ending: None,
            heard_from: None,
            resumed_at: None,
            periods: Vec::new(),
            mode: Mode::Paused,
            position_us: None,
            placed_at: Moment::now(),
            current: None,
            changes: Vec::new(),
            failures: Vec::new(),
            errors: ErrorRun::new(),
            stop_after: None,
            hungry: false,
            heard_period: None,
            on_serial: None,
            serials: 0,
            loops: 0,
            seqs: Arc::default(),
            song_stages: Vec::new(),
            preparing: None,
            facts: Vec::new(),
            file_qualities: Vec::new(),
        };
        p.engine.follow_rate = true;
        p.seqs = p.queue.read(|q| q.seqs().clone());
        p.sync_queue();
        p
    }

    /// The id at list index `i`.
    pub fn id_at(&self, i: usize) -> ItemKey {
        self.queue.read(|q| q.ids()[i].clone())
    }

    fn next_of(&self, i: usize) -> Option<usize> {
        self.queue.next_playable(i, self.stop_after)
    }

    /// Stops at the end of the current song (sleep timer), as at the end of the queue; [`Player::ended`]
    /// reports it. Cleared by `false` or the next jump.
    pub fn pause_at_end(&mut self, on: bool) {
        let Some(c) = self.current.filter(|_| on) else {
            if let Some(i) = self.stop_after.take().filter(|_| !self.engine.holding()) {
                self.may_part_again(i);
                self.replan();
            }
            return;
        };
        // Reading a later stream, possibly another pass of this entry: leave only this one's ending.
        if self.reads_past(c) {
            let at = self.position_ms();
            self.jump(c, at);
        }
        self.stop_after = Some(c);
        // Nothing comes in to sing over its ending.
        if self.ending_at_hand(c) {
            let id = self.id_at(c);
            self.app.parting(&id, self.seqs[c], Parting::Refused);
            self.replan_ending();
        }
    }

    /// [`Player::pause_at_end`] with nothing heard of it: what was read past the song is dropped where it ends.
    /// False if the output can no longer replace that.
    pub fn end_with_current(&mut self) -> bool {
        let Some(c) = self.current else { return false };
        if !self.reads_past(c) {
            self.pause_at_end(true);
            return true;
        }
        self.stop_after = Some(c);
        self.replan_ending();
        if !self.ends_with_current() {
            self.pause_at_end(false);
            return false;
        }
        true
    }

    /// The song heard is the one stopped after, and nothing read past it is to be heard.
    pub fn ends_with_current(&self) -> bool {
        self.current.is_some_and(|c| self.stop_after == Some(c) && (!self.reads_past(c) || self.head.read().is_some_and(|r| r.remaking.is_some())))
    }

    /// Reading a later stream than song `c`'s heard, possibly another pass of the same entry.
    fn reads_past(&self, c: usize) -> bool {
        self.head.reader().is_some_and(|r| r.index != c || self.clock_period().is_some_and(|p| p.offset_us != r.offset_us))
    }

    /// The song [`Player::pause_at_end`] stops after.
    pub fn stopping_after(&self) -> Option<usize> {
        self.stop_after
    }

    /// Calls into the engine with the output fed in bursts, on the player's clock.
    fn call<R>(&mut self, f: impl FnOnce(&mut TransitionEngine, &mut Fed<'_, Sink<T>>, &mut A) -> R) -> R {
        self.app.clock(self.now_ms);
        let mut fed = Fed::new(&mut self.sink, &mut self.burst, self.now_ms);
        f(&mut self.engine, &mut fed, &mut self.app)
    }

    fn configure(&mut self, i: usize, serial: u64, format: Format) {
        let s = StreamFormat { id: StreamId { song: self.id_at(i), seq: self.seq_at(i), serial }, format };
        self.call(|e, d, a| e.configure(d, a, s));
    }

    fn new_serial(&mut self) -> u64 {
        self.serials += 1;
        self.serials
    }

    /// The output clock's stream. The reader can be several passes ahead under repeat.
    fn clock_period(&self) -> Option<&Period> {
        let serial = self.on_serial?;
        self.periods.iter().find(|p| p.serial == serial)
    }

    /// Prefer the pass the clock is in when the same entry has already been read again.
    fn period_at(&self, i: usize) -> Option<&Period> {
        self.clock_period().filter(|p| p.index == i).or_else(|| self.periods.iter().rev().find(|p| p.index == i))
    }

    fn retain_periods(&mut self, keep: impl Fn(u64) -> bool) {
        self.periods.retain(|p| keep(p.serial));
        self.facts.retain(|(s, _)| keep(*s));
        self.file_qualities.retain(|(s, ..)| keep(*s));
    }

    fn serial_at(&self, i: usize) -> Option<u64> {
        self.period_at(i).map(|p| p.serial)
    }

    /// Starts reading song `i` (opened as `r`) from `from_ms` at `offset_us`, after a flush: now if
    /// ready, else once it is.
    fn begin(&mut self, i: usize, from_ms: i64, offset_us: i64, r: Entry<OpenResult<S::Reading>>) {
        self.head = Head::Idle;
        // A seek within the same song keeps its stream's identity.
        let serial = self.serial_at(i).unwrap_or_else(|| self.new_serial());
        self.periods.clear();
        self.periods.push(Period { index: i, seq: self.seq_at(i), boundary_us: offset_us, offset_us, duration_us: 0, gain: 1.0, serial, mix_in_ms: None });
        self.on_serial = Some(serial);
        self.facts.clear();
        self.file_qualities.clear();
        self.place(offset_us + from_ms * 1000);
        self.resumed_at = None;
        self.heard_period = None;
        self.head = Head::Opening(Opening { index: i, from_ms, offset_us, r, alone: false });
        if !self.opened() { return; }
        self.set_current(i);
        self.may_part_again(i);
        // The queue window and stored analyses are ready even if the decoder has no audio yet.
        if matches!(self.head, Head::Opening(_)) {
            let stream = StreamId { song: self.id_at(i), seq: self.seq_at(i), serial };
            self.call(|e, _, a| e.plan_opening(a, stream));
        } else {
            self.replan();
        }
    }

    /// Starts reading the opening song once it is ready.
    fn opened(&mut self) -> bool {
        let Head::Opening(o) = &mut self.head else { return true };
        let Some(r) = o.r.resolve(&mut o.from_ms, |id, ms, patience| self.tracks.open(id, ms, patience)) else { return true };
        if r.as_mut().is_ok_and(|r| !r.ready()) { return true; }
        let Head::Opening(o) = std::mem::replace(&mut self.head, Head::Idle) else { unreachable!("matched above") };
        match o.r {
            Entry::Open(Ok(r)) => self.start_reading(o.index, o.from_ms, o.offset_us, r),
            Entry::Open(Err((kind, why))) => { self.fail(o.index, kind, why, None); false }
            Entry::Waiting { .. } => unreachable!(),
        }
    }

    /// The plan out of the playing song is asked for again.
    pub fn replan(&mut self) {
        let reader = self.head.reader();
        let read_us = reader.map_or(0, |r| r.r.at_us());
        let next = reader.map(|r| r.index).or(self.current).filter(|&i| i < self.seqs.len()).and_then(|i| self.next_of(i)).map(|n| self.id_at(n));
        self.call(|e, _, a| e.replan(a, read_us, next.as_ref()));
    }

    /// The plan out of the audible song is asked for again (settings, an analysis or the queue changed).
    /// If its ending was made otherwise and can still change, it is made again from where the old and
    /// new endings part. A mix already audible plays out as it began.
    pub fn replan_ending(&mut self) {
        if self.playing() {
            self.follow_clock();
        }
        self.replan();
        if self.mixing() {
            return;
        }
        let Some((cur, at_ms)) = self.ear() else { return };
        let Some(period) = self.period_at(cur).copied() else { return };
        // Between a queue replacement and its jump, this index can name an unrequested song.
        let seq = self.seq_at(cur);
        if period.seq != seq { return }
        let id = self.id_at(cur);
        // Read on gaplessly into a song that no longer follows.
        let astray = self.read_astray(period);
        self.app.clock(self.now_ms);
        // Made as it still is to be: its passage may be gone by now, the next song's ending being next.
        let plan = match self.engine.plans.ask(&mut self.app, &id, seq) {
            Planning::Made(plan) => plan,
            // A song that no longer follows is not played for want of a plan. The rest waits for the answer.
            Planning::Working if astray => None,
            Planning::Working => return,
        };
        if !astray && self.ending_made(period, plan.as_ref().map(|p| p.out_start_us())) == Some(plan) {
            return;
        }
        let plan = match self.engine.plan_out_of(&mut self.app, &id, seq) {
            Planning::Made(plan) => plan,
            Planning::Working if astray => None,
            Planning::Working => return,
        };
        let made = match self.ending_made(period, plan.as_ref().map(|p| p.out_start_us())) {
            Some(made) => made,
            None if astray => None,
            None => return,
        };
        if made == plan && !astray {
            return;
        }
        let starts = [&made, &plan].map(|p| p.as_ref().map(|p| p.out_start_us()));
        let part_us = starts.into_iter().flatten().min().unwrap_or(period.duration_us).min(period.duration_us);
        let said = |p: &Option<crate::engine::Plan>| p.as_ref().map_or("gapless".to_string(), |p| format!("a mix from {} ms", p.out_start_us() / 1000));
        let why = if astray { "another song follows it now".to_string() } else { format!("{} now, {} as it was made", said(&plan), said(&made)) };
        self.app.log(&format!("the ending of {id} is made again from {} ms: {why}", part_us / 1000));
        if part_us / 1000 <= at_ms {
            let settled = plan.is_none_or(|p| !p.awaits_analysis);
            return self.stays(cur, part_us / 1000, settled);
        }
        self.remake_from(period, part_us / 1000, false);
    }

    /// The ending of song `cur`, asked to be made again from `ms`, plays as it was made: the planner hears of it, for all
    /// who go by its plans (a jam's guests). `settled`: no analysis is to come that would ask again.
    fn stays(&mut self, cur: usize, ms: i64, settled: bool) {
        let (id, seq) = (self.id_at(cur), self.seq_at(cur));
        self.app.log(&format!("{id} is not made again from {ms} ms: it plays as it was made"));
        // By a leader's plans the planner here has no say.
        let own = matches!(self.engine.plans, Plans::Own);
        if let (Some(serial), true) = (self.serial_at(cur), settled) {
            self.engine.settle(serial);
        }
        if let Some(plan) = self.serial_at(cur).filter(|_| own).and_then(|s| self.engine.ends_by(s)) {
            self.app.ends_by(&id, seq, plan);
        }
    }

    /// Opens the song again at `ms`, to read on from there once it is open ([`Player::remade`]).
    fn remake_from(&mut self, period: Period, ms: i64, alone: bool) {
        let Period { index: i, offset_us, .. } = period;
        let id = self.id_at(i);
        let Some(read) = self.head.read_mut() else { return };
        match self.tracks.open(&id, ms, Patience::Full) {
            Ok(r) => read.remaking = Some(Opening { index: i, from_ms: ms, offset_us, r, alone }),
            Err((_, why)) => {
                self.app.log(&format!("{id} would not open again: {why}"));
                self.stays(i, ms, false);
            }
        }
        self.remade();
    }

    /// The song opened again is open: the output from there on is dropped, if the output can still
    /// replace it, and the song read on from there for the transition engine to make what follows.
    fn remade(&mut self) {
        let Some(read) = self.head.read_mut() else { return };
        if !read.remaking.as_mut().is_some_and(|o| o.r.ready()) {
            return;
        }
        let o = read.remaking.take().expect("checked");
        let Some(period) = self.periods.iter().rev().find(|p| p.offset_us == o.offset_us).copied() else { return };
        let format = o.r.format();
        let frame = o.from_ms * format.rate as i64 / 1000;
        let pts = o.offset_us + frame * 1_000_000 / format.rate as i64;
        if o.r.error().is_some() || self.sink.format != Some(format) || !self.sink.cut_at(pts) {
            return self.stays(o.index, o.from_ms, false);
        }
        self.call(|e, _, a| e.flush(a));
        self.burst.restart();
        self.retain_periods(|s| s <= period.serial);
        self.sink.track.source_bits(o.r.bits());
        let song = self.facts_for(period.serial);
        let stages = SongStages::new(&self.song_stages, self.sink.settings().around, &song, format);
        let in_step = o.r.in_step();
        // Read again: its tap heard it the first time.
        self.head = Head::Reading(Read { reader: Reader::new(o.index, self.seq_at(o.index), o.offset_us, o.r, stages, None), after: After::Unopened, remaking: None });
        self.configure(o.index, period.serial, format);
        self.engine.set_output_stream_offset_us(o.offset_us);
        self.engine.set_gain(period.gain);
        self.engine.set_song(song);
        if !in_step {
            self.drop_ending();
        }
        if o.alone {
            self.engine.let_go();
        } else {
            // Known before the first buffer, which may be without its singer already.
            self.replan();
        }
    }

    /// Starts reading ready song `i`; false when it reports an error.
    fn start_reading(&mut self, i: usize, from_ms: i64, offset_us: i64, mut r: S::Reading) -> bool {
        if let Some((kind, why)) = r.error() {
            match r.take_alternate() {
                Some(copy) => self.give_up(i, from_ms, kind, why, false, Some(copy)),
                None => self.fail(i, kind, why, None),
            }
            return false;
        }
        let (format, duration_us, file_quality, in_step) = (r.format(), r.duration_us(), r.file_quality(), r.in_step());
        self.sink.track.source_bits(r.bits());
        let gain = self.song_gain(i);
        // The stream was announced by begin, possibly before any bytes arrived.
        let period = &mut self.periods[0];
        (period.duration_us, period.gain) = (duration_us, gain);
        let serial = period.serial;
        if let Some(fq) = file_quality {
            self.file_qualities.push((serial, self.id_at(i), fq));
        }
        let song = self.tell(i, serial, gain, from_ms);
        let reader = self.reader(i, offset_us, r, &song, from_ms);
        self.head = Head::Reading(Read { reader, after: After::Unopened, remaking: None });
        self.place(offset_us + from_ms * 1000);
        self.heard_from = self.position_us.map(|at_us| Mark { at_us, period_us: offset_us });
        self.configure(i, serial, format);
        self.engine.set_output_stream_offset_us(offset_us);
        self.engine.set_gain(gain);
        self.engine.set_song(song);
        if !in_step {
            self.drop_ending();
        }
        true
    }

    /// A reader of song `i` (opened as `r` from `from_ms`) through the song slot's stages, heard by
    /// the plugins' tap.
    fn reader(&mut self, i: usize, offset_us: i64, r: S::Reading, song: &Arc<SongFacts>, from_ms: i64) -> Reader<S::Reading> {
        let format = r.format();
        let stages = SongStages::new(&self.song_stages, self.sink.settings().around, song, format);
        let id = self.id_at(i);
        let tap = self.preparing.as_ref().and_then(|p| p.tap(&id, format, (from_ms.max(0) * format.rate as i64 / 1000) as u64));
        Reader::new(i, self.seq_at(i), offset_us, r, stages, tap)
    }

    /// Whether any stage reads songs' facts.
    fn told(&self) -> bool {
        !self.song_stages.is_empty() || !self.sink.settings().stages.is_empty() || self.sink.track.marks_songs()
    }

    /// What the stages read of song `i`, played at `gain` as stream `serial` from `from_ms` in it; kept
    /// for it.
    fn tell(&mut self, i: usize, serial: u64, gain: f32, from_ms: i64) -> Arc<SongFacts> {
        if !self.told() {
            return no_facts();
        }
        let id = self.id_at(i);
        let facts = Arc::new(SongFacts {
            id: Some(id.clone()),
            gain_db: Some(20.0 * gain.max(1e-6).log10()),
            loudness_lufs: self.app.loudness(&id),
            prepared: self.preparing.as_ref().map(|p| p.prepared(&id)).unwrap_or_default(),
            from_ms,
        });
        self.facts.retain(|(s, _)| *s != serial);
        self.facts.push((serial, facts.clone()));
        facts
    }

    /// What was told of stream `serial`.
    fn facts_for(&self, serial: u64) -> Arc<SongFacts> {
        self.facts.iter().find(|(s, _)| *s == serial).map_or_else(no_facts, |(_, f)| f.clone())
    }

    /// Plugins' song-slot stages from the next buffer read on; a song read later is read through them.
    pub fn set_song_stages(&mut self, specs: Vec<StageSpec>) {
        if self.song_stages == specs {
            return;
        }
        self.song_stages = specs;
        let around = self.sink.settings().around;
        if let Some(s) = self.head.reader_mut().and_then(|r| r.stages.as_mut()) {
            s.apply(&self.song_stages, around);
        }
        if !self.song_stages.is_empty() {
            self.drop_ending();
        }
    }

    /// What plugins make of songs as they are read, from the next song read.
    pub fn set_preparing(&mut self, preparing: Option<Arc<dyn Preparing>>) {
        self.preparing = preparing;
    }

    /// Plugins made more of the songs played (their prepared data came): what the stages read of
    /// them changes from the first frame the output can still replace.
    pub fn facts_changed(&mut self) {
        for k in 0..self.periods.len() {
            let Period { index: i, serial, gain, offset_us, .. } = self.periods[k];
            let Some(was) = self.facts.iter().find(|(s, _)| *s == serial).map(|(_, f)| f.clone()) else { continue };
            let now = self.tell(i, serial, gain, was.from_ms);
            if *now == *was {
                self.facts.retain(|(s, _)| *s != serial);
                self.facts.push((serial, was));
                continue;
            }
            self.engine.retell(&was, &now);
            if let Some((input, output)) = self.sink.retell(&was, &now) {
                self.app.spliced("song's facts", Splice { input, output });
            }
            if let Some(s) = self.head.reader_mut().filter(|r| r.offset_us == offset_us).and_then(|r| r.stages.as_mut()) {
                s.song(&now);
            }
        }
        self.burst.restart();
        self.sink.fill();
    }

    /// Song `i`'s ReplayGain, or 1 when gain is off.
    fn song_gain(&mut self, i: usize) -> f32 {
        if self.gain_off {
            return 1.0;
        }
        let Player { queue, app, .. } = self;
        queue.read(|q| app.gain(q, i)).min(self.gain_max)
    }

    /// ReplayGain settings changed: the output is made again at the new levels from the first frame the
    /// track can still replace, and the song being read from its next buffer.
    pub fn gain_changed(&mut self) {
        let mut ranges = Vec::new();
        for k in 0..self.periods.len() {
            let p = self.periods[k];
            let gain = self.song_gain(p.index);
            if gain != p.gain && p.gain > 0.0 {
                let to = self.periods.get(k + 1).map_or(i64::MAX, |n| n.boundary_us);
                ranges.push((p.boundary_us..to, gain / p.gain));
                self.engine.rescale(p.offset_us, gain / p.gain);
            }
            self.periods[k].gain = gain;
        }
        if !ranges.is_empty() {
            if let Some((input, output)) = self.sink.rescale(&ranges) {
                self.app.spliced("gain", Splice { input, output });
            }
            self.burst.restart();
            self.sink.fill();
        }
        if let Some(i) = self.head.reader().map(|r| r.index) {
            let gain = match self.periods.iter().rev().find(|p| p.index == i) {
                Some(p) => p.gain,
                None => self.song_gain(i),
            };
            self.engine.set_gain(gain);
        }
    }

    /// A timeline offset past everything handed out so far.
    fn fresh_offset(&self) -> i64 {
        self.periods.iter().map(|p| p.offset_us + p.duration_us).max().unwrap_or(BASE_OFFSET_US - 1_000_000) + 1_000_000
    }

    /// Plays queue index `i` from its start.
    #[cfg(any(test, feature = "synth"))]
    pub fn play_from(&mut self, i: usize) {
        self.jump(i, 0);
        self.resume();
    }

    /// Moves to list index `i` (or the first playable after it) at `from_ms`; play state unchanged.
    pub fn jump(&mut self, i: usize, from_ms: i64) {
        self.jump_with(i, from_ms, Patience::Full);
    }

    /// [`Player::jump`], the song's server waited for as `patience` says.
    pub fn jump_with(&mut self, i: usize, from_ms: i64, patience: Patience) {
        self.open_entry(i, from_ms, patience, true);
    }

    pub fn open_entry(&mut self, i: usize, from_ms: i64, patience: Patience, resume: bool) {
        self.jump_opened(i, from_ms, None, patience, resume);
    }

    /// Opens the outgoing loop at its source start and resumes its transition phase.
    pub fn resume_mix(&mut self, i: usize, from_ms: i64, phase_us: i64) {
        self.jump(i, from_ms);
        self.engine.land_in_mix(phase_us);
    }
    /// [`Player::jump`] reusing a reading opened ahead (id, reading, opened-at ms) if it is that song
    /// and can reach `from_ms` ([`taken_from`]); otherwise the song is reopened.
    pub fn jump_from(&mut self, i: usize, from_ms: i64, opened: (ItemKey, S::Reading, i64)) {
        self.jump_opened(i, from_ms, Some(opened), Patience::Full, false);
    }

    /// Another output plays the queue from now: playback no longer stands at the song it stopped at.
    pub fn handed_over(&mut self) {
        if matches!(self.head, Head::Stopped { .. }) {
            self.head = Head::Idle;
        }
    }

    fn jump_opened(&mut self, i: usize, from_ms: i64, opened: Option<(ItemKey, S::Reading, i64)>, patience: Patience, resume: bool) {
        self.stop_after = None;
        let i = self.queue.playable(i);
        let id = self.id_at(i);
        if resume && from_ms == 0 && opened.is_none() {
            let entry = Entry::new(&mut self.tracks, &id, patience, |t| t.open(&id, 0, patience));
            return match entry {
                Entry::Open(Err((kind, why))) => self.fail(i, kind, why, None),
                _ => self.start_entry(i, 0, entry),
            };
        }
        let r = match opened.filter(|o| o.0 == id).and_then(|(_, r, at)| taken_from(r, at, from_ms)) {
            Some((r, from)) => Ok((r, from)),
            None => self.tracks.open(&id, from_ms, patience).map(|r| (r, from_ms)),
        };
        let (r, from_ms) = match r {
            Ok(r) => r,
            Err((kind, why)) => return self.fail(i, kind, why, None),
        };
        self.start_opened(i, from_ms, r);
    }

    fn start_opened(&mut self, i: usize, from_ms: i64, r: S::Reading) {
        self.start_entry(i, from_ms, Entry::Open(Ok(r)));
    }

    fn start_entry(&mut self, i: usize, from_ms: i64, r: Entry<OpenResult<S::Reading>>) {
        let offset = self.fresh_offset();
        self.call(|e, _, a| e.flush(a));
        self.burst.restart();
        self.sink.flush();
        self.queue.moved_to(i);
        self.begin(i, from_ms, offset, r);
    }

    /// Plays on. From a pause, like a start, the place is unheard until the output's clock passes it.
    /// Stopped at a failed song there is nothing to play on: it stays stopped.
    pub fn resume(&mut self) {
        if matches!(self.head, Head::Stopped { .. }) {
            return;
        }
        let from_silence = !self.playing();
        self.burst.restart();
        self.sink.play();
        self.mode = Mode::Playing;
        self.follow_clock();
        if from_silence {
            let period = self.clock_period();
            self.resumed_at = self.position_us.zip(period).map(|(at_us, p)| Mark { at_us, period_us: p.boundary_us });
            self.ask_again_ahead();
        }
    }

    /// The next song failed opened ahead, before a pause that may have lasted minutes: its server is asked
    /// once more, at its turn. The song read failing itself stays failed.
    fn ask_again_ahead(&mut self) {
        let Player { head, tracks, queue, .. } = self;
        let Some(read) = head.read_mut() else { return };
        let After::Failed { index: n, .. } = read.after else { return };
        if read.reader.r.error().is_some() {
            return;
        }
        read.after = open_next(tracks, &queue.read(|q| q.ids()[n].clone()), n, read.reader.index, Patience::Short);
    }

    /// Updates the clock for commands between render turns.
    /// Sets the time, and while playing reads the place from the output's clock: the last turn may have
    /// been a burst ago, and what is done now (a pause, a report) goes from where the music is.
    pub fn clock(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        if self.playing() {
            self.follow_clock();
        }
    }

    /// Pauses; music made ready while paused ([`Player::prime`]) goes on being made.
    pub fn pause(&mut self) {
        // The last turn may have been a burst ago.
        if self.playing() {
            self.follow_clock();
        }
        self.burst.restart();
        self.sink.pause();
        self.stop_playing();
    }

    /// Pauses, and makes the music ready while paused for a start at a set moment ([`Player::resume`]).
    pub fn prime(&mut self) {
        self.pause();
        self.mode = Mode::Priming;
    }

    /// No music is made ready any more; playing goes on.
    pub fn unprime(&mut self) {
        if self.mode == Mode::Priming {
            self.mode = Mode::Paused;
        }
    }

    fn stop_playing(&mut self) {
        if self.mode == Mode::Playing {
            self.mode = Mode::Paused;
        }
    }

    pub fn playing(&self) -> bool {
        self.mode == Mode::Playing
    }

    /// Music is made while paused, ready for a start at a set moment ([`Player::prime`]).
    pub fn priming(&self) -> bool {
        self.mode == Mode::Priming
    }

    /// Frees everything a long pause does not need and returns (queue index, ms) to [`Player::jump`]
    /// back to.
    pub fn release(&mut self) -> Option<(usize, i64)> {
        let ended = self.sink.source_ended();
        if let Some(now) = self.call(|e, d, a| e.position_us(d, a, ended)) {
            self.place(now);
        }
        // The reader can be a whole mix ahead of the paused output.
        let at = self.ear();
        self.call(|e, _, a| e.reset(a));
        (self.apart, self.ending) = (None, None);
        self.burst.restart();
        self.sink.reset();
        if !matches!(self.head, Head::Stopped { .. }) {
            self.head = Head::Idle;
        }
        at
    }

    /// Next, as the button does it.
    pub fn next_song(&mut self) -> bool {
        match self.queue.read(Playlist::next) {
            Some(n) => {
                self.jump(n, 0);
                true
            }
            None => false,
        }
    }

    /// Previous, as the button does it.
    pub fn previous(&mut self) -> bool {
        match self.queue.read(Playlist::previous) {
            Some(n) => {
                self.jump(n, 0);
                true
            }
            None => false,
        }
    }

    /// Seeks in the current song: flushes and rereads on the same timeline (announcing the song again).
    pub fn seek(&mut self, ms: i64) {
        // The song the seek bar shows: in a mix, the outgoing one until the takeover.
        let Some(i) = self.bar().index.or(self.current) else { return };
        let offset = self.period_at(i).map_or_else(|| self.fresh_offset(), |p| p.offset_us);
        let r = match self.tracks.open(&self.id_at(i), ms, Patience::Full) {
            Ok(r) => r,
            Err((kind, why)) => return self.fail(i, kind, why, None),
        };
        self.call(|e, _, a| e.flush(a));
        self.burst.restart();
        self.sink.flush();
        self.begin(i, ms, offset, Entry::Open(Ok(r)));
    }

    /// New chain settings, heard from the first frame the output can still replace.
    pub fn set_chain(&mut self, settings: ChainSettings) {
        if *self.sink.settings() == settings {
            return;
        }
        let ear = self.sink.ear();
        if let Some((input, output)) = self.sink.change(settings) {
            self.app.spliced("chain", Splice { input, output });
            // In place; a device that drops what it holds says when its change is heard itself.
            if let Some((heard, rate)) = ear.filter(|&(heard, _)| output > heard) {
                self.app.log(&format!("the change is heard after {} ms", (output - heard) * 1000 / rate.max(1) as u64));
            }
        }
        self.burst.restart();
        self.sink.fill();
    }

    /// The output made again from the first frame it can still replace, for a change in the track.
    pub fn remake(&mut self) {
        if let Some((input, output)) = self.sink.remake() {
            self.app.spliced("track", Splice { input, output });
        }
        self.burst.restart();
        self.sink.fill();
    }

    /// The output made again from the ear, the same, for a track that wants it so; false if there is nothing
    /// to make it of.
    pub fn again(&mut self) -> bool {
        let made = self.sink.again().is_some();
        self.burst.restart();
        self.sink.fill();
        made
    }

    /// Speed and pitch as set.
    pub fn speed(&self) -> (f32, f32) {
        let s = self.sink.settings();
        (s.speed, s.pitch)
    }

    /// Has the app measure upcoming songs, then replans.
    pub fn measure_ahead(&mut self) {
        if self.refresh_measurements() {
            self.replan();
        }
    }

    /// Sends the current measurement window without replanning. An empty
    /// window stops earlier work. Returns whether any songs were requested.
    pub fn refresh_measurements(&mut self) -> bool {
        let n = measure_ahead(!self.seqs.is_empty() && self.app.auto_mix());
        let ids = if n == 0 {
            Vec::new()
        } else {
            self.queue.read(|q| q.upcoming().take(n).map(|i| q.ids()[i].clone()).collect())
        };
        if self.measuring || !ids.is_empty() {
            self.app.measure_ahead(&mut self.tracks, &ids);
        }
        self.measuring = !ids.is_empty();
        self.measuring
    }

    /// A selection or shuffle can change the next pair before playback starts.
    pub fn refresh_parked_measurements(&mut self) {
        if self.measuring {
            self.refresh_measurements();
        }
    }

    /// Song `i` failed where it was read up to.
    fn fail(&mut self, i: usize, kind: PlaybackError, why: String, alternate: Option<String>) {
        let ms = if self.current == Some(i) { self.position_ms() } else { 0 };
        self.give_up(i, ms, kind, why, false, alternate);
    }

    /// Treats song `i` as failed for `kind` at `ms` (skipped, or stopped at there, per the failure rules);
    /// nothing follows it when `last` (the sleep timer stops after it).
    pub fn give_up(&mut self, i: usize, ms: i64, kind: PlaybackError, why: String, last: bool, alternate: Option<String>) {
        let id = self.id_at(i);
        if !last && kind != PlaybackError::Output {
            if let Some(original) = alternate.and_then(|copy| self.tracks.original(&id, ms, &copy)) {
                // The same song continues. A jump would clear its end-of-song sleep timer.
                self.start_opened(i, ms, original);
                return;
            }
        }
        let next = if last { None } else { self.next_of(i) };
        let said = format!("{id} will not play ({why})");
        self.failures.push((id, kind, why));
        let decided = match self.app.on_error(kind, next.is_some()) {
            Some(d) => d,
            None => self.errors.failed(kind, false, false, next.is_some()),
        };
        match (decided, next) {
            (OnError::Skip, Some(n)) => {
                self.app.log(&format!("{said}: skipped"));
                self.jump_opened(n, 0, None, Patience::Short, true);
            }
            _ => {
                self.app.log(&format!("{said}: stopped"));
                let halt = match decided {
                    OnError::Bridge => Halt::Bridge,
                    OnError::Wait => Halt::Wait,
                    _ => Halt::Stop,
                };
                self.head = Head::Stopped { index: i, ms, halt };
                self.call(|e, _, a| e.reset(a));
                self.sink.flush();
                self.sink.pause();
                self.stop_playing();
            }
        }
    }

    /// The queue was edited. Indexes the player holds follow their entries; a song opened ahead that is
    /// no longer next is dropped.
    pub fn queue_changed(&mut self) {
        self.queue.take_edits();
        let seqs = self.queue.read(|q| q.seqs().clone());
        let old = std::mem::replace(&mut self.seqs, seqs);
        let edited = old != self.seqs;
        // Emptied (another server's profile taken up): nothing is left to play or to point at.
        if self.seqs.is_empty() && !old.is_empty() {
            self.pause();
            self.release();
            self.current = None;
            self.periods.clear();
            self.facts.clear();
            self.file_qualities.clear();
            self.stop_after = None;
            self.upcoming = None;
            self.fetch_after = None;
            self.refresh_measurements();
            self.sync_queue();
            self.replan();
            return;
        }
        // The song whose next is fetched ahead: once the current one has left the queue (a new queue, or
        // deleted), the queue's own current, where playback goes on.
        let mut ahead_of = self.current;
        if !old.is_empty() && edited {
            let queue_current = self.queue.read(|q| q.current());
            let new = &self.seqs;
            let moved = |i: usize| old.get(i).and_then(|s| new.iter().position(|n| n == s));
            let at = |i: usize| moved(i).unwrap_or_else(|| i.min(new.len().saturating_sub(1)));
            ahead_of = self.current.map(|c| moved(c).or(queue_current).unwrap_or_else(|| at(c)));
            self.current = self.current.map(at);
            match &mut self.head {
                Head::Reading(read) => {
                    read.reader.index = at(read.reader.index);
                    if let Some(o) = read.remaking.as_mut() {
                        match moved(o.index) {
                            Some(i) => o.index = i,
                            None => read.remaking = None,
                        }
                    }
                }
                // An opening takes its sequence when it becomes a reader. Never give it the
                // sequence of a replacement at the same index.
                Head::Opening(o) => match moved(o.index) {
                    Some(i) => o.index = i,
                    None => self.head = Head::Idle,
                },
                Head::Stopped { index, .. } => *index = at(*index),
                Head::Idle => {}
            }
            for p in self.periods.iter_mut() {
                p.index = at(p.index);
            }
            self.stop_after = self.stop_after.map(at);
        }
        // Prefetch and measure the new next song now, so its mix can be planned in time. Of a new queue
        // the song to start is asked for first: a jump there follows, and the two would share the network.
        let fetch = self.follow_order(ahead_of, edited.then_some(&old));
        self.replan();
        if fetch {
            self.fetch_when_free();
            if self.measure_on_move {
                self.measure_ahead();
            }
        } else if self.measuring && (ahead_of.is_none() || self.queue.read(|q| q.current()) != ahead_of) {
            // A paused selection can have a new successor even when the
            // audible reader still has the same song prefetched.
            self.refresh_measurements();
        }
    }

    /// Shuffle and repeat can change the next entry even when the list is unchanged. Discard its
    /// opening or failure if it no longer follows, and tell the caller whether a new prefetch is due.
    fn follow_order(&mut self, ahead_of: Option<usize>, old: Option<&[u64]>) -> bool {
        if let Some(read) = self.head.read_mut() {
            if let After::Failed { index, .. } | After::Opened { index, .. } = &mut read.after {
                let moved = old.map_or(Some(*index), |seqs| seqs.get(*index).and_then(|s| self.queue.read(|q| q.index_of(*s))));
                // A failure in the reader itself stays with it.
                let expected = if read.reader.r.error().is_some() { Some(read.reader.index) } else { self.queue.next_playable(read.reader.index, self.stop_after) };
                match moved.filter(|i| Some(*i) == expected) {
                    Some(i) => *index = i,
                    None => read.after = After::Unopened,
                }
            }
        }
        self.sync_queue();
        let Some(cur) = ahead_of else { return false };
        let next = self.queue.prefetch_after(cur, self.stop_after).map(|n| self.id_at(n));
        if old.is_none() && next == self.upcoming {
            return false;
        }
        self.upcoming = next;
        self.fetch_after = Some(self.seq_at(cur));
        true
    }

    /// The reader can be several songs ahead, or already back on the same entry under repeat.
    /// Check each buffered handoff from the audible pass, including entries since removed.
    fn read_astray(&self, period: Period) -> bool {
        self.periods.windows(2).any(|pair| {
            pair[0].serial >= period.serial && self.next_of(pair[0].index).map(|n| self.seq_at(n)) != Some(pair[1].seq)
        })
    }

    /// The queue entry at index `i` as last seen.
    fn seq_at(&self, i: usize) -> u64 {
        self.seqs[i]
    }

    /// The repeat mode (`playlist::REPEAT_*`) the client set on the queue; replans.
    pub fn set_repeat(&mut self, mode: u8) {
        let changed = self.queue.read(Playlist::repeat) != mode;
        self.queue.set_repeat(mode);
        self.follow_order(self.current, None);
        if changed && self.head.reader().is_some() {
            self.replan_ending();
        } else {
            self.replan();
        }
    }

    /// Sends the planner its window (previous song, then eight in play order, as the core's
    /// `Session::window`).
    fn sync_queue(&mut self) {
        let current = self.current;
        let (ids, seqs, shuffling) = self.queue.read(|q| {
            let repeat = q.repeat();
            let mut window = Vec::new();
            if let Some(c) = current.or(q.current()) {
                window.extend(q.previous_of(c, repeat));
                let mut at = Some(c);
                for _ in 0..8 {
                    let Some(i) = at else { break };
                    window.push(i);
                    at = q.next_of(i, repeat);
                }
            }
            let ids: Vec<ItemKey> = window.iter().map(|&i| q.ids()[i].clone()).collect();
            let seqs: Vec<u64> = window.iter().map(|&i| q.seqs()[i]).collect();
            (ids, seqs, q.shuffling())
        });
        self.app.window(&self.tracks, &ids, &seqs, shuffling);
    }

    fn set_current(&mut self, i: usize) {
        if self.current == Some(i) {
            return;
        }
        self.current = Some(i);
        self.queue.moved_to(i);
        self.changes.push((self.now_ms, i));
        self.sync_queue();
        self.upcoming = self.queue.prefetch_after(i, self.stop_after).map(|n| self.id_at(n));
        self.fetch_after = Some(self.seq_at(i));
        self.fetch_when_free();
    }

    /// Prefetches the song after the current one once the song read has its bytes ([`Reading::fetched`]):
    /// on a slow link they would share it. And once the one before is read, for its bytes to make way first.
    fn fetch_when_free(&mut self) {
        let Some(seq) = self.fetch_after.filter(|_| !self.engine.on_deck()) else { return };
        // Through a switch fade the old reader can still be running at the new song's index.
        let Some(r) = self.head.reader_mut() else { return };
        if r.seq != seq || !r.r.fetched() {
            return;
        }
        self.fetch_after = None;
        self.fetch_ahead();
    }

    /// Prefetches (and measures) the song after the current one.
    fn fetch_ahead(&mut self) {
        if let Some(id) = &self.upcoming {
            self.tracks.upcoming(id);
        }
        if self.measure_on_move {
            self.measure_ahead();
        }
    }

    /// The song whose stream the output's clock has reached.
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    /// The failed song playback stopped at, until the next jump.
    pub fn stopped_at(&self) -> Option<usize> {
        self.stopped_place().map(|(i, _)| i)
    }

    /// [`Player::stopped_at`], and the place in it heard last, ms.
    pub fn stopped_place(&self) -> Option<(usize, i64)> {
        match self.head {
            Head::Stopped { index, ms, .. } => Some((index, ms)),
            _ => None,
        }
    }

    /// Why playback stopped at [`Player::stopped_at`].
    pub fn stopped_for(&self) -> Option<Halt> {
        match self.head {
            Head::Stopped { halt, .. } => Some(halt),
            _ => None,
        }
    }

    pub fn current_id(&self) -> Option<ItemKey> {
        self.current.map(|i| self.id_at(i))
    }

    /// Actual file facts of the stream for song `i`, if it is of `id`: after a queue is
    /// replaced, the stream at `i` is the song before's until the new one opens.
    pub fn file_quality(&self, i: usize, id: &ItemKey) -> Option<&crate::types::FileQuality> {
        let serial = self.serial_at(i)?;
        self.file_qualities.iter().rev().find(|(s, of, _)| *s == serial && of == id).map(|(.., fq)| fq)
    }

    /// Position in the current song, ms.
    pub fn position_ms(&self) -> i64 {
        self.position_us() / 1000
    }

    /// When the position was read from the output's clock (or set by a start or seek).
    pub fn placed_at(&self) -> Moment {
        self.placed_at
    }

    fn place(&mut self, us: i64) {
        self.position_us = Some(us);
        self.placed_at = Moment::now();
    }

    /// Position in the current song, µs.
    pub fn position_us(&self) -> i64 {
        self.position_us.zip(self.clock_period()).map_or(0, |(pos, p)| pos - p.offset_us)
    }

    /// Song time until the clock reaches the next stream already handed out.
    pub fn until_next_song_us(&self) -> Option<i64> {
        let pos = self.position_us?;
        self.periods.iter().map(|p| p.boundary_us).filter(|&o| o > pos).min().map(|o| o - pos)
    }

    /// Time until what is heard changes within a mix or held ending, µs of song time: the takeover as
    /// the seek bar reckons it ([`crate::heard`]), or the transition engine's next change (with
    /// `song_only`, only a mix's start and end and a change of song).
    pub fn until_heard_changes_us(&self, song_only: bool) -> Option<i64> {
        let h = self.engine.heard();
        let takeover = match h.id {
            Some(_) => Some(h.until_us - h.us - (self.now_ms - h.at_ms) * 1000),
            None => h.from.map(|_| h.audible_us - self.position_ms() * 1000),
        };
        [self.engine.until_heard_changes_us(song_only), takeover.filter(|&u| u > 0)].into_iter().flatten().min()
    }

    /// The seek bar's song and position.
    pub fn bar(&mut self) -> Seen {
        let pos = self.position_ms();
        let now = PlayerNow { now_ms: self.now_ms, playing: self.playing(), on: self.on_serial, position_ms: pos };
        let periods = &self.periods;
        // Finding a successor can scan the shuffle order. Only an unannounced stream needs it.
        let after = || self.head.reader().and_then(|r| self.queue.next_playable(r.index, self.stop_after)).map(|n| (n, i64::MAX));
        let placed = |p: &Period| (p.index, if p.duration_us > 0 { p.duration_us / 1000 } else { i64::MAX });
        let find = |s: StreamAt| match s {
            StreamAt::Serial(s) => periods.iter().find(|p| p.serial == s).map(placed),
            StreamAt::After(s) => Period::after(periods, s).map(placed).or_else(after),
        };
        self.tracker.at(self.engine.heard(), now, &find)
    }

    /// What is audible now, per the engine.
    pub fn heard(&self) -> &Heard {
        self.engine.heard()
    }

    /// The queue entry whose ending is audible, including after the incoming song takes over.
    pub fn mix_from(&self) -> Option<usize> {
        if !self.mixing() {
            return None;
        }
        let serial = self.heard().from?;
        self.periods
            .iter()
            .find(|p| p.serial == serial)
            .map(|p| p.index)
    }

    /// The two queue entries in the audible transition, in playback order.
    pub fn mix_entries(&self) -> Option<[usize; 2]> {
        let from = self.mix_from()?;
        let to = Period::after(&self.periods, self.heard().from?).map(|p| p.index).or_else(|| self.next_of(from))?;
        Some([from, to])
    }

    /// Position of the outgoing side of the audible transition.
    pub fn mix_position_ms(&self) -> Option<i64> {
        self.engine.mix_position_us().map(|us| us / 1000)
    }

    /// The mix planned out of the song at queue `index`.
    pub fn mix_out(&self, index: usize) -> Option<crate::types::MixSpan> {
        self.engine.mix_out(self.serial_at(index)?)
    }

    /// Where the mix into this play of queue entry `index` ends, in song milliseconds.
    pub fn mix_in_ms(&self, index: usize) -> Option<i64> {
        self.period_at(index)?.mix_in_ms
    }

    /// Restore the entrance after reopening a released output, only for the same queue entry.
    pub fn restore_mix_in(&mut self, seq: u64, end_ms: i64) {
        if let Some(period) = self.periods.first_mut().filter(|p| p.seq == seq) {
            period.mix_in_ms = Some(end_ms);
        }
    }

    /// Whether the mix out of the audible song is made already and begins within `ms`.
    pub fn mix_begins_within(&mut self, ms: i64) -> bool {
        if self.playing() {
            self.follow_clock();
        }
        let Some((cur, at_ms)) = self.ear() else { return false };
        let made = self.serial_at(cur).and_then(|s| self.engine.made(s)).flatten();
        made.is_some_and(|plan| (0..=ms).contains(&(plan.out_start_us() / 1000 - at_ms)))
    }

    /// A mix is audible now.
    pub fn mixing(&self) -> bool {
        self.engine.heard().mixing
    }

    /// The audible song and position, ms, as of the last turn. During a held ending that is the
    /// previous song, although `current` has moved on.
    fn ear(&mut self) -> Option<(usize, i64)> {
        let current = self.current?;
        let seen = self.bar();
        Some(seen.index.map_or_else(|| (current, self.position_ms()), |i| (i, seen.ms)))
    }

    /// How this pass's ending was already made: `Some(plan)` once a hold began or its last buffer went
    /// out (`Some(None)`: gapless), also `Some(None)` while still reading it past `start_us`. `None`
    /// while a plan starting at `start_us` can still be taken up.
    fn ending_made(&self, period: Period, start_us: Option<i64>) -> Option<Option<crate::engine::Plan>> {
        let reading = self.head.reader().filter(|r| r.offset_us == period.offset_us);
        if let Some(made) = self.engine.made(period.serial) {
            if self.engine.holding() || reading.is_none() {
                return Some(made.cloned());
            }
        }
        let r = reading?;
        (start_us? < r.r.at_us()).then_some(None)
    }

    /// The last song has been read to its end and handed out.
    pub fn source_ended(&self) -> bool {
        self.sink.source_ended()
    }

    /// All of it was given to the output.
    pub fn given_out(&self) -> bool {
        self.sink.source_ended() && !self.sink.pending()
    }

    /// Everything has played.
    pub fn ended(&self) -> bool {
        self.sink.source_ended() && self.sink.drained()
    }

    /// The last turn hit its buffer budget with the output still taking: turn again at once.
    pub fn hungry(&self) -> bool {
        self.hungry
    }

    /// State summary for diagnostics.
    pub fn words(&self) -> String {
        let id = |i: usize| self.queue.read(|q| q.ids().get(i).map(ItemKey::to_string)).unwrap_or_else(|| "?".into());
        let mode = match self.mode {
            Mode::Paused => "paused",
            Mode::Priming => "priming",
            Mode::Playing => "playing",
        };
        let mut w = format!("{mode} on {}", self.current.map_or("nothing".into(), |i| format!("{i} ({})", id(i))));
        if self.position_us.is_some() {
            w.push_str(&format!(" at {} ms", self.position_ms()));
        }
        match &self.head {
            Head::Reading(read) => {
                let r = &read.reader;
                w.push_str(&format!("; reading {} ({}) at {} ms", r.index, id(r.index), r.r.at_us() / 1000));
                match r.bytes {
                    Bytes::Ended => w.push_str(", read to its end"),
                    Bytes::Missing => w.push_str(", waiting for its bytes"),
                    Bytes::Flowing => {}
                }
                if r.left() {
                    w.push_str(", a buffer in hand");
                }
                match &read.after {
                    After::Opened { index, waited, .. } => {
                        w.push_str(&format!("; next {index} ({}) opened", id(*index)));
                        if *waited {
                            w.push_str(", waiting for its bytes");
                        }
                    }
                    After::Failed { index: n, why, .. } => w.push_str(&format!("; {n} ({}) failed: {why}", id(*n))),
                    After::Unopened => {}
                }
            }
            Head::Opening(o) => w.push_str(&format!("; opening {} ({}) from {} ms", o.index, id(o.index), o.from_ms)),
            Head::Stopped { index, .. } => w.push_str(&format!("; stopped at {index}")),
            Head::Idle => w.push_str("; reading nothing"),
        }
        if let Some(n) = self.stop_after {
            w.push_str(&format!("; stopping after {n}"));
        }
        if self.sink.source_ended() {
            w.push_str("; the queue read to its end");
        }
        if self.hungry {
            w.push_str("; hungry");
        }
        w.push_str(&format!("; transition engine {}", self.engine.words()));
        w
    }

    /// The song being read or opening.
    pub fn reading_index(&self) -> Option<usize> {
        self.head.index()
    }

    /// Playing from a start, jump, seek or pause whose first sample the output's clock has not passed yet.
    pub fn unheard(&self) -> bool {
        // A deep device may still report the old song's latency as the new reader opens.
        matches!(self.head, Head::Opening(_)) || self.waiting_for_output()
    }

    /// The reader has opened and the output clock still needs to pass the start.
    pub fn waiting_for_output(&self) -> bool {
        self.heard_from.is_some() || self.resumed_at.is_some()
    }

    /// The song being read is waiting for bytes or still opening.
    pub fn starved(&self) -> bool {
        match &self.head {
            Head::Opening(_) => true,
            Head::Reading(read) => !read.reader.left() && read.reader.bytes == Bytes::Missing,
            _ => false,
        }
    }

    /// Reading is blocked on bytes: [`Player::starved`], a song opened again for its ending, or the next song's first bytes.
    pub fn waiting_for_bytes(&self) -> bool {
        self.starved()
            || self.head.read().is_some_and(|read| {
                read.remaking.is_some() || (matches!(read.after, After::Opened { waited: true, .. }) && (read.reader.ended() || self.engine.wants_deck()) && !read.reader.left())
            })
    }

    /// One render turn at `now_ms`: reads the clock and offers audio until the output refuses.
    pub fn turn(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.opened();
        self.remade();
        if self.mode == Mode::Paused {
            return;
        }
        if self.playing() {
            self.follow_clock();
        }
        self.fetch_when_free();
        self.settle_ending();
        self.render();
        self.sing_again();
        self.ask_apart();
        // A pending failure is raised once everything before it has played.
        if self.head.failed() && self.ended() {
            let read = self.head.read_mut().expect("checked");
            let After::Failed { index: n, kind, why, alternate } = std::mem::replace(&mut read.after, After::Unopened) else { unreachable!("checked") };
            self.fail(n, kind, why, alternate);
        }
    }

    /// Has the singers taken out of the passages the mix ahead needs without them while it is ahead, one passage after the
    /// other: the ending of the song read, which decides on the mix, before the next one's opening.
    fn ask_apart(&mut self) {
        let Player { engine, head, tracks, ending, apart, song_stages, position_us, now_ms, .. } = self;
        let Some(mix) = engine.mix_ahead() else { return };
        let (Some(r), Some(at_us)) = (head.reader(), *position_us) else { return };
        // Plugins' stages may have changed the samples it would be mixed with.
        let mix = mix.filter(|_| song_stages.is_empty());
        let start = |m: &TransitionPlan| r.offset_us + m.out_start_ms * 1000;
        let song = engine.planned_out_of().filter(|s| s.seq == r.seq && r.r.in_step());
        let of_ending = mix.zip(song).and_then(|(p, s)| {
            let m = p.parted.as_deref().unwrap_or(&p.mixer);
            Some((&s.song, Spans::ending(m)?, start(m)))
        });
        let of_opening = mix.filter(|p| p.parted.is_none()).and_then(|p| Some((&p.incoming_id, Spans::of(&p.mixer)?, start(&p.mixer))));
        let clock = (*now_ms, at_us);
        work_out(ending, of_ending, apart.as_ref().is_some_and(Aside::at_work), clock, tracks);
        work_out(apart, of_opening, ending.as_ref().is_some_and(Aside::at_work), clock, tracks);
        let there = ending.as_ref().filter(|a| a.passage.done() == Some(true)).map(|a| a.passage.clone());
        engine.set_ending(there);
    }

    /// Tells the planner whether the song read can end without its singer, where that makes another mix: once, before
    /// either begins. In time for the next song's opening, which depends on it, and not for the seek bar to change later.
    fn settle_ending(&mut self) {
        let (Some((song, plan)), Some(r)) = (self.engine.plan_open(), self.head.reader()) else { return };
        let Some(parted) = plan.parted.as_deref().filter(|_| song.seq == r.seq) else { return };
        let start_us = parted.out_start_ms * 1000;
        let read_us = r.r.at_us() + r.r.format().us(r.r.buffer().len());
        let heard_us = self.position_us.map_or(0, |at| at - r.offset_us);
        let ending = Spans::ending(parted).zip(self.ending.as_ref()).filter(|(s, a)| a.id == song.song && a.passage.holds(s)).map(|(_, a)| &a.passage);
        let never = !self.song_stages.is_empty() || !r.r.in_step() || read_us >= start_us || self.stop_after == Some(r.index);
        let late = heard_us >= start_us.min(plan.out_start_us()) - SETTLED_AHEAD_US;
        let parting = match ending.and_then(|e| e.done()) {
            Some(true) if !never => Parting::Ready,
            None if !never && !late => return,
            _ => Parting::Refused,
        };
        let ending = ending.filter(|_| parting == Parting::Ready).cloned();
        let song = song.clone();
        if ending.is_some() {
            self.engine.set_ending(ending);
        }
        self.app.parting(&song.song, song.seq, parting);
        self.replan();
    }

    fn ending_at_hand(&self, i: usize) -> bool {
        self.ending.as_ref().is_some_and(|a| a.id == self.id_at(i) && a.passage.done() == Some(true))
    }

    /// Song `i` is read anew, from a seek or once more: its ending may be had this time.
    fn may_part_again(&mut self, i: usize) {
        if !self.ending_at_hand(i) {
            let id = self.id_at(i);
            self.app.parting(&id, self.seqs[i], Parting::Open);
        }
    }

    /// The ending is not of the samples read from here on: a mix that counts on it is planned again.
    fn drop_ending(&mut self) {
        if self.ending.take().is_some() {
            self.engine.set_ending(None);
            self.replan();
        }
    }

    /// An ending held without its singer goes out alone after all, the next song failed, late or not wanted: read again,
    /// with them.
    fn sing_again(&mut self) {
        let Some((serial, ms)) = self.engine.sing_again() else { return };
        let Some(period) = self.periods.iter().rev().find(|p| p.serial == serial).copied() else { return };
        let i = period.index;
        let id = self.id_at(i);
        self.app.log(&format!("{id} ends alone: read again from {ms} ms, with its singer"));
        self.app.parting(&id, self.seqs[i], Parting::Refused);
        self.drop_ending();
        self.remake_from(period, ms, true);
    }

    /// The song `id` begins, its bytes those of `key`: its opening without its singer, if a mix is to have it and it is ready.
    fn take_apart(&mut self, id: &ItemKey, key: Option<&str>) -> Option<Arc<Passage>> {
        self.apart.take().filter(|a| a.id == *id && a.key.as_deref() == key && a.passage.unsung().is_some()).map(|a| a.passage)
    }

    /// Updates the position and current song from the output's clock.
    fn follow_clock(&mut self) {
        let ended = self.sink.source_ended();
        if let Some(at) = self.call(|e, d, a| e.position_us(d, a, ended)) {
            self.place(at);
            let period = self.periods.iter().rev().find(|p| at >= p.boundary_us).copied();
            let heard_in = period.map(|p| p.boundary_us);
            if self.resumed_at.is_some_and(|from| from.passed(at, heard_in)) {
                self.resumed_at = None;
            }
            if let Some(p) = period {
                // A new stream of the same song: repeat one looped.
                if self.heard_period.is_some_and(|o| o != p.boundary_us) && self.current == Some(p.index) {
                    self.loops += 1;
                }
                if self.heard_period != Some(p.boundary_us) {
                    self.on_serial = Some(p.serial);
                }
                self.heard_period = Some(p.boundary_us);
                // A held ending or a buffered mix may still be audible behind the clock.
                let heard = self.engine.heard();
                let oldest = heard.from.into_iter().chain(heard.id).fold(p.serial, u64::min);
                if self.periods[0].serial < oldest {
                    self.retain_periods(|s| s >= oldest);
                }
                self.set_current(p.index);
            }
            // The renderer counts a held ending as played so it can open the
            // next song. Only the output can confirm that a start was heard.
            if self.heard_from.is_some_and(|from| from.passed(at, heard_in)) && self.sink.track.played() > 0 {
                self.heard_from = None;
                self.errors.played();
                self.app.playing();
            }
        }
    }

    fn finish_pickup(&mut self, why: PickupFallback) -> bool {
        if !self.engine.pickup_pending() { return true; }
        let why = if self.hungry { PickupFallback::TurnLimit } else { why };
        self.call(|e, d, a| e.finish_pickup(d, a, why))
    }

    fn render(&mut self) {
        self.hungry = false;
        // What a splice left to run again goes first.
        if !self.sink.fill() || !self.finish_pickup(PickupFallback::OutputFull) {
            return;
        }
        if !self.engine.holding() {
            // One a plugin hears is read to its very end.
            let decks = self.head.reader_mut().is_some_and(|r| r.tap.is_none() && r.r.in_step() && r.r.whole());
            self.engine.set_decks(decks);
        }
        for k in 0..BUFFERS_PER_TURN {
            if !self.ensure_buffer() {
                break;
            }
            self.hungry = k + 1 == BUFFERS_PER_TURN;
            let Player { engine, sink, burst, app, head, now_ms, .. } = self;
            let r = head.reader_mut().expect("a buffer is ready");
            app.clock(*now_ms);
            let mut fed = Fed::new(sink, burst, *now_ms);
            let pts = r.offset_us + r.r.at_us();
            let (taken, used) = engine.handle_buffer(&mut fed, app, &r.buffer()[r.pos..], pts);
            r.pos += used;
            if !taken {
                self.hungry = false;
                return;
            }
        }
        // No more ready input or no more buffers in this turn. Never
        // postpone an incomplete pickup until another decoder wake.
        if !self.finish_pickup(PickupFallback::ReaderPending) {
            self.hungry = false;
            return;
        }
        if self.head.reader().is_some_and(|r| r.ended()) && (self.at_queue_end() || self.head.failed()) && !self.sink.source_ended() {
            if self.call(|e, d, a| e.play_to_end_of_stream(d, a)) {
                self.sink.end_of_stream();
            }
        } else if self.sink.source_ended() {
            self.call(|e, d, _| e.queue_empty(d));
            self.sink.fill();
        }
    }

    fn at_queue_end(&self) -> bool {
        self.head.reader().is_some_and(|r| self.next_of(r.index).is_none())
    }

    /// Ensures a buffer is in hand, moving on to the next song once this one is read and its end is
    /// within [`READ_AHEAD_US`]; or, its ending begun to be held, with the rest of it left to read beside the next
    /// ([`TransitionEngine::set_deck`]).
    fn ensure_buffer(&mut self) -> bool {
        loop {
            let beside = self.engine.wants_deck();
            let Some(read) = self.head.read_mut() else { return false };
            let r = &mut read.reader;
            if r.left() {
                return true;
            }
            if !r.ended() && !beside {
                if !r.r.ready() {
                    r.bytes = Bytes::Missing;
                    return false;
                }
                if r.fill() {
                    continue;
                }
                // Bytes stopped for good: fail once what was read has played.
                if let Some((kind, why)) = r.r.error() {
                    // A removed reader plays on until the jump. Its old slot may name a different song.
                    let alternate = r.r.take_alternate();
                    if alternate.is_some() && r.seq != self.seqs[r.index] { return false }
                    read.after = After::Failed { index: r.index, kind, why, alternate };
                }
            }
            // Finish a truncated slice before switching to another stream.
            if self.engine.pickup_pending() {
                let mut fed = Fed::new(&mut self.sink, &mut self.burst, self.now_ms);
                if !self.engine.finish_pickup(&mut fed, &mut self.app, PickupFallback::ReaderEnded) { return false; }
            }
            let (i, end) = (read.reader.index, read.reader.offset_us + read.reader.r.duration_us());
            if matches!(read.after, After::Failed { .. }) {
                if beside {
                    // It ends alone.
                    self.engine.hold_whole();
                    continue;
                }
                return false;
            }
            // The outgoing reader cannot open a successor from the replacement queue.
            if read.reader.seq != self.seqs[i] {
                return false;
            }
            let Some(n) = self.next_of(i) else {
                if beside {
                    self.engine.hold_whole();
                    continue;
                }
                return false;
            };
            let Player { head, tracks, queue, position_us, mode, engine, .. } = self;
            // Made ready for a start, the clock stands still, and a mix started inside makes no sound without
            // the next song: the ending it holds counts as played, as it does while playing.
            let made_us = if *mode == Mode::Priming { engine.held_us() } else { 0 };
            let read = head.read_mut().expect("reading");
            // Open the next song now, so failures show early and fetching gets the most time.
            if !matches!(read.after, After::Opened { index, .. } if index == n) {
                read.after = open_next(tracks, &queue.read(|q| q.ids()[n].clone()), n, read.reader.index, Patience::Full);
            }
            let After::Opened { r, from_ms, waited, key, .. } = &mut read.after else { return false };
            let in_range = beside || position_us.is_some_and(|pos| pos + made_us >= end - READ_AHEAD_US);
            let Some(result) = r.resolve(from_ms, |id, ms, patience| tracks.open(id, ms, patience)) else {
                *waited |= in_range;
                return false;
            };
            let Ok(next) = result else {
                let After::Opened { r: Entry::Open(Err((kind, why))), .. } = std::mem::replace(&mut read.after, After::Unopened) else { unreachable!() };
                read.after = After::Failed { index: n, kind, why, alternate: None };
                if beside { continue; }
                return false;
            };
            if *from_ms > 0 && beside {
                engine.hold_whole();
                continue;
            }
            if !next.ready() {
                *waited |= in_range;
                return false;
            }
            // The network may have changed since we opened this entry. Once audio is
            // committed to the sink the choice is fixed for the rest of the track.
            if in_range && key.is_some() && tracks.source_key(&queue.read(|q| q.ids()[n].clone())) != *key {
                read.after = After::Unopened;
                continue;
            }
            if let Some((kind, why)) = next.error() {
                read.after = After::Failed { index: n, kind, why, alternate: next.take_alternate() };
                if beside {
                    continue;
                }
                return false;
            }
            if !in_range {
                return false;
            }
            // Read to its end already in the buffer the ending began in, it is held as it is.
            let r = &read.reader;
            let read_us = r.r.at_us() + r.r.format().us(r.r.buffer().len());
            let (end_us, format) = (r.r.duration_us(), next.format());
            if beside && !engine.fits_deck(read_us, end_us, format) {
                engine.hold_whole();
                continue;
            }
            let After::Opened { r: Entry::Open(Ok(next)), key, from_ms, .. } = std::mem::replace(&mut read.after, After::Unopened) else { unreachable!("matched above") };
            let (duration_us, file_quality) = (next.duration_us(), next.file_quality());
            self.sink.track.source_bits(next.bits());
            let gain = self.song_gain(n);
            let serial = self.new_serial();
            // The first presented frame belongs at the previous stream's end.
            let boundary_us = end;
            let end = end - from_ms * 1000;
            let song = self.tell(n, serial, gain, from_ms);
            let reader = self.reader(n, end, next, &song, from_ms);
            let pair = (self.seqs[i], reader.seq);
            let original = self.song_stages.is_empty() && reader.r.in_step() && self.head.reader().is_some_and(|r| r.r.in_step());
            let outgoing = std::mem::replace(&mut self.head.read_mut().expect("reading").reader, reader);
            if beside {
                self.engine.set_deck(Box::new(outgoing), read_us, end_us);
            }
            self.configure(n, serial, format);
            if from_ms > 0 {
                // Intro skips and beat matching only apply to a track entered at its start.
                self.engine.let_go();
            }
            let unsung = self.take_apart(&self.id_at(n), key.as_deref());
            self.may_part_again(n);
            self.engine.set_unsung(unsung);
            let mix_in_ms = self.call(|e, d, a| e.begin_stream(d, a, |app, streams, plan| {
                if !original || streams != pair || app.listened_along() { return None; }
                app.sung_opening(pair, plan)
            }));
            self.engine.set_output_stream_offset_us(end);
            self.engine.set_gain(gain);
            self.engine.set_song(song);
            self.periods.push(Period { index: n, seq: self.seq_at(n), boundary_us, offset_us: end, duration_us, gain, serial, mix_in_ms });
            if let Some(fq) = file_quality {
                self.file_qualities.push((serial, self.id_at(n), fq));
            }
        }
    }
}

/// How far before a pre-opened reading's start the audible position may be for it to be reused (that
/// much audio is skipped).
const OPENED_EARLY_MS: i64 = 40;

/// Reuses reading `r` opened at `at` ms for playback from `from_ms`: read from `at` if `from_ms` is at
/// most [`OPENED_EARLY_MS`] before it, or skipped forward to `from_ms`. `None` if unusable.
fn taken_from<R: Reading>(mut r: R, at: i64, from_ms: i64) -> Option<(R, i64)> {
    if from_ms < at - OPENED_EARLY_MS {
        return None;
    }
    if from_ms <= at {
        return Some((r, at));
    }
    r.skip_to_ms(from_ms).then_some((r, from_ms))
}
