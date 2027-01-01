//! The engine's thread and the handle a client drives it with. Playback is `nori_player::pipeline`;
//! this adds the real clock, the controls' fades, audio offload and the events.
//!
//! The thread sleeps unless something is due ([`Worker::wake_in`]): a command, the ring's low mark (once
//! per burst), a song's bytes arriving, or a timed moment. Paused for [`Config::idle_release_ms`] it
//! lets the output and the song's bytes go.
//!
//! With an [`OffloadOutput`] and nothing that touches samples, songs go to the output's decoder as
//! packets and the thread sleeps minutes between top-ups. The CPU takes a song over from that decoder where
//! the ear is, opened [`REMAKE_LEAD_MS`] ahead first: in step beside it, or behind a short dip where the
//! output cannot. The decoder takes over only at a song boundary or as a paused song plays on.

use nori_player::key::ItemKey;
use nori_player::pipeline::ProgressState;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use nori_time::{Duration, Moment};

use nori_player::pcm::Encoding;
use nori_player::pipeline::{App, ChainSettings, Halt, Known, Patience, Player, Queue, Reading, Songs, Sound};
use nori_player::playlist::Playlist;
use nori_player::policy::{audio_policy, offload_blocked, AudioPrefs, OutputState};
use nori_player::queue::{previous_restarts, PlaybackError};
use nori_player::transport::{load_control, switch_dip, Switch, IDLE_RELEASE_MS};
use parking_lot::Mutex;

use crate::clock::{Clock, Monotonic};
use crate::demux::Demuxed;
use crate::library::{Library, OpenResult, Sources};
use crate::offload::{Offload, OffloadOutput, OnCpu, Step, Tail};
use crate::output::{AudioOutput, Beside, Device, RingTrack, READY_US};
use crate::panic_words;
use crate::source::{Announced, Fetching, Held, Loader};

mod focus;
mod follow;
#[cfg(feature = "plugins")]
pub mod receiver;

pub use focus::FocusRequest;
use follow::{Following, Here, Led};
use nori_player::engine::{Plan, Plans};

/// The sound and controls the settings ask for.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sound: Sound,
    pub speed: f32,
    pub pitch: f32,
    pub skip_silence: bool,
    /// Fade on play, pause and switches, ms (0 off).
    pub fade_ms: i32,
    /// Float decoding and chain, into a device that plays float (`nori_player::policy`).
    pub hi_res: bool,
    /// Highest device rate, Hz (0: the song's own), within the song's rate family.
    pub max_rate: u32,
    /// Let an [`OffloadOutput`] decode songs when nothing needs the samples.
    pub offload: bool,
    pub crossfade_s: i32,
    pub auto_mix: bool,
    /// Most ReplayGain may turn a song up, dB (`nori_player::gain`): above 0 songs are read as floats
    /// with the limiter behind them, and a song turned up stays off offload.
    pub gain_boost_db: f32,
    /// Previous goes to the song before even well into this one (`nori_player::queue::previous_restarts`).
    pub previous_always_skips: bool,
    /// Plugins' sound stages, in order: they touch the samples, so songs stay off offload.
    pub stages: Vec<nori_player::stage::StageSpec>,
    /// What plugins make of songs as they are read (song preparation, AutoMix analysis).
    pub preparing: Option<nori_player::stage::Prepares>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { sound: Sound::default(), speed: 1.0, pitch: 1.0, skip_silence: false, fade_ms: 0, hi_res: false, max_rate: 0, offload: false, crossfade_s: 0, auto_mix: false, gain_boost_db: 0.0, previous_always_skips: false, stages: Vec::new(), preparing: None }
    }
}

/// What the platform knows of the output: a USB device (offload cannot reach it) and a bit-perfect DAC
/// (no chain, ReplayGain or conversion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutputFacts {
    pub usb: bool,
    pub bit_perfect: bool,
}

/// The settings as the audio policy let them through; `gain_max` linear.
#[derive(Clone, PartialEq, Default)]
struct Applied {
    untouched: bool,
    bit_perfect: bool,
    float: bool,
    gain_max: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing loaded.
    Idle,
    Playing,
    Paused,
    /// Played to the end of the queue.
    Ended,
}

/// Where the worker's playback stands; a client is told it as a [`State`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Playback {
    Idle,
    Playing,
    /// Playing to the listener, the song held where the network would not bring it: tried again at
    /// `retry_at` (engine ms), or with every start while another device is followed (None).
    Waiting { retry_at: Option<i64> },
    /// Paused, the fade down heard until `until` (engine ms), when the output stops.
    Pausing { until: i64 },
    Paused,
    /// Only a queue that ran out of songs can resume on a late refill.
    Exhausted,
    /// A timer, pause or refused play at the end leaves the queue stopped.
    StoppedAtEnd,
}

impl Playback {
    fn state(self) -> State {
        match self {
            Playback::Idle => State::Idle,
            Playback::Playing | Playback::Waiting { .. } => State::Playing,
            Playback::Pausing { .. } | Playback::Paused => State::Paused,
            Playback::Exhausted | Playback::StoppedAtEnd => State::Ended,
        }
    }
}

/// What the engine tells a client, each once as it changes, after writing the status.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    State(State),
    /// The audible song changed. `jumps`: the jumps asked for by then ([`Engine::play_at`] and the
    /// like), so a client that asked for a later one knows this predates it. `seq`: the entry
    /// (`Playlist::seqs`), for a client whose queue was edited since `index`.
    Song { index: usize, seq: Option<u64>, id: ItemKey, jumps: u64 },
    /// The song restarted by itself (repeat one).
    Looped { index: usize, seq: Option<u64>, id: ItemKey, jumps: u64 },
    /// The outgoing song was left at `ms`, sent before the matching [`Event::Song`],
    /// [`Event::Looped`], or [`Event::State`] (`State::Ended`), and on shutdown.
    /// `ended` is true when playback left it naturally (gapless advance, mix handoff,
    /// repeat-one loop, sleep-timer song end, or natural end) rather than a skip, jump,
    /// failure, or shutdown.
    Left { index: usize, seq: Option<u64>, ms: i64, ended: bool },
    /// The position: at the pace of [`Engine::position_updates`], and once when a seek or jump lands.
    /// `jumps`: as [`Event::Song`]'s, so a client knows which of its jumps landed.
    /// `seek` distinguishes a manual seek or restart from a periodic reading.
    Position { index: usize, ms: i64, jumps: u64, seek: bool },
    /// A song would not play, or the output would not open (`id` None).
    Error { id: Option<ItemKey>, kind: PlaybackError, message: String },
    /// The music goes to another output device, by the core's device name.
    Output { name: String },
    /// Playback ran dry waiting for a song's bytes (`true`), or resumed.
    Buffering(bool),
    /// Listening started or stopped. Offload can be Playing before the first frame reaches the output.
    /// `jumps`: as [`Event::Song`]'s. `credit_ms`: offload audio already presented before first observation.
    OutputPlaying { playing: bool, jumps: u64, credit_ms: i64 },
    /// Playback stopped by itself (the queue's rules). `plays`: see [`Engine::superseded`].
    Stopped { plays: u64 },
    /// What a live stream announces, when playback reaches it.
    Title(Announced),
    /// A mix became audible (`true`) or ended.
    Mixing(bool),
    /// The mixes on the audible song's seek bar changed ([`Status::mix_in_ms`], [`Status::mix_out`]).
    Mixes { in_ms: Option<i64>, out: Option<crate::MixSpan> },
    /// A song failed for want of network and the offline bridge is to take over; playback waits paused.
    Bridge { plays: u64 },
    /// A song failed for want of network: the player holds it, playing still, and tries it again
    /// ([`Status::waiting`]); `false` once it tries or is told otherwise.
    Waiting(bool),
    /// The place moved without a jump (between the CPU and the output's decoder, a mix's tempo ended, or
    /// the place heard left the one said as it ran on): a client extrapolating the position re-anchors here.
    Placed { index: usize, ms: i64 },
    /// Whether the CPU must be kept awake while playing; said before the work it is for.
    Awake(bool),
    /// Following another device ([`Engine::follow`]), or not any more (None).
    Following(Option<Followed>),
    /// Paused for [`Config::idle_release_ms`]: the output and the song's bytes are let go, and the
    /// platform may let its playback session go too. Not while listening along to a paused leader,
    /// whose play is this device's too.
    LongPause,
    /// Where the audio focus holds the music now ([`Engine::focus`]); said again when a play is refused.
    /// `plays`: see [`Engine::superseded`].
    Focus { hold: nori_player::focus::Hold, plays: u64 },
}

/// How this engine follows another device's playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Followed {
    /// The music plays there.
    pub playing: bool,
    /// This device's own pause holds its listening here; play joins again where the music is then.
    pub held: bool,
}

/// Another device's playback this engine follows place for place (a jam guest listening along): its
/// place, speed and transitions rule here; the sound, the gain and the output stay this device's.
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    /// The queue index here of the song playing there.
    pub index: usize,
    /// Where it was heard there `ago_us` before the call, ms.
    pub ms: f64,
    pub ago_us: i64,
    /// That moment on the leader's own clock, µs: a jump there is told apart from its clock read better
    /// here.
    pub there_us: i64,
    /// Host clock microseconds per local microsecond.
    pub clock_rate: f64,
    /// Song ms per real ms there: its speed times a mix's tempo.
    pub rate: f64,
    pub playing: bool,
    /// The host is loading an explicit target and has not started its clock.
    pub preparing: bool,
    /// The host fades for this long from its timestamp.
    pub fade_us: u32,
    /// The speed and pitch set there; a mix's tempo comes with its plan.
    pub speed: f32,
    pub pitch: f32,
    /// The transition out of a song there (its id), once planned.
    pub mix: Option<(ItemKey, Plan)>,

    /// The outgoing side's position and rate at the same moment as `ms`.
    pub mix_place: Option<(usize, f64, f64)>,
}

/// A [`Lead`] timed on the engine's clock.
struct Leading {
    led: Led,
    speed: f32,
    pitch: f32,
    mix: Option<(ItemKey, Plan)>,
    mix_place: Option<Led>,
}

/// The engine's last reading, for a screen to read without waking it.
#[derive(Debug, Clone)]
pub struct Status {
    pub state: State,
    /// The audible song: queue index and id, and the position in it at `at`, ms.
    pub index: Option<usize>,
    pub id: Option<ItemKey>,
    /// The entry that owns this position, until a jump requests a new one.
    pub seq: Option<u64>,
    pub position_ms: i64,
    /// On the clock music plays by: the place runs on through the device's sleep, as the music does.
    pub at: Moment,
    /// Paused while the music heard fades out: the place runs on until then ([`run_ms`]).
    pub fading_until: Option<Moment>,
    pub speed: f32,
    /// Speed times the tempo a mix plays the song at. Zero for a seek or jump shown before it lands.
    pub pace: f32,
    pub mixing: bool,
    pub mix_from: Option<usize>,
    pub mix_position_ms: i64,
    /// Where the mix into this play of the audible song ends.
    pub mix_in_ms: Option<i64>,
    /// The mix planned out of the audible song, once the engine has asked for it.
    pub mix_out: Option<crate::MixSpan>,
    /// Pulls that found the ring short while music was due.
    pub underruns: u64,
    /// Times the output was let go after a long pause.
    pub releases: u64,
    /// A switch is waiting out its dip: the position is still the old one.
    pub switching: bool,
    pub path: Path,
    /// What the limiter and the compressor took off the last buffer, dB.
    pub gain_reduction_db: f32,
    pub compression_db: f32,
    /// The settings allow offload, as last applied.
    pub offload_wanted: bool,
    /// Why the music is on the CPU rather than offloaded, for a report.
    pub pcm_why: Option<String>,
    /// As last said by [`Event::Awake`].
    pub awake: bool,
    /// Playing but not heard: waiting for bytes, or a start not heard yet. Written with `state`, so a
    /// reader never sees a start as playing before [`Event::Buffering`] says otherwise.
    pub buffering: bool,
    /// As last said by [`Event::OutputPlaying`].
    pub output_playing: bool,
    /// Holding a song the network would not bring, to try it again ([`Event::Waiting`]).
    pub waiting: bool,
    /// Following another device ([`Event::Following`]), its music held here by this one's own pause.
    pub held: bool,
    /// Actual file facts of the audible song (`id`), once open.
    pub file_quality: Option<nori_player::types::FileQuality>,
    /// What the audible song (`id`), a live stream, last announced ([`Event::Title`]).
    pub announced: Option<Announced>,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            state: State::Idle,
            index: None,
            id: None,
            seq: None,
            position_ms: 0,
            at: Moment::now(),
            fading_until: None,
            speed: 1.0,
            pace: 1.0,
            mixing: false,

            mix_from: None,
            mix_position_ms: 0,
            mix_in_ms: None,
            mix_out: None,
            underruns: 0,
            releases: 0,
            switching: false,
            path: Path::Idle,
            gain_reduction_db: 0.0,
            compression_db: 0.0,
            offload_wanted: false,
            pcm_why: None,
            awake: true,
            buffering: false,
            output_playing: false,
            waiting: false,
            held: false,
            file_quality: None,
            announced: None,
        }
    }
}

/// The path the music takes to the ear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// Nothing is placed on either, or the output was let go.
    Idle,
    /// The CPU makes it, through the engine's output. `chain`: the sound chain is in the samples' path;
    /// `heard`: it plays, not waiting for bytes or a switch.
    Cpu { chain: bool, heard: bool },
    /// The output's own decoder plays the song's file.
    Offloaded,
}

impl Path {
    /// The same path with nothing heard on it.
    fn unheard(self) -> Path {
        match self {
            Path::Cpu { chain, .. } => Path::Cpu { chain, heard: false },
            p => p,
        }
    }
}

impl Status {
    /// The music heard is made on the CPU.
    pub fn on_cpu(&self) -> bool {
        matches!(self.path, Path::Cpu { heard: true, .. })
    }

    /// The sound chain is in the samples' path.
    pub fn chain(&self) -> bool {
        matches!(self.path, Path::Cpu { chain: true, .. })
    }

    pub fn offloaded(&self) -> bool {
        self.path == Path::Offloaded
    }

    /// The position now: the last reading moved on at its pace while playing and heard.
    pub fn position_now(&self) -> i64 {
        self.positions_at(Moment::now(), self.buffering).0
    }

    /// The outgoing queue entry and its clock, also after the title changes.
    pub fn mix_clock(&self) -> Option<(usize, i64)> {
        self.mixing.then_some((self.mix_from?, self.positions_at(Moment::now(), self.buffering).1))
    }

    /// The displayed and outgoing transition positions at one moment, held while waiting for audio.
    pub fn positions_at(&self, now: Moment, buffering: bool) -> (i64, i64) {
        let elapsed = run_ms(self.state, buffering, self.at, self.fading_until, now);
        (
            self.position_ms + (elapsed * self.pace as f64) as i64,
            self.mix_position_ms + (elapsed * self.speed as f64) as i64,
        )
    }

    /// Paused where it is now, until the engine says where the music it fades out stops.
    fn paused(&mut self) {
        if self.state == State::Playing {
            let now = Moment::now();
            self.position_ms = self.positions_at(now, self.buffering).0;
            self.at = now;
            self.state = State::Paused;
        }
    }

    /// The position for a seek bar, and whether the reading is old enough to [`Engine::look`] again.
    pub fn screen_now(&self) -> (i64, bool) {
        let fading = self.state == State::Paused && self.fading_until.is_some();
        let age = run_ms(self.state, self.buffering, self.at, self.fading_until, Moment::now());
        nori_player::heard::screen_place(self.position_ms, age as i64, self.pace, self.state == State::Playing || fading)
    }

    /// The place runs on now ([`runs`]): a screen drawing it keeps drawing.
    pub fn runs_now(&self) -> bool {
        self.pace > 0.0 && runs(self.state, self.buffering, self.fading_until, Moment::now())
    }

    /// Playing again from where the place has run on to by now.
    fn played(&mut self) {
        let now = Moment::now();
        self.position_ms = self.positions_at(now, self.buffering).0;
        self.at = now;
        self.fading_until = None;
        self.state = State::Playing;
    }
}

/// Whether the place runs on at `now`: playing and heard, or paused while the fade is still heard.
pub fn runs(state: State, buffering: bool, fading_until: Option<Moment>, now: Moment) -> bool {
    match state {
        State::Playing => !buffering,
        State::Paused => fading_until.is_some_and(|u| now < u),
        _ => false,
    }
}

/// How long a place read at `at` has run on by `now`, ms (times its pace): while playing and heard, and
/// while paused until the fade still heard ends (`fading_until`).
pub fn run_ms(state: State, buffering: bool, at: Moment, fading_until: Option<Moment>, now: Moment) -> f64 {
    let to = match (state, fading_until) {
        (State::Playing, _) if !buffering => now,
        (State::Paused, Some(until)) => until.min(now),
        _ => return 0.0,
    };
    to.saturating_duration_since(at).as_secs_f64() * 1000.0
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Memory the platform gives the app, MB (`nori_player::transport::load_control`).
    pub memory_mb: u32,
    pub settings: Settings,
    /// Paused this long, the output and the song's bytes are let go, ms.
    pub idle_release_ms: i64,
    pub watch: Option<crate::watch::Watcher>,
    /// The platform's HE-AAC decoder (symphonia decodes only the core).
    pub platform: nori_player::decode::Platform,
}

impl Default for Config {
    fn default() -> Self {
        Config { memory_mb: 256, settings: Settings::default(), idle_release_ms: IDLE_RELEASE_MS, watch: None, platform: nori_player::decode::Platform::default() }
    }
}

/// A distinct route report stays pending until the app has switched profiles, or the
/// command is discarded during shutdown.
struct OutputChange(Arc<AtomicUsize>);

impl Drop for OutputChange {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

enum Command {
    #[cfg(feature = "plugins")]
    Receiver(receiver::Message),
    PlayAt(usize, i64),
    ParkAt(usize, i64),
    GoTo(usize, i64, Switch),
    PauseAtEnd(bool),
    Play,
    /// With this fade (`None`: the settings').
    Pause(Option<i32>),
    Toggle,
    Next,
    Previous,
    Seek(i64),
    Settings(Box<Settings>),
    DeviceSettings(Box<dyn FnOnce() -> Option<Settings> + Send>),
    Output(OutputFacts),
    SelectOutput(Option<String>),
    Volume(f32),
    /// A plugin's data for a song came.
    Prepared,
    Replan,
    /// Something mixes are planned by came by itself.
    Measured,
    QueueChanged,
    Refilled(u64),
    Repeat(u8),
    Gain,
    Shallow(bool),
    Positions(Option<Duration>),
    Look,
    Device(Device, Option<OutputChange>),
    Release,
    Follow(Option<Box<Leading>>),
    /// Plays through this output from now on, a cast's or not ([`Engine::set_card`]).
    Card(Box<dyn AudioOutput>, Option<Box<dyn OffloadOutput>>, bool),
    /// A cast's device plays the songs ([`Engine::play_elsewhere`]): whether it plays and where, as
    /// it last said.
    Elsewhere(Option<bool>, Option<i64>),
    /// The cast ended ([`Engine::come_back`]).
    Back,
    /// The device is on a network again.
    NetworkBack,
    Focus(nori_player::focus::Focus),
    AskFocus(Box<dyn FocusRequest>),
    OnWake(Option<Woken>),
    Stop,
}

/// Called at the end of each of the engine's wakes ([`Engine::on_wake`]).
pub type Woken = Box<dyn Fn() + Send>;

impl Command {
    /// Sent by [`Engine::press`]: the status shows it until the worker takes it.
    fn pressed(&self) -> bool {
        matches!(self, Command::PlayAt(..) | Command::ParkAt(..) | Command::GoTo(..) | Command::Play | Command::Pause(_) | Command::Seek(_))
    }
}

/// What a switch does at the bottom of its dip.
#[derive(Debug, Clone, Copy)]
enum Switched {
    To(usize, i64),
    Next,
    Previous,
    Seek(i64),
    /// The CPU takes the song over from the output's decoder ([`Handover::takeover`]).
    ToCpu,
}

impl Switched {
    fn jumps(&self) -> bool {
        matches!(self, Switched::To(..) | Switched::Next | Switched::Previous)
    }

    fn hands(&self) -> bool {
        matches!(self, Switched::ToCpu)
    }
}

/// A fade down to silence (down at `at`, engine ms), the switches made at its bottom, and the fade up.
struct Dip {
    at: i64,
    up_ms: i64,
    then: Vec<Switched>,
}

/// The handle: every call sends a command, wakes the engine's thread and returns at once.
pub struct Engine {
    next_cancelled: Option<Arc<AtomicBool>>,
    tx: Sender<Command>,
    /// The thread, and what tells its end: its sender goes with the thread, unwound too.
    join: Mutex<Option<(JoinHandle<()>, Receiver<()>)>>,
    status: Arc<Mutex<Status>>,
    /// Presses the status shows and the engine has not taken yet ([`Engine::press`]).
    pressed: Arc<AtomicU32>,
    /// Jumps and plays asked for so far ([`Event::Song`], [`Event::Stopped`]).
    jumps: AtomicU64,
    plays: AtomicU64,
    /// How a command wakes the thread ([`Clock::wake`]).
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Its songs' fetches.
    fetching: Arc<Fetching>,
    /// The engine's clock, µs, read on the caller's thread.
    now_us: Box<dyn Fn() -> i64 + Send + Sync>,
}

/// Thread `name` running `work`, without which nothing plays: a system out of threads for a moment is asked
/// again for two seconds.
fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    let work = Arc::new(Mutex::new(Some(work)));
    let mut tries = 0;
    loop {
        let own = work.clone();
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            let work = own.lock().take();
            if let Some(work) = work {
                work();
            }
        });
        match spawned {
            Ok(thread) => return thread,
            Err(e) if tries == 40 => panic!("no thread for {name}: {e}"),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
        tries += 1;
    }
}

impl Engine {
    /// Starts the engine's thread over `library`, `app` (transition planner and log) and `queue`,
    /// playing through `output`, or `offload` when the settings allow. `events` runs on the engine's
    /// thread and should only hand the event on.
    pub fn start<L, A, Q, E>(library: L, app: A, queue: Q, output: Box<dyn AudioOutput>, offload: Option<Box<dyn OffloadOutput>>, config: Config, events: E) -> Engine
    where
        L: Library,
        A: App + Send + 'static,
        Q: Queue + Send + 'static,
        E: FnMut(Event) + Send + 'static,
    {
        Engine::start_on(library, app, queue, output, offload, config, Monotonic::new(), events)
    }

    /// [`Engine::start`] on `clock` (a test's moves by hand).
    #[allow(clippy::too_many_arguments)]
    pub fn start_on<L, A, Q, E, C>(library: L, app: A, queue: Q, output: Box<dyn AudioOutput>, offload: Option<Box<dyn OffloadOutput>>, config: Config, clock: C, events: E) -> Engine
    where
        L: Library,
        A: App + Send + 'static,
        Q: Queue + Send + 'static,
        E: FnMut(Event) + Send + 'static,
        C: Clock + Sync,
    {
        let next_cancelled = queue.next_cancelled();
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let pressed = Arc::new(AtomicU32::new(0));
        let fetching = Arc::new(fetching_on(&clock));
        let (shared, taken, devices, loading, hook, own, timer) = (status.clone(), pressed.clone(), tx.clone(), fetching.clone(), clock.clone(), clock.clone(), clock.clone());
        let (ending, ended) = channel::<()>();
        let join = thread("nori-engine", move || {
            let _ending = ending;
            let me = std::thread::current();
            let woken = Box::new(move || own.wake(&me));
            worker(library, app, queue, output, offload, config, clock, rx, devices, woken, events, (shared, taken), loading).run();
        });
        let thread = join.thread().clone();
        let wake = Arc::new(move || hook.wake(&thread));
        Engine { next_cancelled, tx, join: Mutex::new(Some((join, ended))), status, pressed, jumps: AtomicU64::new(0), plays: AtomicU64::new(0), wake, fetching, now_us: Box::new(move || timer.now_us()) }
    }

    /// The engine on the caller's thread, for a platform without threads (the web): the caller runs
    /// [`Driven::turn`] whenever `wake` is called and once the time it returns has passed on `clock`.
    #[allow(clippy::too_many_arguments)]
    pub fn driven<L, A, Q, E, C>(library: L, app: A, queue: Q, output: Box<dyn AudioOutput>, config: Config, clock: C, wake: impl Fn() + Send + Sync + Clone + 'static, events: E) -> (Engine, Driven<L, A, Q, E, C>)
    where
        L: Library,
        A: App + Send + 'static,
        Q: Queue + Send + 'static,
        E: FnMut(Event) + Send + 'static,
        C: Clock + Sync,
    {
        let next_cancelled = queue.next_cancelled();
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let pressed = Arc::new(AtomicU32::new(0));
        let fetching = Arc::new(fetching_on(&clock));
        let timer = clock.clone();
        let mut w = worker(library, app, queue, output, None, config, clock, rx, tx.clone(), Box::new(wake.clone()), events, (status.clone(), pressed.clone()), fetching.clone());
        w.p.tracks.turns = Some(Default::default());
        let engine = Engine { next_cancelled, tx, join: Mutex::new(None), status, pressed, jumps: AtomicU64::new(0), plays: AtomicU64::new(0), wake: Arc::new(wake), fetching, now_us: Box::new(move || timer.now_us()) };
        (engine, Driven(w))
    }

    fn send(&self, c: Command) {
        // The refill can land before the worker takes Pause. Cancel here, once, so a
        // subsequent Next is honored even when both presses precede the same turn.
        if matches!(c, Command::Pause(_) | Command::ParkAt(..) | Command::Release | Command::PauseAtEnd(true)) {
            if let Some(cancelled) = &self.next_cancelled {
                cancelled.store(true, Ordering::Relaxed);
            }
        }
        if self.tx.send(c).is_ok() {
            (self.wake)();
        }
    }

    /// Whether the engine has yet to take a press. The status shows what a press asks for before then.
    #[cfg(feature = "testing")]
    pub fn presses_wait(&self) -> bool {
        self.pressed.load(Ordering::Acquire) != 0
    }

    /// Sends a jump; returns its number ([`Event::Song`]'s `jumps`).
    fn jump(&self, c: Command) -> u64 {
        let n = self.jumps.fetch_add(1, Ordering::AcqRel) + 1;
        self.send(c);
        n
    }

    /// Sends press `c` with the status showing at once what it asks for (`show`): read before the
    /// engine takes it (a remote answering from it), the status says what was asked, not what was.
    fn press(&self, c: Command, show: impl FnOnce(&mut Status)) {
        let mut s = self.status.lock();
        show(&mut s);
        self.pressed.fetch_add(1, Ordering::AcqRel);
        drop(s);
        self.send(c);
    }

    /// [`Engine::press`] of a jump to `index` at `ms`, with the requested playback state.
    fn press_jump(&self, c: Command, index: usize, ms: i64) -> u64 {
        let state = match c {
            Command::PlayAt(..) => Some(State::Playing),
            Command::ParkAt(..) => Some(State::Paused),
            _ => None,
        };
        let n = self.jumps.fetch_add(1, Ordering::AcqRel) + 1;
        self.press(c, |s| {
            // The mixes shown are the song's before: another song shows none until its own is planned.
            if s.index != Some(index) {
                (s.mix_in_ms, s.mix_out) = (None, None);
                s.file_quality = None;
            }
            s.index = Some(index);
            s.seq = None;
            // A remote can read the target before the worker takes the jump.
            s.pace = 0.0;
            s.position_ms = ms.max(0);
            s.at = Moment::now();
            // Where it lands stands: a pause's fade still heard is of the music before it.
            s.fading_until = None;
            if let Some(state) = state {
                s.state = state;
            }
        });
        n
    }

    /// Plays queue index `index` from `ms`.
    pub fn play_at(&self, index: usize, ms: i64) -> u64 {
        self.press_jump(Command::PlayAt(index, ms), index, ms)
    }

    /// Replaces the previous playback with a paused queue. Even after the previous
    /// queue ended, nothing is fetched until play.
    pub fn park_at(&self, index: usize, ms: i64) -> u64 {
        self.press_jump(Command::ParkAt(index, ms), index, ms)
    }

    /// Goes to queue index `index` at `ms`, playing or paused as before; paused, nothing is fetched
    /// until play.
    pub fn go_to(&self, index: usize, ms: i64) -> u64 {
        self.press_jump(Command::GoTo(index, ms, Switch::ToSong), index, ms)
    }

    /// A next or previous command with the target index already chosen by the controller.
    pub fn skip_to(&self, index: usize, ms: i64) -> u64 {
        self.press_jump(Command::GoTo(index, ms, Switch::Skip), index, ms)
    }

    /// Pauses at the end of the current song, on the next one at its start (the sleep timer); nothing
    /// after it is read or mixed into. `false` cancels.
    pub fn pause_at_end(&self, on: bool) {
        self.send(Command::PauseAtEnd(on));
    }

    /// Returns the play's number ([`Event::Stopped`]).
    pub fn play(&self) -> u64 {
        let n = self.plays.fetch_add(1, Ordering::AcqRel) + 1;
        self.press(Command::Play, |s| {
            if s.index.is_some() && s.state != State::Playing {
                s.played();
            }
        });
        n
    }

    /// Whether `event` is a stop or a focus hold from before a later [`Engine::play`]: a client should
    /// ignore it.
    pub fn superseded(&self, event: &Event) -> bool {
        match event {
            Event::Stopped { plays } | Event::Bridge { plays } | Event::Focus { plays, .. } => *plays < self.plays.load(Ordering::Acquire),
            _ => false,
        }
    }

    pub fn pause(&self) {
        self.press(Command::Pause(None), Status::paused);
    }

    /// Pauses at once whatever the fade setting (headphones pulled out), cutting a fade short.
    pub fn pause_now(&self) {
        self.press(Command::Pause(Some(0)), Status::paused);
    }

    /// Pauses at once and lets the output and the song's bytes go now, not after the idle time: the
    /// music moved to another device. Play opens it again where it was.
    pub fn release_now(&self) {
        self.send(Command::Release);
    }

    /// Plays through `card` from now on, where the music is, closing the output it played through: a
    /// cast's audio (`casting`: nothing is offloaded to the device's own chip meanwhile, but to `offload`,
    /// the cast's device decoding songs itself), or the device's own output again after one.
    pub fn set_card(&self, card: Box<dyn AudioOutput>, offload: Option<Box<dyn OffloadOutput>>, casting: bool) {
        self.send(Command::Card(card, offload, casting));
    }

    /// Switches the local output by name, or follows the system default with None. During a cast
    /// the choice takes effect on return. A missing device stops playback until the next play.
    pub fn select_output(&self, device: Option<String>) {
        self.send(Command::SelectOutput(device));
    }

    /// A cast's device plays the songs itself: the output here is let go and stays so while the queue
    /// moves and plays or pauses for the device, never heard here. `playing` and `ms` (in the song the
    /// queue is at) are what the device last said; None keeps what the engine had.
    pub fn play_elsewhere(&self, playing: Option<bool>, ms: Option<i64>) {
        self.send(Command::Elsewhere(playing, ms));
    }

    /// The cast whose device played the songs ended: the music plays on here from where the device
    /// was, if it played.
    pub fn come_back(&self) {
        self.send(Command::Back);
    }

    /// The device is on a network again: a song waiting for it is tried now.
    pub fn network_back(&self) {
        self.send(Command::NetworkBack);
    }

    /// The system's audio focus changed (a call, another player, an iOS interruption): the engine pauses,
    /// ducks or plays on as its focus state says.
    pub fn focus(&self, change: nori_player::focus::Focus) {
        self.send(Command::Focus(change));
    }

    /// Asks the platform's audio focus of `request` before playing, and gives it back on pause.
    pub fn ask_focus_of(&self, request: Box<dyn FocusRequest>) {
        self.send(Command::AskFocus(request));
    }

    /// Calls `woken` at the end of each wake from now on, None no more: work that may ride on the wakes
    /// the audio causes anyway (sync's keep-alive), on the engine's thread, so it must be cheap.
    pub fn on_wake(&self, woken: Option<Woken>) {
        self.send(Command::OnWake(woken));
    }

    pub fn toggle(&self) {
        self.send(Command::Toggle);
    }

    /// Paused, a skip also starts playback.
    pub fn next(&self) -> u64 {
        self.jump(Command::Next)
    }

    /// Restarts the song a few seconds in, else the previous one; paused, it also starts playback.
    pub fn previous(&self) -> u64 {
        self.jump(Command::Previous)
    }

    /// Seeks the current song; the status shows the place asked for at once.
    pub fn seek(&self, ms: i64) {
        self.press(Command::Seek(ms), |s| {
            if s.index.is_some() {
                s.position_ms = ms.max(0);
                s.at = Moment::now();
                // This is the target, not a reading from the new music.
                s.pace = 0.0;
                // Where it lands stands: a pause's fade still heard is of the music before it.
                s.fading_until = None;
            }
        });
    }

    pub fn set_settings(&self, settings: Settings) {
        self.send(Command::Settings(Box::new(settings)));
    }

    /// Resolve the settings after any device changes ahead of them in the command queue.
    pub fn set_device_settings(&self, get: impl FnOnce() -> Option<Settings> + Send + 'static) {
        self.send(Command::DeviceSettings(Box::new(get)));
    }

    pub fn set_output(&self, facts: OutputFacts) {
        self.send(Command::Output(facts));
    }

    /// The output's volume, 0 to 1, for the plugins' stages that read it.
    pub fn set_volume(&self, level: f32) {
        self.send(Command::Volume(level));
    }

    /// The transition out of the current song is planned again, at once: someone changed what it goes by.
    pub fn replan(&self) {
        self.send(Command::Replan);
    }

    /// Something mixes are planned by came by itself (a song measured, a model fetched): the transition out of the
    /// current song is planned again, unless it is about to begin.
    pub fn measured(&self) {
        self.send(Command::Measured);
    }

    pub fn queue_changed(&self) {
        self.send(Command::QueueChanged);
    }

    /// Continues an exhausted queue after autoplay appended songs, while its last entry still owns it.
    pub fn resume_after_refill(&self, entry: u64) {
        self.send(Command::Refilled(entry));
    }

    /// Repeat off, one or all (`nori_player::playlist::REPEAT_*`), set on the queue first.
    pub fn set_repeat(&self, mode: u8) {
        self.send(Command::Repeat(mode));
    }

    /// The ReplayGain settings changed.
    pub fn gain_changed(&self) {
        self.send(Command::Gain);
    }

    /// The device holds only a fraction of a second (`true`: a sound page being
    /// tuned, `rules::sound_tuning`), so a sound change is heard soon, or its deep buffer again.
    /// Nothing it holds is dropped: going shallow it plays out first.
    pub fn set_shallow(&self, on: bool) {
        self.send(Command::Shallow(on));
    }

    /// Position events this often while playing, or none (the default).
    pub fn position_updates(&self, every: Option<Duration>) {
        self.send(Command::Positions(every));
    }

    /// Reads the output once now and updates the status (offloaded, the engine may sleep for minutes).
    pub fn look(&self) {
        self.send(Command::Look);
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone()
    }

    /// Reads the status in place, for a question asked every frame.
    pub fn status_with<R>(&self, f: impl FnOnce(&Status) -> R) -> R {
        f(&self.status.lock())
    }

    /// Actual file facts of the audible song, when it is `id` and has opened.
    pub fn file_quality_of(&self, id: &ItemKey) -> Option<nori_player::types::FileQuality> {
        self.status_with(|s| (s.id.as_ref() == Some(id)).then(|| s.file_quality.clone()).flatten())
    }

    /// Stops the thread and lets the output go.
    pub fn stop(&self) {
        self.stop_within(Duration::MAX);
    }

    /// [`Engine::stop`], waiting `within` at most for the thread to end: one held up in the system's audio
    /// (a device that hangs as it opens or closes) ends on its own once that lets it go. Whether it ended.
    pub fn stop_within(&self, within: Duration) -> bool {
        self.send(Command::Stop);
        let Some((join, ended)) = self.join.lock().take() else { return true };
        let gone = ended.recv_timeout(within) == Err(RecvTimeoutError::Disconnected);
        if gone {
            let _ = join.join();
        }
        gone
    }

    /// Follows another device's playback (None: plays on its own again). Its transitions, speed and pitch
    /// replace the settings', skipped silence comes as its jumps, and nothing is offloaded meanwhile.
    pub fn follow(&self, lead: Option<Lead>) {
        let leading = lead.map(|l| {
            let led = Led { index: l.index, ms: l.ms, at_us: (self.now_us)() - l.ago_us, there_us: l.there_us, clock_rate: l.clock_rate, rate: l.rate, playing: l.playing, preparing: l.preparing, fade_us: l.fade_us };

            let mix_place = l.mix_place.map(|(index, ms, rate)| Led {
                index,
                ms,
                rate,
                ..led.clone()
            });
            Box::new(Leading { led, speed: l.speed, pitch: l.pitch, mix: l.mix ,
                mix_place})
        });
        self.send(Command::Follow(leading));
    }

    /// What its songs' loaders hold now, for the memory report.
    pub fn held(&self) -> Held {
        self.fetching.held()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A place nothing is loaded for, played from on play.
struct Parked {
    at: usize,
    ms: i64,
    why: Parking,
    resume: bool,
}

enum Parking {
    /// Chosen while paused: the status shows it, by its id, at once.
    Chosen(ItemKey),
    /// Where the player was when the output was let go.
    LetGo,
}

impl Parked {
    fn chosen(at: usize, ms: i64, id: ItemKey) -> Parked {
        Parked { at, ms, why: Parking::Chosen(id), resume: true }
    }

    fn let_go((at, ms): (usize, i64)) -> Parked {
        Parked { at, ms, why: Parking::LetGo, resume: false }
    }

    fn is_chosen(&self) -> bool {
        matches!(self.why, Parking::Chosen(_))
    }
}

/// The music while a cast's device plays the songs: whether it plays there, and when the parked place
/// was last moved on to where it is there (engine ms).
struct Away {
    playing: bool,
    since: i64,
}

/// Whose output the music plays through.
enum Card {
    /// The device's own: its chip may decode songs.
    Own,
    /// A cast's audio: the device's chip plays nothing.
    Cast,
    /// A cast whose device decodes songs itself through the offload path; the device's own path waits
    /// here for the cast's end.
    CastDecoding { own: Option<Box<Offload>> },
}

/// The offloaded song opened on the CPU ahead of the output's decoder, taken over at `from_ms` behind a
/// dip starting at `dip_at` (engine ms) while the output plays on.
struct Takeover {
    id: ItemKey,
    from_ms: i64,
    r: Demuxed,
    ready: bool,
    dip_at: i64,
}

/// The output's decoder playing on what it holds while the CPU's output comes in beside it (engine ms).
struct Trailing {
    /// Silent from then on: known once the CPU's music is about to be heard, or at the latest.
    quiet_at: i64,
    known: bool,
    /// Let go then, silent.
    gone_at: Option<i64>,
}

/// Moving songs between the CPU and the output's decoder.
#[derive(Default)]
struct Handover {
    /// The decoder left for the CPU and heard still.
    trailing: Option<Trailing>,
    /// The next song, whether the output decodes it: if so the CPU plays the current song to its end
    /// (`at_end`) and the output takes the next.
    probe: Option<Probe>,
    at_end: Option<usize>,
    takeover: Option<Takeover>,
}

/// The playable successor of queue index `after`. Queue edits invalidate this choice.
enum Probe {
    /// Opened as packets, for the output to judge once ready.
    Opening { after: usize, next: usize, opened: OpenResult },
    Judged { after: usize, decodes: bool },
}

impl Probe {
    fn after(&self) -> usize {
        match self {
            Probe::Opening { after, .. } | Probe::Judged { after, .. } => *after,
        }
    }
}

/// What the offload path did, kept while everything held for the music is dropped.
#[derive(Default)]
struct OffloadRecord {
    /// Torn tracks; at [`TEAR_DOWNS`] offload is given up (`refused`) for the engine's life.
    tear_downs: u32,
    refused: bool,
    /// Music was heard since the offload path started (ends a run of failing songs).
    heard: bool,
    /// The offloaded song's placing last reported: another is a repeat-one loop.
    seq: u64,
}

/// The outgoing entry's place captured before a command, failure, or handover replaces it.
#[derive(Debug, Clone, Copy)]
struct Leaving {
    index: usize,
    seq: Option<u64>,
    ms: i64,
    ended: bool,
}

struct Progress {
    write: crate::library::ProgressWriter,
    playing: Option<bool>,
    next_ms: i64,
}

impl Progress {
    // Use existing output wakes only. A parked entry has no progress until it actually plays.
    fn report(&mut self, now: i64, ms: i64, playing: bool, seek: bool) {
        if self.playing.is_none() && !playing {
            return;
        }
        if self.playing == Some(playing) && !seek && (!playing || now < self.next_ms) {
            return;
        }
        self.playing = Some(playing);
        self.next_ms = now + 60_000;
        (self.write)(ms, if playing { ProgressState::Playing } else { ProgressState::Paused });
    }
}

/// What the client was last told, and what it is still to be told.
#[derive(Default)]
struct Told {
    /// The song, by index and id (a new queue can put another song at the same index).
    heard: Option<(usize, ItemKey)>,
    /// The entry last reported, even if a duplicate took its index during an edit.
    heard_seq: Option<u64>,
    /// The audible song whose [`Status::file_quality`] has already been published (avoids cloning per burst).
    quality_for: Option<(usize, ItemKey)>,
    loops: u32,
    stalled: bool,
    /// Since when (engine ms) a stall has gone on, and whether it was logged ([`Worker::say_waits`]).
    waited: Option<(i64, bool)>,
    /// Music was heard playing at the last report, through any jump since.
    audible: bool,
    output_playing: bool,
    output_playing_jumps: u64,
    /// A start or jump is not heard yet: its place is said again on the first output clock reading that
    /// has it, the output's delay off the place said as it was made.
    awaiting_audio: bool,
    /// This reading is that first one.
    first_heard: bool,
    /// When the place is read again after a start or jump, whatever wakes the thread meanwhile, and how
    /// many times after that ([`LOOKS_AFTER_START_MS`], [`LOOKS_IN_STEP_MS`]).
    settles: Option<(i64, usize)>,
    placed: bool,
    seek_landed: bool,
    /// The jumps made by the last [`Event::Position`].
    landed_jumps: u64,
    /// The song plays at a mix's tempo: [`Event::Placed`] once it is back at its own.
    stretched: bool,
    asleep: bool,
    /// Position event interval and the next one due, ms.
    positions: Option<i64>,
    next_position: i64,
    /// A live stream's title, when playback reaches it, and the stream's queue index.
    title: Option<(Announced, i64, usize)>,
    /// The queue entry whose title is visible. Two entries can play the same station.
    announced_for: Option<u64>,
    /// While playing, the place last said (song, ms, engine ms when, the pace said), which clients run on.
    said: Option<(usize, i64, i64, f64)>,
    /// When the music written takes the place heard [`PLACE_DUE_MS`] or [`PLACE_NEAR_MS`] from the one
    /// said (engine ms).
    due: Option<i64>,
    /// The place last read (song, ms).
    read: Option<(usize, i64)>,
    /// How another device was followed, as last said.
    followed: Option<Followed>,
    /// The mixes last said ([`Event::Mixes`]); a jump pressed takes them off the status before it is said.
    mixes: (Option<i64>, Option<crate::MixSpan>),
    /// The reported song (`heard`) has not yet emitted [`Event::Left`].
    active: bool,
    /// Outgoing song place captured before a command, failure, or handover overwrote the player.
    leaving: Option<Leaving>,
    /// Exact end of the audible CPU period in ms (`position_us + until_next_song_us`) for `heard_seq`.
    period_end_ms: Option<(Option<u64>, i64)>,
    /// The currently reported song itself failed during this turn.
    heard_failed: bool,
    progress: Option<Progress>,
}

impl Told {
    /// A seek or jump landed since the last [`Event::Position`], `jumps` made so far.
    fn landing(&self, jumps: u64) -> bool {
        self.seek_landed || jumps != self.landed_jumps
    }
}

/// Where the position stood still since `since` (engine ms), and whether it did at the last look.
#[derive(Debug, Clone, PartialEq)]
struct Stall {
    since: i64,
    place: (Option<usize>, i64),
    standing: bool,
}

const PANICS_WITHIN_MS: i64 = 60_000;
/// This many panics within [`PANICS_WITHIN_MS`] stop playback until a command.
const PANICS_KEPT_ON: usize = 3;
/// Playing with the position still this long and no bytes on their way, the song is opened again from
/// scratch: an output that stopped taking music without saying so.
const STALL_RESTART_MS: i64 = 10_000;
/// A turn this long is logged ([`Worker::step`]).
const SLOW_TURN_MS: i64 = 1_000;
/// How long a title due before its stream is the one heard waits.
const TITLE_AGAIN_MS: i64 = 100;
/// Playing with no music heard this long is logged, with what the engine holds, and again once it comes.
const SLOW_MUSIC_MS: i64 = 3_000;
/// A standing position is looked at once more at this point, so a watching client sees it.
const STALL_SAY_MS: i64 = 5_000;
const STANDING_MS: i64 = 250;
/// Playing on the CPU with nothing else due, the position is still looked at this often (longer than a
/// burst, so never while music plays).
const STALL_GUARD_MS: i64 = 30_000;
/// A place heard this far from where the one last said runs on to is [`Event::Placed`].
const PLACE_LEFT_MS: i64 = 10;
/// The place said is held to only this long after it was said, unless it jumped ([`PLACE_LEAP_MS`]).
const PLACE_SETTLE_MS: i64 = 1_000;
/// What is said within this of the last word is an output starting (it finds its pace), not a jump.
const PLACE_STARTING_MS: i64 = 250;
/// A place heard this far from the one said jumped (a skipped silence): it is said at once.
const PLACE_LEAP_MS: i64 = 50;
/// While other devices play in step, a place this far from the one said as the output started is put right as
/// soon as the output has found its pace: they are about to start by it.
const PLACE_WRONG_MS: i64 = 30;
/// The music written moving the place this far from the one said (speed, a mix's tempo, a skipped
/// silence) is said where that happens, while other devices play in step ([`App::listened_along`]).
const PLACE_DUE_MS: i64 = 4;
/// A mix made that begins this soon is not made again for a song measured only now ([`Worker::replan_for_news`]).
const MIX_SETTLED_MS: i64 = 1_000;
/// The same for a seek bar, lyrics or a notification alone: a mix's tempo gliding is not said every second.
const PLACE_NEAR_MS: i64 = 50;
/// After a start or jump the place is read again this long after the reading before, ms: an output's
/// first delays are estimates, and the thread would sleep on them for all it wrote ahead.
const LOOKS_AFTER_START_MS: [i64; 2] = [PLACE_SETTLE_MS + 50, 3_000];
/// The same while other devices play in step: they start by what is said, and each correction said late has
/// them start again.
const LOOKS_IN_STEP_MS: [i64; 4] = [PLACE_STARTING_MS + 50, 300, 450, 3_000];
/// After a start, how far its place is from the leader's is looked at this much later, µs.
const LOOK_AFTER_START_US: i64 = 500_000;
/// A small scheduling delay may use a little of the startup reserve. Beyond it the
/// full reserve must still be there after trimming the expired frames, µs.
const START_LATE_US: i64 = 15_000;
/// Fade the preceding song during a host jump, leaving part of even the
/// shortest song switch for preparing the new one.
const PREPARE_FADE_MS: i64 = 100;
/// A start's fades, ms.
const START_FADE_MS: i64 = 10;
/// While a start waits to be heard, it looks at least this far apart, ms.
const START_HEARD_MS: i64 = 20;
/// A song the network would not bring is tried again this soon...
const WAIT_FIRST_MS: i64 = 5_000;
/// ...then this often, until it plays or the listener does something else.
const WAIT_EVERY_MS: i64 = 30_000;

/// Less than this to play while a song's bytes are on their way is [`Event::Buffering`].
const STALL_US: i64 = 200_000;
const TEAR_DOWNS: u32 = 2;
/// The dip the CPU takes a song over behind where it cannot start beside the output's decoder, down and up, ms.
const HAND_DIP_MS: i64 = 30;
/// How long the output's decoder takes to fall silent under the CPU's music, ms, and to have done it.
const TRAIL_FADE_MS: i64 = 20;
const TRAIL_GONE_MS: i64 = 60;
/// How long it plays on for other music to come, and for its own to be in step with it, ms.
const TRAIL_MS: i64 = 300;
const TRAIL_SAME_MS: i64 = 3_000;
/// How far ahead of what the decoder plays the CPU starts the same music beside it, ms: about what a track
/// takes to start and say its time.
const BESIDE_LEAD_MS: i64 = 200;
/// Chain changes closer together than this (a slider dragged) are made together.
const CHAIN_EVERY_MS: i64 = 100;
/// How far ahead of the output's decoder the CPU opens an offloaded song it takes over.
pub const REMAKE_LEAD_MS: i64 = 120;

/// The fetches of an engine on `clock`: their arrival rates are measured on it, and it is told when their
/// loaders take bytes in.
fn fetching_on<C: Clock + Sync>(clock: &C) -> Fetching {
    Fetching::timed(clock.clone())
}

/// The engine's worker over `library`, `app` and `queue`, taking commands from `rx`; `woken` wakes it
/// for a device change sent through `devices`.
#[allow(clippy::too_many_arguments)]
fn worker<L, A, Q, E, C>(library: L, app: A, queue: Q, output: Box<dyn AudioOutput>, offload: Option<Box<dyn OffloadOutput>>, config: Config, clock: C, rx: Receiver<Command>, devices: Sender<Command>, woken: Box<dyn Fn() + Send + Sync>, events: E, status: (Arc<Mutex<Status>>, Arc<AtomicU32>), fetching: Arc<Fetching>) -> Worker<L, A, Q, E, C>
where
    L: Library,
    A: App,
    Q: Queue,
    E: FnMut(Event),
    C: Clock + Sync,
{
    let woken: Arc<dyn Fn() + Send + Sync> = Arc::from(woken);
    let (told, wake, wake_app) = (devices.clone(), woken.clone(), woken.clone());
    // Plugins' data comes from their own threads.
    let prepared: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if told.send(Command::Prepared).is_ok() {
            wake();
        }
    });
    let mut track = RingTrack::new(output);
    // Keep reports from different threads in send order. Count changes by the same key
    // as CoreApp, so repeated reports from opening a stream don't cancel a live request.
    let reports = app.pending_outputs().map(|pending| (pending, Mutex::new(None)));
    track.watch(Arc::new(move |d| {
        let sent = if let Some((pending, previous)) = &reports {
            let key = nori_player::outputs::key(d.kind, &d.name);
            let mut last = previous.lock();
            let change = (last.as_ref() != Some(&key)).then(|| {
                *last = Some(key);
                pending.fetch_add(1, Ordering::Release);
                OutputChange(pending.clone())
            });
            devices.send(Command::Device(d, change))
        } else {
            devices.send(Command::Device(d, None))
        };
        if sent.is_ok() {
            woken();
        }
    }));
    let songs = Sources::new(library, load_control(config.memory_mb), config.platform, clock.waits(), std::thread::current(), fetching);
    let mut app = app;
    let working = clock.clone();
    app.wakes_with(wake_app, Arc::new(move |on| working.loading(on)));
    let player = Player::build(songs, queue, app, track);
    Worker::new(player, offload.map(Offload::new), rx, events, status, config, clock, prepared)
}

/// An engine its caller runs ([`Engine::driven`]).
pub struct Driven<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock>(Worker<L, A, Q, E, C>);

impl<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock> Driven<L, A, Q, E, C> {
    /// Takes the commands sent and plays on: ms until the next turn is due (`None`: when woken), or
    /// `None` once the engine stopped.
    pub fn turn(&mut self) -> Option<Option<i64>> {
        let next = self.0.step()?;
        let apart = self.0.p.tracks.turns.as_mut().and_then(crate::apart::Turns::turn);
        Some([next, apart].into_iter().flatten().min())
    }

    /// The sound installed in the sample processor after the last turn.
    #[cfg(feature = "testing")]
    pub fn applied_sound(&self) -> &Sound {
        &self.0.p.sink.settings().sound
    }

    /// The offload preference, even on a test output without a decoder.
    #[cfg(feature = "testing")]
    pub fn offload_enabled(&self) -> bool {
        self.0.settings.offload
    }

    /// Song `id` to read again, while all of it is kept in memory to play.
    pub fn held(&self, id: &ItemKey) -> Option<Box<dyn symphonia::core::io::MediaSource>> {
        self.0.p.tracks.held(id)
    }
}

struct Worker<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock> {
    p: Player<Sources<L>, RingTrack, A, Q>,
    off: Option<Offload>,
    rx: Receiver<Command>,
    events: E,
    status: Arc<Mutex<Status>>,
    /// The handle's count of presses the status shows ahead of this worker.
    pressed: Arc<AtomicU32>,
    clock: C,
    /// The plan being worked out was asked for by [`Worker::replan_for_news`], not by the listener.
    for_news: bool,
    /// News that came as a mix was about to begin, to be followed once it has.
    news_waits: bool,
    settings: Settings,
    applied: Option<Applied>,
    facts: OutputFacts,
    idle_release_ms: i64,
    watch: Option<crate::watch::Watcher>,
    /// See [`Engine::on_wake`].
    woken: Option<Woken>,
    playback: Playback,
    /// The jump at hand crosses over from what is heard ([`Worker::switch`]).
    crossing: bool,
    dip: Option<Dip>,
    parked: Option<Parked>,
    /// Queue entry the listener asked to stop after, even while neither output holds it.
    sleep_after: Option<u64>,
    /// Paused: when the output is let go.
    idle_at: Option<i64>,
    /// Tries since music was last heard, for the time to the next.
    tries: u32,
    releases: u64,
    /// Jumps and plays taken off the channel.
    jumps: u64,
    plays: u64,
    gain_changed: bool,
    /// Why the settings and output do not allow offload; `None` when they do.
    blocked: Option<&'static str>,
    h: Handover,
    record: OffloadRecord,
    told: Told,
    /// The queue's entries as last seen, to find the parked place and the offloaded songs again.
    seqs: Arc<Vec<u64>>,
    /// Chain settings waiting for [`CHAIN_EVERY_MS`] since the last change at `chain_at`.
    chain_wanted: Option<ChainSettings>,
    chain_at: i64,
    panics: VecDeque<i64>,
    stall: Option<Stall>,
    /// The song last opened again from scratch: the same with nothing heard since has failed.
    restarted: Option<ItemKey>,
    /// A jump under way: a panic during it restarts there.
    jumping: Option<(usize, i64)>,
    /// Entry opened by a jump but not reported yet. A queue refresh may arrive in between.
    jumped_to: Option<u64>,
    /// Why the song plays on the CPU, in words: kept to compare with the status's without allocating.
    why: String,
    /// Another device's playback followed, and its speed and pitch.
    following: Option<Following>,
    /// Whose card the music plays through ([`Engine::set_card`]).
    card: Card,
    /// Override for the fresh local card supplied after a cast. None keeps its startup choice,
    /// Some(None) explicitly returns to the system default.
    selected_output: Option<Option<String>>,
    /// A cast's device plays the songs ([`Engine::play_elsewhere`]): the place is the parked one.
    away: Option<Away>,
    /// The volume and route plugins' stages read.
    around: nori_player::stage::Around,
    /// Sends [`Command::Prepared`], for the plugins' preparation.
    prepared: Arc<dyn Fn() + Send + Sync>,
    focus: focus::Focused,
    #[cfg(feature = "plugins")]
    receiver: Option<Box<receiver::Listening>>,
}

impl<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock> Worker<L, A, Q, E, C> {
    #[allow(clippy::too_many_arguments)]
    fn new(p: Player<Sources<L>, RingTrack, A, Q>, off: Option<Offload>, rx: Receiver<Command>, events: E, (status, pressed): (Arc<Mutex<Status>>, Arc<AtomicU32>), config: Config, clock: C, prepared: Arc<dyn Fn() + Send + Sync>) -> Self {
        let seqs = p.queue.read(|q| q.seqs().clone());
        let (idle_release_ms, watch) = (config.idle_release_ms, config.watch);
        let mut w = Worker {
            p,
            off,
            rx,
            events,
            status,
            pressed,
            clock,
            for_news: false,
            news_waits: false,
            settings: Settings::default(),
            applied: None,
            facts: OutputFacts::default(),
            idle_release_ms,
            watch,
            woken: None,
            playback: Playback::Idle,
            crossing: false,
            dip: None,
            parked: None,
            sleep_after: None,
            idle_at: None,
            tries: 0,
            releases: 0,
            jumps: 0,
            plays: 0,
            gain_changed: false,
            // Set by the first `apply`, before anything reads it.
            blocked: Some("the settings are not applied yet"),
            h: Handover::default(),
            record: OffloadRecord::default(),
            told: Told::default(),
            seqs,
            chain_wanted: None,
            chain_at: i64::MIN / 2,
            panics: VecDeque::new(),
            stall: None,
            restarted: None,
            jumping: None,
            jumped_to: None,
            why: String::new(),
            following: None,
            card: Card::Own,
            selected_output: None,
            away: None,
            around: nori_player::stage::Around::default(),
            prepared,
            focus: focus::Focused::default(),
            #[cfg(feature = "plugins")]
            receiver: None,
        };
        w.apply(config.settings);
        w
    }

    /// Engine time, ms.
    fn now(&self) -> i64 {
        self.clock.now_ms() + 1_000
    }

    /// A turn per wake. A panicking turn is reported and the song opened again ([`Worker::recover`]):
    /// a dead thread once left the app claiming to play in silence.
    fn run(mut self) {
        while let Some(wake) = self.step() {
            match wake {
                Some(0) => continue,
                w => self.clock.sleep(w.map(|ms| ms as u64)),
            }
        }
    }

    /// One turn, a panicking one recovered: ms until the next (`None`: until woken), or `None` to stop. A
    /// turn held up (a device slow to start, a callback waiting) is logged: nothing else runs meanwhile.
    fn step(&mut self) -> Option<Option<i64>> {
        let started = self.now();
        let wake = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.turn())) {
            Ok(w) => w,
            Err(p) => Some(self.panicked(panic_words(&*p))),
        };
        let took = self.now() - started;
        if took >= SLOW_TURN_MS {
            self.p.app.log(&format!("one turn of the engine took {took} ms"));
        }
        // Once per wake: a turn that goes on at once is part of the same wake.
        if let (Some(woken), Some(w)) = (&self.woken, wake) {
            if w != Some(0) {
                woken();
            }
        }
        wake
    }

    /// After a panicking turn: recovers (itself guarded), or waits for a command.
    fn panicked(&mut self, mut why: String) -> Option<i64> {
        let now = self.now();
        for _ in 0..=PANICS_KEPT_ON {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.recover(now, &why))) {
                Ok(true) => return Some(1),
                Ok(false) => break,
                Err(p) => why = panic_words(&*p),
            }
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.p.app.log("the engine's thread panicked again and again: it waits for a command");
            if self.state() == State::Playing {
                self.stopped();
                self.set_state(State::Paused);
            }
        }));
        None
    }

    /// One wake: the commands, the music, the status and events. Returns how long to sleep, or `None`
    /// to stop.
    fn turn(&mut self) -> Option<Option<i64>> {
        self.clock.woke();
        loop {
            match self.rx.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    self.shutdown();
                    return None;
                }
                Ok(c) => {
                    if c.pressed() {
                        self.pressed.fetch_sub(1, Ordering::AcqRel);
                    }
                    // A receiver's status updates can arrive while paused. Only
                    // its playout needs to keep the CPU awake.
                    #[cfg(feature = "plugins")]
                    if self.receiver.is_some() || matches!(c, Command::Receiver(_)) {
                        self.command(c);
                        continue;
                    }
                    // Kept awake for the command's work; `follow_awake` may let go at the end.
                    self.say_awake(true);
                    self.command(c)
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            return Some(self.listen());
        }
        let now = self.now();
        self.due(now);
        self.follow_gain();
        if self.p.app.measured() || self.news_waits {
            self.replan_for_news();
        }
        if self.p.app.planned() {
            self.take_plan();
        }
        self.start_again_if_changed();
        if let Some(id) = self.p.tracks.failed_prefetch() {
            // Commands can remove or replace the successor during a plugin search.
            let stop = self.chip().and_then(|o| o.stop_after);
            let next = self.current().and_then(|i| self.p.queue.prefetch_after(i, stop));
            if next.is_some_and(|n| self.p.id_at(n) == id) {
                self.p.tracks.prefetch_original(&id);
            }
        }
        if self.offloading() {
            self.turn_offload(now);
        } else {
            // The burst's estimate of what the device holds drifts; the ring's fill is exact.
            if self.p.playing() && !self.p.source_ended() && self.p.sink.track.left_us() <= self.p.sink.track.low_us() {
                self.p.burst.restart();
            }
            self.p.sink.track.step();
            if self.p.sink.track.wants_again() && !self.p.again() {
                self.p.sink.track.go_on();
            }
            self.p.turn(now);
            self.follow_trail(now);
            self.follow_offload_ahead();
        }
        self.check();
        self.announce(now);
        // turn() samples the output before rendering. A mix can take long
        // enough to look like drift against the leader's clock in follow_lead.
        if self.following.is_some() && self.p.playing() {
            let after = self.now();
            if after > now {
                self.p.clock(after);
            }
        }
        self.report(now);
        self.follow_lead(now);
        self.say_followed();
        self.follow_why();
        self.restart_if_moved();
        self.restart_if_stalled(now);
        self.watch(now);
        self.follow_awake();
        // A flush made this turn reaches the device now, with the music after it in the ring.
        self.p.sink.track.tell_flush();
        self.p.sink.track.turned();
        Some(self.wake_in(now))
    }

    /// The CPU may sleep only while offloaded, fed, and nothing else is under way, or while a song waits
    /// for the network.
    fn follow_awake(&mut self) {
        let h = &self.h;
        let quiet = self.dip.is_none() && h.trailing.is_none() && h.takeover.is_none() && h.probe.is_none() && h.at_end.is_none() && self.parked.is_none();
        // Waiting for the network, nothing plays: the next try comes when the device wakes or the network does.
        // Following, a song whose bytes came starts at its moment.
        let waits = self.waiting() && (self.following.is_none() || self.parked.is_some() || self.p.waiting_for_bytes());
        let sleeps = waits || self.playback == Playback::Playing && quiet && self.chip().is_some_and(Offload::lets_cpu_sleep);
        self.say_awake(!sleeps);
    }

    fn say_awake(&mut self, awake: bool) {
        if awake == self.told.asleep {
            self.told.asleep = !awake;
            self.status.lock().awake = awake;
            (self.events)(Event::Awake(awake));
        }
    }

    /// Some song's bytes are awaited (a test's clock stands still meanwhile).
    fn waiting_for_bytes(&self) -> bool {
        let h = &self.h;
        self.p.waiting_for_bytes() || h.takeover.as_ref().is_some_and(|m| !m.ready) || matches!(h.probe, Some(Probe::Opening { .. })) || self.off.as_ref().is_some_and(Offload::waiting_for_bytes)
    }

    // ---- the CPU and offload paths as one player ----

    /// The offload path, when it holds the song (or the song starting there is still opening).
    fn chip(&self) -> Option<&Offload> {
        self.off.as_ref().filter(|o| o.active())
    }

    fn chip_mut(&mut self) -> Option<&mut Offload> {
        self.off.as_mut().filter(|o| o.active())
    }

    fn offloading(&self) -> bool {
        self.chip().is_some()
    }

    fn playing(&self) -> bool {
        self.chip().map_or(self.p.playing(), Offload::playing)
    }

    /// Playing and no pause fading.
    fn going(&self) -> bool {
        matches!(self.playback, Playback::Playing | Playback::Waiting { .. })
    }

    /// Holding a song the network would not bring.
    fn waiting(&self) -> bool {
        matches!(self.playback, Playback::Waiting { .. })
    }

    fn pausing(&self) -> bool {
        matches!(self.playback, Playback::Pausing { .. })
    }

    fn state(&self) -> State {
        self.playback.state()
    }

    fn current(&self) -> Option<usize> {
        self.chip().map_or(self.p.current(), Offload::current)
    }

    /// The song and place the seek bar shows: in a mix, the outgoing song until the takeover.
    fn shown(&mut self) -> Option<(usize, i64)> {
        if !self.offloading() {
            let seen = self.p.bar();
            if let Some(i) = seen.index {
                return Some((i, seen.ms));
            }
        }
        let i = self.current()?;
        Some((i, self.position_ms()))
    }

    fn position_ms(&mut self) -> i64 {
        match self.chip_mut() {
            Some(o) => o.heard().map_or(0, |h| h.1),
            None => self.p.position_ms(),
        }
    }

    fn go_on(&mut self) {
        match self.chip_mut() {
            Some(o) => o.play(),
            None => self.p.resume(),
        }
    }

    fn halt(&mut self) {
        self.end_trail();
        match self.chip_mut() {
            Some(o) => o.pause(),
            None => self.p.pause(),
        }
    }

    /// Fades the path that holds the song from `from` (or where it is) to `to` over `ms`. Returns how long
    /// until the fade's end is heard, ms.
    fn ramp(&mut self, from: Option<f32>, to: f32, ms: i64) -> i64 {
        let now = self.now();
        if to == 0.0 && self.h.trailing.as_ref().is_some_and(|t| t.gone_at.is_none()) {
            self.off.as_mut().expect("trailing").ramp(None, to, ms, now);
        }
        match self.chip_mut() {
            Some(o) => {
                o.ramp(from, to, ms, now);
                ms
            }
            None => self.p.sink.track.ramp(from, to, ms),
        }
    }

    /// Queue index `i` from `ms`: offloaded when allowed (the song decides once open), else on the CPU.
    fn jump(&mut self, i: usize, ms: i64) {
        self.jump_with(i, ms, Patience::Full);
    }

    /// [`Worker::jump`], the song's server waited for as `patience` says.
    fn jump_with(&mut self, i: usize, ms: i64, patience: Patience) {
        self.open_entry(i, ms, patience, true);
    }

    fn open_entry(&mut self, i: usize, ms: i64, patience: Patience, resume: bool) {
        if !self.same_heard(i) {
            self.capture_leaving(self.now(), false);
        }
        self.jumped_to = self.seqs.get(i).copied();
        self.jumping = Some((i, ms));
        self.told.title = None;
        self.told.quality_for = None;
        (self.h.probe, self.h.at_end, self.h.takeover) = (None, None, None);
        if self.crossing {
            // On the CPU whatever the song: the output's decoder takes the next one from its start.
            let beside = self.offloading() && self.trail(TRAIL_MS).is_some();
            if beside || self.h.trailing.is_some() && !self.p.sink.track.opened() {
                self.p.sink.track.beside(Some(Beside::Soon));
            }
            self.p.open_entry(i, ms, patience, resume);
            if beside {
                self.p.resume();
            }
        } else if self.offload_wanted() {
            if !self.offloading() {
                // Never both outputs open at once.
                self.p.pause();
                self.release_cpu();
                self.p.sink.track.release();
            }
            let going = self.going();
            self.p.handed_over();
            let off = self.off.as_mut().expect("offload is wanted only with an offload output");
            let playing = off.playing() || going;
            let i = off.start(i, ms, resume, patience, &mut self.p.tracks, &self.p.queue);
            if playing {
                off.play();
            }
            // A song placed again for a jump is not a repeat-one loop.
            (self.record.heard, self.record.seq) = (false, 0);
            self.p.queue.moved_to(i);
        } else {
            self.leave_offload();
            self.p.open_entry(i, ms, patience, resume);
        }
        self.restore_sleep_timer();
        self.jumping = None;
    }

    /// Releases the offload path; returns where it was.
    fn leave_offload(&mut self) -> Option<(usize, i64)> {
        self.h.trailing = None;
        self.p.sink.track.beside(None);
        self.off.as_mut()?.release()
    }

    /// The CPU's output can come in beside the output's decoder, which is heard.
    fn beside_chip(&mut self) -> bool {
        self.chip().is_some_and(Offload::audible) && !self.facts.usb && !self.record.refused && matches!(self.card, Card::Own) && self.p.sink.track.beside(None)
    }

    /// Leaves the output's decoder playing what it holds, at most for `ms`, until the CPU's music is heard.
    /// Returns the queue index and place heard now, µs.
    fn trail(&mut self, ms: i64) -> Option<(usize, i64)> {
        let now = self.now();
        let at = self.off.as_mut()?.trail(now)?;
        self.h.trailing = Some(Trailing { quiet_at: now + ms, known: false, gone_at: None });
        Some(at)
    }

    /// Silences the decoder left as the CPU's music is heard, then lets it go.
    fn follow_trail(&mut self, now: i64) {
        let Some(t) = self.h.trailing.as_mut() else { return };
        let Some(off) = self.off.as_mut().filter(|o| o.trailing()) else {
            self.h.trailing = None;
            return;
        };
        if !t.known {
            if let Some(ms) = self.p.sink.track.came_in_ms() {
                (t.quiet_at, t.known) = (now + ms, true);
            }
        }
        if t.gone_at.is_none() && now >= t.quiet_at {
            off.ramp(None, 0.0, TRAIL_FADE_MS, now);
            t.gone_at = Some(now + TRAIL_GONE_MS);
        }
        off.follow_fade(now);
        if t.gone_at.is_some_and(|at| now >= at) {
            self.leave_offload();
            self.p.app.log("the CPU took over from the output's decoder");
        }
    }

    fn end_trail(&mut self) {
        if self.h.trailing.is_some() {
            self.leave_offload();
        }
    }

    /// The CPU plays song `i` from `ms` (opened ahead as `opened` if given), the offload path let go.
    /// Returns the level to come back up from when playing.
    fn onto_cpu(&mut self, i: usize, ms: i64, opened: Option<(ItemKey, Demuxed, i64)>) -> Option<f32> {
        let playing = self.going();
        self.leave_offload();
        match opened {
            Some(o) => self.p.jump_from(i, ms, o),
            None => self.p.jump(i, ms),
        }
        self.restore_sleep_timer();
        self.told.placed = true;
        playing.then(|| {
            self.p.resume();
            0.0
        })
    }

    /// Runs the offload path's turn; the CPU takes over where it hands the song back.
    fn turn_offload(&mut self, now: i64) {
        let Worker { p, off, .. } = self;
        let Some(off) = off.as_mut() else { return };
        let (app, max) = (&mut p.app, p.gain_max);
        let (index, ms, refused, download) = match off.turn(now, &mut p.tracks, &p.queue, &mut |q, i| app.gain(q, i).min(max)) {
            Step::Fine => return,
            Step::ToPcm { index, ms, refused, download } => (index, ms, refused, download),
            Step::Failed { index, ms, kind, why, alternate } => return self.failed_offloaded(index, ms, kind, why, false, alternate),
        };
        if refused {
            self.record.tear_downs += 1;
            self.p.app.log(&format!("the offloaded track failed ({} times): the CPU plays on", self.record.tear_downs));
            if self.record.tear_downs >= TEAR_DOWNS && !self.record.refused {
                self.record.refused = true;
                self.apply(self.settings.clone());
            }
        }
        let opened = download.and_then(|paths| {
            let id = self.p.id_at(index);
            let reader = self.p.tracks.decode_download(&id, &paths, ms)?;
            Some((id, reader, ms))
        });
        self.onto_cpu(index, ms, opened);
    }

    /// Offloaded song `i` failed for its bytes at `ms`: the CPU takes the place and the failure rules
    /// decide; nothing follows it when `last`.
    fn failed_offloaded(&mut self, i: usize, ms: i64, kind: PlaybackError, why: String, last: bool, alternate: Option<String>) {
        if self.told.active && self.told.leaving.is_none() && self.told.heard.as_ref().is_some_and(|(h, _)| *h == i) {
            self.told.leaving = Some(Leaving { index: i, seq: self.told.heard_seq, ms: ms.max(0), ended: false });
        }
        let playing = self.going();
        self.leave_offload();
        let retry = alternate.is_some() && !last;
        self.p.give_up(i, ms, kind, why, last, alternate);
        if retry {
            self.restore_sleep_timer();
        }
        self.told.placed = true;
        if playing {
            self.p.resume();
        }
    }

    /// Offload wanted while the CPU plays: when the output decodes the next song, the CPU plays the
    /// current one to its end and hands over there (as media3 reconfigures its sink at a boundary).
    /// Nothing is probed while the song waits for its own bytes: a song that would not come is skipped before.
    fn follow_offload_ahead(&mut self) {
        if self.h.at_end.is_some() {
            if self.p.stopping_after() == self.h.at_end {
                if self.p.ends_with_current() {
                    return;
                }
                // What was read past the song could not be dropped after all.
                self.p.pause_at_end(false);
            }
            // The player went elsewhere: the song it is at is looked at anew.
            (self.h.at_end, self.h.probe) = (None, None);
            return;
        }
        if !self.offload_wanted() || !self.p.playing() || self.p.starved() {
            return;
        }
        let Some(cur) = self.p.current() else { return };
        // Choosing the next playable song can consult settings and scan the shuffle order.
        // Do it once for this song instead of on every turn.
        if self.h.probe.as_ref().is_none_or(|p| p.after() != cur) {
            // The chip can take the next pass of this entry even when there is nothing to prefetch.
            self.h.probe = self.p.queue.next_playable(cur, self.p.stopping_after()).map(|next| {
                let opened = self.p.tracks.open_packets(&self.p.id_at(next), 0, true, Patience::Full);
                Probe::Opening { after: cur, next, opened }
            });
        }
        if let Some(Probe::Opening { opened: Ok(r), .. }) = self.h.probe.as_mut() {
            if !r.ready() {
                return;
            }
        }
        // The offload path opens the song anew.
        if let Some(Probe::Opening { after, next, opened }) = self.h.probe.take_if(|p| matches!(p, Probe::Opening { .. })) {
            let decodes = self.judge(next, opened).is_none();
            self.h.probe = Some(Probe::Judged { after, decodes });
        }
        if matches!(self.h.probe, Some(Probe::Judged { decodes: true, .. })) && self.p.stopping_after().is_none() {
            if self.p.end_with_current() {
                self.p.app.log("offload takes over at the next song");
                self.h.at_end = Some(cur);
            } else {
                // Too close to its end: the handover waits a song.
                self.h.probe = Some(Probe::Judged { after: cur, decodes: false });
            }
        }
    }

    /// The CPU holds a song the output would decode, as far as that is known without waiting.
    fn decodes_current(&mut self) -> bool {
        if !self.offload_wanted() || self.offloading() || self.parked.is_some() || self.p.stopped_at().is_some() {
            return false;
        }
        let Some(i) = self.p.current() else { return false };
        let mut opened = self.p.tracks.open_packets(&self.p.id_at(i), 0, true, Patience::Full);
        opened.as_mut().is_ok_and(|r| r.ready()) && self.judge(i, opened).is_none()
    }

    /// Why the output would not decode song `i` as `opened`, noted as why it plays on the CPU.
    fn judge(&mut self, i: usize, opened: OpenResult) -> Option<OnCpu> {
        let level = self.gain_of(i);
        let Worker { p, off, .. } = self;
        let off = off.as_mut().expect("an offload output");
        let why = match &opened {
            Ok(r) => {
                let album = off.in_album(i, &p.tracks, &p.queue);
                off.refuses(r, album, level)
            }
            Err(_) => Some(OnCpu::Unread),
        };
        if why.is_some() {
            off.on_cpu = why.clone();
        }
        why
    }

    /// Playback moves to `s`; a pause stays fading until its end is heard.
    fn set_state(&mut self, s: State) {
        let to = match s {
            State::Idle => Playback::Idle,
            State::Playing => Playback::Playing,
            State::Paused if self.pausing() => self.playback,
            State::Paused => Playback::Paused,
            // A pause can race the last samples or the offload track's end notification.
            State::Ended if self.playback == Playback::Playing => Playback::Exhausted,
            State::Ended => Playback::StoppedAtEnd,
        };
        self.set(to);
    }

    fn set(&mut self, to: Playback) {
        let old = std::mem::replace(&mut self.playback, to);
        if matches!(old, Playback::Waiting { .. }) && !self.waiting() {
            self.status.lock().waiting = false;
            (self.events)(Event::Waiting(false));
        }
        let (was, s) = (old.state(), to.state());
        if was != s {
            self.idle_at = matches!(s, State::Paused | State::Ended).then(|| self.now() + self.idle_release_ms);
            let mut st = self.status.lock();
            if s == State::Playing {
                // The place held while stopped runs on from now, not from when it stopped.
                st.played();
            }
            // Loading until this turn's report says it is heard.
            st.buffering = s == State::Playing && !self.told.audible;
            st.state = s;
            drop(st);
            let now = self.now();
            self.report(now);
            if s == State::Ended {
                self.say_left_ended(now);
            }
            (self.events)(Event::State(s));
        }
    }

    /// A pending title belongs to the audio being discarded, even if we reopen the same station.
    fn release_cpu(&mut self) -> Option<(usize, i64)> {
        self.told.title = None;
        self.p.release()
    }

    /// Paused or ended long enough: lets the device and the song's bytes go, keeping a paused place
    /// (after the end, play starts the queue's current song anew).
    fn release(&mut self) {
        self.idle_at = None;
        if self.playing() || self.parked.as_ref().is_some_and(|p| !p.is_chosen()) {
            return;
        }
        let at = self.leave_offload().or_else(|| self.release_cpu());
        if self.parked.is_none() && self.state() != State::Ended {
            self.parked = at.map(Parked::let_go);
        }
        self.p.sink.track.release();
        self.p.tracks.let_go();
        self.releases += 1;
    }

    /// Lets the device go (it failed, or offload is wanted while paused), keeping the place.
    fn let_go(&mut self) {
        if self.parked.as_ref().is_some_and(|p| !p.is_chosen()) {
            return;
        }
        let at = self.release_cpu();
        if self.parked.is_none() {
            self.parked = at.map(Parked::let_go);
        }
        self.p.sink.track.release();
    }

    /// After the output was let go, opens the song again where it was; false when it was not let go.
    fn reopen(&mut self) -> bool {
        let Some(p) = self.parked.take_if(|p| !p.is_chosen()) else { return false };
        self.open_entry(p.at, p.ms, Patience::Full, p.resume);
        // Releasing the output during a pause did not start a new play of the song.
        if let (Some(seq), Some(end)) = (self.told.heard_seq, self.told.mixes.0) {
            self.p.restore_mix_in(seq, end);
        }
        true
    }

    /// A turn panicked: reported, and the song opened again from scratch ([`Worker::start_again`]);
    /// after [`PANICS_KEPT_ON`] within [`PANICS_WITHIN_MS`] playback stops instead. Returns whether the
    /// music goes on.
    fn recover(&mut self, now: i64, why: &str) -> bool {
        while self.panics.front().is_some_and(|t| now - t > PANICS_WITHIN_MS) {
            self.panics.pop_front();
        }
        self.panics.push_back(now);
        // A server-owned stream has no song to reopen. Never fall back to
        // fetching the local queue if the receiver or its output panicked.
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            self.stop_receiving();
            self.focus_paused();
            (self.events)(Event::Error { id: None, kind: PlaybackError::Other, message: format!("the receiver failed: {why}") });
            return self.panics.len() < PANICS_KEPT_ON;
        }
        let on = self.jumping.map(|j| j.0).or_else(|| self.current()).or_else(|| self.p.queue.read(|q| q.current())).map(|i| self.p.id_at(i));
        let song = on.as_ref().map(|id| format!(" on {id}")).unwrap_or_default();
        let id = on;
        if self.panics.len() >= PANICS_KEPT_ON {
            self.p.app.log(&format!("the engine's thread panicked{song} ({why}), {} times within a minute: playback stops", self.panics.len()));
            self.jumping = None;
            self.let_go_of_everything();
            self.p.tracks.let_go();
            (self.events)(Event::Error { id, kind: PlaybackError::Other, message: format!("the player failed: {why}") });
            self.stopped();
            self.set_state(State::Paused);
            return false;
        }
        self.p.app.log(&format!("the engine's thread panicked{song} ({why}): the music is made again from scratch"));
        (self.events)(Event::Error { id, kind: PlaybackError::Other, message: format!("the player panicked ({why}): the song is opened again from scratch") });
        self.start_again(&format!("a panic: {why}"));
        true
    }

    /// Drops everything held for the music, returning the last audible place.
    fn let_go_of_everything(&mut self) -> Option<(usize, i64)> {
        let h = std::mem::take(&mut self.h);
        if h.at_end.is_some() {
            self.p.pause_at_end(false);
        }
        (self.dip, self.parked, self.stall) = (None, None, None);
        self.faded();
        self.unstall();
        let offloaded = self.leave_offload();
        let cpu = self.release_cpu();
        self.p.sink.track.release();
        offloaded.or(cpu)
    }

    /// Opens the song again from scratch where the ear is, its bytes and cache entry dropped
    /// ([`Library::forget`]). The same song again with nothing heard since fails as a song that would
    /// not play.
    fn start_again(&mut self, why: &str) {
        let playing = self.state() == State::Playing;
        let jumping = self.jumping.take();
        let released = self.let_go_of_everything();
        let at = jumping.or(released).or_else(|| self.p.queue.read(|q| q.current()).map(|i| (i, 0)));
        let Some((i, ms)) = at.filter(|&(i, _)| i < self.p.queue.read(|q| q.len())) else {
            self.p.tracks.let_go();
            return;
        };
        let ms = ms.max(0);
        let id = self.p.id_at(i);
        self.p.tracks.forget(&id);
        if self.restarted.as_ref() == Some(&id) {
            self.restarted = None;
            self.p.app.log(&format!("{id} made no music again ({why}): it counts as a song that would not play"));
            self.p.give_up(i, ms, PlaybackError::Other, format!("no music came of it ({why})"), false, None);
        } else {
            self.restarted = Some(id.clone());
            self.p.app.log(&format!("{id} is opened again from scratch at {ms} ms ({why})"));
            self.jump(i, ms);
        }
        if playing && self.p.stopped_at().is_none() && self.current().is_some() {
            self.go_on();
            self.ramp(Some(0.0), 1.0, HAND_DIP_MS);
            self.set_state(State::Playing);
        }
    }

    /// Borrow the queue key only for the lookup. The loader can lock its own state.
    fn loading_at(&self, i: usize) -> Option<Cow<'_, Arc<Loader>>> {
        self.p.queue.read(|q| self.p.tracks.loading(q.ids().get(i)?))
    }

    /// The song played, or jumped to, read from a server whose copy of it changed meanwhile
    /// ([`crate::source::Loader::changed`]): opened again from scratch where the ear is, before its mixed bytes fail it.
    fn start_again_if_changed(&mut self) {
        let Some(i) = self.jumping.map(|j| j.0).or_else(|| self.current()) else { return };
        if self.loading_at(i).is_some_and(|l| l.changed()) {
            self.start_again("its server's copy changed while it was read");
        }
    }

    /// Whether the bytes the music waits for are still being fetched (the song being read, or the next
    /// once that is read to its end).
    fn bytes_coming(&self) -> bool {
        if let Some(o) = self.chip() {
            return o.waiting_for_bytes();
        }
        let Some(r) = self.p.reading_index().filter(|_| self.p.waiting_for_bytes()) else { return false };
        let next = self.p.queue.next_playable(r, self.p.stopping_after());
        [Some(r), next].into_iter().flatten().any(|i| self.loading_at(i).is_some_and(|l| l.fetching()))
    }

    /// The song's source changed after some of its bytes came ([`crate::Loader::moved`]): it opens again
    /// from scratch where the ear is, from the next way to it, its bytes and decoder new.
    fn restart_if_moved(&mut self) {
        let Some(i) = self.current() else { return };
        if self.p.tracks.loading(&self.p.id_at(i)).is_some_and(|l| l.moved()) {
            self.start_again("its source changed");
        }
    }

    /// While music should move, opens the song again from scratch ([`Worker::start_again`]) once the
    /// position stood still [`STALL_RESTART_MS`] with no bytes on their way.
    fn restart_if_stalled(&mut self, now: i64) {
        if !(self.going() && !self.waiting() && !self.joins() && self.dip.is_none() && self.parked.is_none() && self.p.queue.read(|q| !q.is_empty())) {
            self.stall = None;
            return;
        }
        // A held ending advances the reader early. Its position can then stand
        // still for the whole run-up. Watch the last actual output reading,
        // without the seek bar's extrapolation through a stalled device.
        let heard = self.p.heard();
        let ms = if !self.offloading() && heard.id.is_some() { heard.us / 1000 } else { self.position_ms() };
        let place = (self.current(), ms);
        let mut q = match self.stall.take() {
            // Turns close together see a moving place unmoved.
            Some(q) if q.place == place => Stall { standing: now - q.since >= STANDING_MS, ..q },
            Some(_) => {
                // Moving: a song opened again plays.
                self.restarted = None;
                Stall { since: now, place, standing: false }
            }
            None => Stall { since: now, place, standing: false },
        };
        // Bytes on their way fail through their request's own stall; an offloaded track has its own
        // watchdog, which knows how long a platform's count may stand still.
        if self.bytes_coming() || self.off.as_ref().is_some_and(Offload::watching) {
            q.since = now;
            q.standing = false;
        }
        let long = now - q.since;
        self.stall = Some(q);
        if long >= STALL_RESTART_MS {
            let words = self.words((self.p.sink.track.filled_us() + self.p.sink.track.latency_us()) / 1000);
            self.p.app.log(&format!("playing, and the music stood still for {long} ms with nothing on its way: {words}"));
            let id = self.current().map(|i| self.p.id_at(i));
            (self.events)(Event::Error { id, kind: PlaybackError::Other, message: format!("no music for {} s while playing: the song is opened again from scratch", long / 1000) });
            self.start_again(&format!("the music stood still for {long} ms"));
        }
    }

    /// The output device changed: the app may give it its own sound.
    fn device(&mut self, d: Device, pending: Option<OutputChange>) {
        if let Some(off) = self.off.as_mut() {
            off.output_moved();
        }
        let routed = self.around.route != d.kind;
        self.around.route = d.kind;
        let changed = self.p.app.output_changed(d.kind, &d.name);
        drop(pending);
        let Some((name, sound)) = changed else {
            if routed && !self.settings.stages.is_empty() {
                self.apply(self.settings.clone());
            }
            return;
        };
        match sound {
            Some(sound) => self.apply(Settings { sound, ..self.settings.clone() }),
            None if routed && !self.settings.stages.is_empty() => self.apply(self.settings.clone()),
            None => {}
        }
        (self.events)(Event::Output { name });
    }

    /// Jumps made or parked, not counting those waiting in the dip ([`Event::Song`]'s `jumps`).
    fn made(&self) -> u64 {
        self.jumps - self.dip.as_ref().map_or(0, |d| d.then.iter().filter(|s| s.jumps()).count()) as u64
    }

    fn command(&mut self, c: Command) {
        let now = self.now();
        self.p.clock(now);
        // Counted first, so what a play brings about is said under its number, its refusal too.
        if matches!(c, Command::Play) {
            self.plays += 1;
        }
        #[cfg(feature = "plugins")]
        match c {
            Command::Receiver(message) => return self.received(message),
            Command::Back if self.receiver.is_some() && self.away.is_some() => return self.resume_receiver(),
            _ if self.receiver.is_some() && self.away.is_none() => return self.receiver_command(c, now),
            _ => {}
        }
        // The audio focus first: a play it refuses does nothing, and a pause gives it back.
        match c {
            Command::Focus(change) => return self.focus_changed(change, now),
            Command::AskFocus(request) => return self.ask_focus_of(request),
            Command::OnWake(woken) => return self.woken = woken,
            Command::Play | Command::Toggle if (matches!(c, Command::Play) || self.toggles_to_play()) && !self.focus_play() => return,
            Command::Pause(_) | Command::Release => self.focus_paused(),
            Command::ParkAt(..) if self.led().is_none() => self.focus_paused(),
            Command::Toggle if !self.toggles_to_play() => {
                self.p.queue.live.cancel_waiting_next();
                self.focus_paused();
            }
            _ => {}
        }
        // Following another device, its place rules: this one's own skips and seeks do nothing (counted
        // still); its pause holds the listening here, and play joins the leader again where it is.
        if let Some(f) = self.following.as_mut().filter(|f| !f.joins) {
            let hold = match c {
                Command::PlayAt(..) | Command::ParkAt(..) | Command::GoTo(..) | Command::Next | Command::Previous => return self.jumps += 1,
                Command::Seek(_) | Command::Refilled(_) => return,
                Command::Play => false,
                Command::Toggle => self.playback.state() == State::Playing && !f.held,
                Command::Pause(_) | Command::Release => true,
                _ => {
                    return self.obey(c, now);
                }
            };
            f.hold(hold);
            self.status.lock().held = hold;
            match c {
                Command::Pause(fade) => self.pause(now, fade.unwrap_or(self.settings.fade_ms)),
                Command::Toggle if hold => self.pause(now, self.settings.fade_ms),
                Command::Release => self.obey(c, now),
                _ => {}
            }
            return;
        }
        self.obey(c, now);
    }

    /// Whether a toggle now plays, rather than pauses.
    fn toggles_to_play(&self) -> bool {
        match (self.led(), &self.away) {
            (Some(f), _) => !(self.state() == State::Playing && !f.held),
            (None, Some(a)) => !a.playing,
            (None, None) => self.state() != State::Playing,
        }
    }

    /// Carries out `c` as this engine's own command.
    fn obey(&mut self, c: Command, now: i64) {
        let c = match self.away.is_some() {
            true => match self.obey_away(c, now) {
                Some(c) => c,
                None => return,
            },
            false => c,
        };
        // A press ends a wait as if paused there: play tries the song now, a seek or a jump plays on.
        let pressed = matches!(c, Command::PlayAt(..) | Command::ParkAt(..) | Command::GoTo(..) | Command::Next | Command::Previous | Command::Seek(_) | Command::Play | Command::Pause(_) | Command::Toggle | Command::Release);
        // About to start by itself already.
        if matches!(c, Command::Play) && self.joins() {
            return;
        }
        if pressed && (self.end_wait() || self.end_join()) {
            // Waiting shows as playing: a toggle was the pause ending the wait made.
            if matches!(c, Command::Toggle) {
                return;
            }
            let goes_on = matches!(c, Command::GoTo(..) | Command::Seek(_));
            self.obey(c, now);
            if goes_on {
                self.play();
            }
            return;
        }
        match c {
            Command::PlayAt(i, ms) => {
                self.jumps += 1;
                self.parked.take_if(|p| p.is_chosen());
                if (!self.playing() || self.pausing()) && !self.focus_play() {
                    return self.hold(Switched::To(i, ms));
                }
                if !self.join(i, ms, now) {
                    self.switch(Switched::To(i, ms), Switch::ToSong, now)
                }
            }
            Command::ParkAt(i, ms) => {
                self.jumps += 1;
                let leaving = (!self.same_heard(i)).then(|| self.make_leaving(now, false)).flatten();
                self.pause(now, 0);
                self.release();
                self.set_state(State::Paused);
                if let Some(l) = leaving {
                    self.told.leaving.get_or_insert(l);
                }
                self.hold(Switched::To(i, ms));
            }
            Command::GoTo(i, ms, kind) => {
                self.jumps += 1;
                self.go(Switched::To(i, ms), kind, now)
            }
            Command::Next | Command::Previous => {
                self.jumps += 1;
                let s = if matches!(c, Command::Next) { Switched::Next } else { Switched::Previous };
                // Paused, a skip also plays.
                if self.playing() && !self.pausing() {
                    self.switch(s, Switch::Skip, now);
                } else {
                    // Next on the song playback stopped at for failing: the one after it waits for its
                    // server as briefly as the queue's own skip after a failure; with none after it,
                    // playback stays stopped.
                    let after_failure = matches!(c, Command::Next) && self.p.stopped_for() == Some(Halt::Stop) && !self.parked.as_ref().is_some_and(Parked::is_chosen);
                    self.hold(s);
                    if !after_failure {
                        self.play_with_focus();
                    } else if self.parked.as_ref().is_some_and(Parked::is_chosen) && self.focus_play() {
                        let p = self.parked.take().expect("parked");
                        self.jump_with(p.at, p.ms, Patience::Short);
                        self.resume();
                    }
                }
            }
            Command::PauseAtEnd(on) => self.pause_at_end(on),
            Command::Play => self.play(),
            Command::Pause(fade) => self.pause(now, fade.unwrap_or(self.settings.fade_ms)),
            Command::Toggle if self.state() == State::Playing => self.pause(now, self.settings.fade_ms),
            Command::Toggle => self.play(),
            Command::Seek(ms) => self.go(Switched::Seek(ms), Switch::Seek, now),
            Command::Settings(s) => self.apply(*s),
            Command::DeviceSettings(get) => {
                if let Some(s) = get() {
                    self.apply(s);
                }
            }
            Command::Output(facts) => {
                self.facts = facts;
                self.apply(self.settings.clone());
            }
            Command::Replan => self.replan(),
            Command::Measured => self.replan_for_news(),
            Command::QueueChanged => {
                if self.p.queue.read(Playlist::is_empty) {
                    self.capture_leaving(now, false);
                }
                let heard = self.current().and_then(|i| self.seqs.get(i)).copied();
                self.p.queue_changed();
                self.follow_parked();
                self.follow_queue();
                // Only remake the ending if the audible entry survived. Its old index
                // can now name an unrelated song while we wait for the client's jump.
                let current = self.current().and_then(|i| self.seqs.get(i)).copied();
                self.keep_prefetch(self.current().filter(|_| heard.is_some() && heard == current));
                if heard == current {
                    self.replan();
                }
            }
            Command::Refilled(entry) => {
                let continues = self.playback == Playback::Exhausted && self.p.queue.read(|q| {
                    q.current().and_then(|at| q.seqs().get(at)).copied() == Some(entry)
                        && q.repeat() == nori_player::playlist::REPEAT_OFF && q.next().is_some()
                });
                if continues {
                    // Like a gapless transition, this has no client jump number.
                    self.hold(Switched::Next);
                    self.play_with_focus();
                }
            }
            Command::Repeat(m) => {
                self.p.set_repeat(m);
                self.follow_queue();
                self.keep_prefetch(self.current());
            }
            Command::Gain => self.gain_changed = true,
            Command::Shallow(on) => self.p.sink.track.shallow(on),
            Command::Positions(every) => {
                self.told.positions = every.map(|d| d.as_millis().max(1) as i64);
                self.told.next_position = now;
            }
            Command::Device(d, pending) => self.device(d, pending),
            Command::Volume(level) => {
                let db = nori_player::stage::Around::volume_of(level);
                if self.around.volume_db != db {
                    self.around.volume_db = db;
                    if !self.settings.stages.is_empty() {
                        self.apply(self.settings.clone());
                    }
                }
            }
            Command::Prepared => self.p.facts_changed(),
            Command::Release => {
                self.pause(now, 0);
                self.release();
            }
            Command::Follow(lead) => self.follow(lead),
            Command::SelectOutput(device) => {
                if matches!(self.card, Card::Own) && self.p.sink.track.select_output(device.as_deref()) {
                    self.switch_output();
                }
                self.selected_output = Some(device);
            }
            Command::Card(card, offload, casting) => {
                let going = self.going();
                self.pause(now, 0);
                self.release();
                self.leave_offload();
                self.p.sink.track.replace(card);
                if !casting {
                    if let Some(device) = &self.selected_output {
                        self.p.sink.track.select_output(device.as_deref());
                    }
                }
                // The device's own offload path waits out a cast whose device decodes; the cast's goes.
                let waiting = match std::mem::replace(&mut self.card, Card::Own) {
                    Card::CastDecoding { own } => Some(own),
                    Card::Own | Card::Cast => None,
                };
                self.card = match offload {
                    Some(o) => {
                        let replaced = self.off.replace(Offload::new(o));
                        Card::CastDecoding { own: waiting.unwrap_or_else(|| replaced.map(Box::new)) }
                    }
                    None => {
                        if let Some(own) = waiting {
                            self.off = own.map(|o| *o);
                        }
                        if casting { Card::Cast } else { Card::Own }
                    }
                };
                self.apply(self.settings.clone());
                if let Some(f) = self.following.as_mut() {
                    // Its place is where the others are by the time this one sounds.
                    f.start_again();
                }
                if going {
                    if self.following.is_none() {
                        self.play();
                    }
                } else if casting {
                    // Paused: the device shows the song it would play.
                    let at = self.shown().or_else(|| self.p.queue.read(|q| q.current()).map(|i| (i, 0)));
                    if let Some((i, ms)) = at {
                        let id = self.p.id_at(i);
                        self.p.sink.track.output_shows(&id, ms);
                    }
                }
            }
            Command::NetworkBack => {
                if self.waiting() {
                    self.try_again();
                }
            }
            Command::Elsewhere(playing, ms) => {
                self.leave(now);
                self.obey_away(Command::Elsewhere(playing, ms), now);
            }
            #[cfg(feature = "plugins")]
            Command::Receiver(_) => unreachable!(),
            Command::Back | Command::Look | Command::Stop | Command::Focus(_) | Command::AskFocus(_) | Command::OnWake(_) => {}
        }
    }

    /// Reopen at the ear, keeping the loaders and the public playback state. While paused the new
    /// device waits for play. A song still loading or parked already needs no restart.
    fn switch_output(&mut self) {
        let open = self.p.sink.track.opened();
        let playing = open && self.p.playing() && !self.pausing();
        if open {
            self.end_dip();
            self.faded();
            self.p.pause();
            if self.state() == State::Ended {
                self.release();
            } else {
                self.let_go();
            }
        }
        self.apply(self.settings.clone());
        if playing {
            self.play();
        } else if open && self.p.priming() {
            self.reopen();
        }
    }

    /// The music goes to a cast's device: the place heard here is parked and the output let go.
    fn leave(&mut self, now: i64) {
        let going = self.going();
        // The device plays the song held for the network: nothing waits here, paused as the music is.
        self.end_wait();
        let parked = self.parked.as_ref().map(|p| (p.at, p.ms, p.is_chosen()));
        let place = match parked {
            Some((at, ms, true)) => Some((at, ms)),
            other => self.shown().or(other.map(|(at, ms, _)| (at, ms))),
        };
        self.pause(now, 0);
        self.release();
        if let Some((at, ms)) = place {
            self.parked = Some(Parked::chosen(at, ms, self.p.id_at(at)));
        }
        self.away = Some(Away { playing: going, since: now });
        self.report(now);
        if going {
            (self.events)(Event::State(State::Playing));
        }
    }

    /// `c` while a cast's device plays the songs: what moves the queue or plays and pauses is kept for
    /// the device, and none of it is heard here. Returns a command it leaves to the engine as usual.
    fn obey_away(&mut self, c: Command, now: i64) -> Option<Command> {
        let Some(a) = self.away.as_mut() else { return Some(c) };
        // The place moves on as the device plays.
        if a.playing {
            if let Some(p) = self.parked.as_mut() {
                p.ms += now - a.since;
            }
        }
        a.since = now;
        let was = a.playing;
        let playing = match c {
            Command::Elsewhere(playing, ms) => {
                if let (Some(ms), Some(p)) = (ms, self.parked.as_mut()) {
                    p.ms = ms.max(0);
                    // Keep the device's position on return, even if a provider has a bookmark at a later time.
                    p.resume = false;
                }
                playing.unwrap_or(was)
            }
            Command::Back => {
                self.away = None;
                if was {
                    self.play_with_focus();
                } else {
                    self.report(now);
                    (self.events)(Event::State(self.playback.state()));
                }
                return None;
            }
            Command::PlayAt(i, ms) => {
                self.jumps += 1;
                self.hold(Switched::To(i, ms));
                true
            }
            Command::ParkAt(i, ms) => {
                self.jumps += 1;
                self.hold(Switched::To(i, ms));
                false
            }
            Command::GoTo(i, ms, _) => {
                self.jumps += 1;
                self.hold(Switched::To(i, ms));
                was
            }
            Command::Next | Command::Previous => {
                self.jumps += 1;
                self.hold(if matches!(c, Command::Next) { Switched::Next } else { Switched::Previous });
                // Paused, a skip also plays.
                true
            }
            Command::Seek(ms) => {
                self.hold(Switched::Seek(ms));
                was
            }
            Command::Play => true,
            Command::Pause(_) => false,
            Command::Toggle => !was,
            // Nothing here to let go, follow or end a wait for.
            Command::Release | Command::Follow(_) | Command::NetworkBack | Command::Refilled(_) => was,
            other => return Some(other),
        };
        if let Some(a) = self.away.as_mut() {
            a.playing = playing;
        }
        self.report(now);
        if playing != was {
            (self.events)(Event::State(if playing { State::Playing } else { State::Paused }));
        }
        if let Some(p) = self.parked.as_ref() {
            (self.events)(Event::Position { index: p.at, ms: p.ms, jumps: self.jumps, seek: false });
        }
        None
    }

    /// Another device this one plays along with.
    fn led(&self) -> Option<&Following> {
        self.following.as_ref().filter(|f| !f.joins)
    }

    /// Starting where others hear the same music go on ([`Worker::join`]).
    fn joins(&self) -> bool {
        self.following.as_ref().is_some_and(|f| f.joins)
    }

    /// Starts song `i`, asked for from `ms`, where others who hear it go on have got to by the time it is heard
    /// here ([`App::runs_on`]), however long it takes to load and to start; from then on it plays by itself.
    /// False when no one does, or other music plays here, which gives way first: started as any other.
    fn join(&mut self, i: usize, ms: i64, now: i64) -> bool {
        let Some(ago_us) = self.p.app.runs_on(ms).filter(|_| !self.playing() || self.pausing()) else { return false };
        self.pause(now, 0);
        let at_us = self.clock.now_us() - ago_us;
        let led = Led { index: i, ms: ms as f64, at_us, there_us: at_us, clock_rate: 1.0, rate: f64::from(self.settings.speed), playing: true, preparing: false, fade_us: 0 };
        self.following = Some(Following::joining(led));
        self.parked = None;
        self.set_state(State::Playing);
        // Opened before anything is said: its place counts to the others once it is heard.
        self.follow_lead(now);
        true
    }

    /// No start joins others any more. Whether one was about to: the player stands paused on its song.
    fn end_join(&mut self) -> bool {
        if !self.joins() {
            return false;
        }
        self.following = None;
        self.p.unprime();
        self.set_state(State::Paused);
        true
    }

    /// The start joining others did not come about: the song plays from where they are now, as any other start.
    fn join_failed(&mut self, now: i64) {
        let Some(f) = self.following.take_if(|f| f.joins) else { return };
        self.p.unprime();
        let (i, ms) = (f.led.index, f.led.place_at(self.clock.now_us()) as i64);
        self.p.app.log(&format!("a start among others came to nothing: song {i} plays from {ms} ms"));
        self.switch(Switched::To(i, ms), Switch::ToSong, now);
    }

    /// The leader's newer word, or none (playing on its own again).
    fn follow(&mut self, leading: Option<Box<Leading>>) {
        self.end_join();
        let was = self.following.is_some();
        let Some(l) = leading else {
            self.following = None;
            self.status.lock().held = false;
            self.p.sink.track.set_slip(0.0, 0.0, 0.0);
            self.p.unprime();
            self.p.engine.plans = Plans::Own;
            if was {
                self.end_wait();
                self.apply(self.settings.clone());
                self.replan();
            }
            return;
        };
        let Leading { led, speed, pitch, mix,
            mix_place,
        } = *l;
        let now_us = self.clock.now_us();
        if !was {
            self.end_wait();
        }
        let f = match self.following.as_mut() {
            Some(f) => {
                f.lead(led, now_us, mix_place);
                f
            }
            None => {
                let f = self.following.insert(Following::new(led));
                f.mix_place = mix_place;
                f
            }
        };
        let sped = std::mem::replace(&mut f.speed, (speed, pitch)) != (speed, pitch);
        if sped && f.prepared.take().is_some() {
            self.p.unprime();
        }
        // Listening along plays by itself: the focus is asked for as a play's is, refused it holds.
        if !was && !self.focus_play() {
            self.following.as_mut().expect("following").hold(true);
            self.status.lock().held = true;
        }
        let plans = Plans::Led(mix.map(|(id, plan)| (id, Box::new(plan))));
        let replan = self.p.engine.plans != plans;
        self.p.engine.plans = plans;
        if !was || sped {
            self.apply(self.settings.clone());
        }
        if replan {
            self.replan();
        }
        // Looked at in this turn, once the player has read where it is.
    }

    /// An explicit skip or seek reaches us before the host hears it. Fade the
    /// old song, then use the wait to fill the ring. A pause never opens music.
    fn prepare_lead(&mut self, now: i64) -> bool {
        let Some(f) = self.following.as_mut() else { return false };
        if !f.led.preparing && f.prepared.is_none() {
            return false;
        }
        let (index, ms) = (f.led.index, f.led.ms);
        let seq = self.seqs.get(index).copied();
        let prepared = f.prepared.filter(|&(entry, _)| Some(entry) == seq);
        if !f.held && f.led.preparing && f.mix_place.is_none() {
            if self.p.playing() {
                if !self.pausing() {
                    // Finish within the host's dip, even on a deep output.
                    let fade = (PREPARE_FADE_MS - self.p.sink.track.ramp_delay_ms()).max(0);
                    self.pause(now, fade as i32);
                }
                return true;
            }
            // One attempt per target, even on a failed or released reader.
            if prepared.is_some_and(|(_, from)| from == ms) {
                return true;
            }
            if let Some(entry) = seq {
                // Opening a provider item starts a server download. Leave that
                // to the normal queue prefetch or the confirmed start.
                if self.p.queue.playable(index) == index && !self.p.tracks.library.is_provider(&self.p.id_at(index)) {
                    self.p.sink.track.set_slip(f.slip, 0.0, follow::CLOSE_MAX);
                    f.prepared = Some((entry, ms));
                    self.prime(index, now, ms);
                    return true;
                }
            }
        }
        if f.prepared.take().is_some() {
            if let Some((_, from)) = prepared.filter(|_| f.led.playing && !f.held && self.p.priming() && self.p.current() == Some(index)) {
                f.output_lead_us = self.p.sink.track.start_lead_us();
                f.use_prepared(self.clock.now_us(), from, self.p.sink.track.filled_us());
            }
            if f.starting.is_none() {
                self.p.unprime();
            }
        }
        false
    }

    /// Following: makes this turn's step ([`follow`]), or starts the music made ready when its moment
    /// came.
    fn follow_lead(&mut self, now: i64) {
        if self.following.as_ref().is_some_and(|f| !f.led.playing || f.held) {
            // Paused there or here: nothing to wait for.
            self.end_wait();
        }
        if self.prepare_lead(now) {
            return;
        }
        let Some(f) = self.following.as_mut() else { return };
        let now_us = self.clock.now_us();
        if let Some(st) = f.starting {
            if let Some((index, ms, _)) = st.jump.filter(|j| now_us >= j.2 - 500) {
                f.starting = Some(follow::Starting { jump: None, ..st });
                self.prime(index, now, ms);
                return;
            }
            // An output told when to start is told that much sooner.
            let heard_us = now_us + self.p.sink.track.start_lead_us();
            if st.jump.is_some() || heard_us < st.at_us - 500 {
                return;
            }
            if !self.p.sink.track.keeps_time() {
                return;
            }
            // The song may still be on its way: once it is, started again from where the leader is then.
            let filled = self.p.sink.track.filled_us();
            let ready = filled >= READY_US || self.p.source_ended();
            if !ready && (self.p.waiting_for_bytes() || self.p.hungry()) {
                return;
            }
            let late = heard_us - st.at_us;
            // A partial refill may cover the reserve but not the time spent
            // decoding it. Let the next burst fill it before planning a retry.
            if late > START_LATE_US && filled - late < READY_US && self.p.hungry() && !self.p.source_ended() {
                return;
            }
            let hint = f.initial_delay(|| self.p.sink.track.start_latency_us());
            // A route estimate may only use music above the startup reserve.
            let delay = if filled - late >= READY_US + hint { hint } else { 0 };
            // A late network answer may have made enough music for the leader's
            // current place already. Don't reopen it and wait another full lead.
            if !ready || (late > START_LATE_US && filled - late < READY_US) || !self.p.sink.track.trim_start(late + delay) {
                f.starting = None;
                f.not_ready();
                let gives_up = f.joins && (f.never_ready() || !ready && self.p.stopped_for().is_some());
                let why = if ready { "late" } else { "not ready" };
                self.p.app.log(&format!("following: the start {} ms after its moment, {why}", (now_us - st.at_us) / 1000));
                if gives_up {
                    return self.join_failed(now);
                }
                if !ready && self.p.stopped_for() == Some(Halt::Wait) {
                    self.wait();
                }
            } else {
                f.starting = None;
                f.started(delay);
                f.look_at = Some(now_us + LOOK_AFTER_START_US);
                let joined = f.joins;
                self.p.sink.track.prepare_guest_start(st.at_us + late.max(0) - now_us);
                self.ramp(Some(0.0), 1.0, START_FADE_MS);
                self.go_on();
                self.set_state(State::Playing);
                if joined {
                    self.following = None;
                }
                return;
            }
        }
        let len = self.p.queue.read(|q| q.len());
        self.following.as_mut().expect("following").look_at.take_if(|at| *at <= now_us + 500);
        // The leader's place run on past the end of its song (its word on the next one not here yet) is
        // in the next one, as it is heard there; past the end of the last, there is nothing to play until
        // its word that it stopped.
        loop {
            let led = &self.following.as_ref().expect("following").led;
            let length = (led.index < len).then(|| self.p.tracks.about(&self.p.id_at(led.index)).duration_ms).filter(|&l| l > 0);
            let Some(length) = length.filter(|_| led.playing) else { break };
            // Over by when a start would be heard: nothing to start.
            if led.index + 1 >= len && led.place_at(now_us + follow::START_LEAD_US) >= length as f64 {
                return self.join_failed(now);
            }
            if led.place_at(now_us) < length as f64 {
                break;
            }
            let led = &mut self.following.as_mut().expect("following").led;
            led.index += 1;
            led.ms -= length as f64;
        }
        let f = self.following.as_mut().expect("following");
        if f.led.index >= len {
            return;
        }
        let here = {
            let s = self.status.lock();
            let playing = self.playback.state() == State::Playing && self.p.playing();
            // To the µs where the player's own place is the one heard.
            let audible = self.p.heard().id.is_none() && !s.mixing && s.index == self.p.current();
            let ms = if audible { self.p.position_us() as f64 / 1000.0 } else { s.position_ms as f64 };
            let length = s.index.map_or(0, |i| self.p.tracks.about(&self.p.id_at(i)).duration_ms);
            let left_ms = if length > 0 { length as f64 - ms } else { f64::INFINITY };
            Here { playing, at: s.index.map(|i| (i, ms)), mix: self.p.mix_entries(), left_ms, slipped: self.p.sink.track.slipped(), held_ms: self.p.sink.track.reach_us() as f64 / 1000.0 }
        };
        f.output_lead_us = self.p.sink.track.start_lead_us();
        let step = f.step(now_us, here);
        if step != follow::Step::Stay {
            let led = f.led.place_at(now_us);
            self.p.app.log(&format!("following: {step:?}, here {:?}, there {led:.1} ms, held {:.0} ms, ran dry {}", here.at, here.held_ms, self.p.sink.track.underruns()));
        }
        match step {
            follow::Step::Stay => {}
            follow::Step::Pause => {
                // A local hold is immediate. Otherwise end with the host's audible fade,
                // discounting time in transit and any music already beyond our gain control.
                let fade_ms = if f.held || f.led.playing || f.led.fade_us == 0 { 0 } else {
                    let left = i64::from(f.led.fade_us) - now_us.saturating_sub(f.led.at_us).max(0);
                    (left / 1000 - self.p.sink.track.ramp_delay_ms()).max(0)
                };
                self.pause(now, fade_ms as i32);
            }
            follow::Step::Slip { rate, owed_ms, remake } => {
                f.slip = rate;
                self.p.sink.track.set_slip(rate, owed_ms, follow::CLOSE_MAX);
                if remake {
                    if f.catch_up(here, owed_ms) {
                        self.p.sink.track.catch_up();
                    }
                    self.p.remake();
                }
            }
            follow::Step::Start { index, ms, at_us } => {
                let heard_at = f.heard_at(at_us);
                let (index, ms) = match (&f.mix_place, &self.p.engine.plans) {
                    (Some(place), Plans::Led(Some((_, plan))))
                        if !f.unmixed() && place.place_at(heard_at) * 1000.0
                            < (plan.out_start_us() + plan.held_us()) as f64 =>
                    {
                        (place.index, place.place_at(heard_at))
                    }
                    _ => (index, ms),
                };
                // What was owed was owed to the music before.
                self.p.sink.track.set_slip(f.slip, 0.0, follow::CLOSE_MAX);
                let playing = here.playing;
                f.starting = Some(follow::Starting { at_us, jump: playing.then_some((index, ms, now_us + START_FADE_MS * 1000)) });
                if playing {
                    // Down first: the music stops without a click.
                    self.ramp(None, 0.0, START_FADE_MS);
                } else {
                    self.prime(index, now, ms);
                }
            }
        }
    }

    /// Says how another device is followed when that changed.
    fn say_followed(&mut self) {
        let now = self.led().map(|f| Followed { playing: f.led.playing, held: f.held });
        if now != self.told.followed {
            self.told.followed = now;
            (self.events)(Event::Following(now));
        }
    }

    /// Song `index` made ready from `ms` while the output waits.
    fn prime(&mut self, index: usize, now: i64, ms: f64) {
        if !self.same_heard(index) {
            self.capture_leaving(now, false);
        }
        (self.dip, self.parked) = (None, None);
        self.faded();
        self.told.title = None;
        self.p.prime();
        self.leave_offload();

        match (self.following.as_ref().and_then(|f| f.mix_place.as_ref()), &self.p.engine.plans) {
            (Some(place), Plans::Led(Some((_, plan))))
                if place.index == index && plan.mixer.out_loop.is_some() =>
            {
                let from_ms = plan.out_start_us() / 1000;
                let phase_us = (ms * 1000.0).round() as i64 - plan.out_start_us();
                self.p.resume_mix(index, from_ms, phase_us);
            }
            _ => self.p.jump(index, ms.max(0.0).round() as i64),
        }
        self.restore_sleep_timer();
        self.ramp(Some(0.0), 0.0, 0);
        // This turn has read already; a song opened ready (from disk) wakes nothing.
        self.p.turn(now);
    }

    /// Until a start's next moment, or the next look at the place heard, ms.
    fn wake_to_start(&self) -> Option<i64> {
        let f = self.following.as_ref()?;
        let at = match f.starting {
            // Waiting for the song's bytes: the loader wakes the thread; this is a fallback. Or for the
            // output to keep time.
            Some(st) if st.jump.is_none() && self.clock.now_us() >= st.at_us - self.p.sink.track.start_lead_us() => {
                // prime() can finish in this very turn, with no loader left
                // to wake us. A blocked reader keeps the usual fallback.
                let track = &self.p.sink.track;
                return Some(if !track.keeps_time() { 20 }
                    else if track.filled_us() >= READY_US || self.p.source_ended() { 1 }
                    else { 1_000 });
            }
            Some(st) => st.jump.map_or_else(|| st.at_us - self.p.sink.track.start_lead_us(), |j| j.2),
            None => f.look_at?,
        };
        Some(((at - self.clock.now_us()) as f64 / 1000.0).ceil().max(1.0) as i64)
    }

    /// The sleep timer's end of this song.
    fn pause_at_end(&mut self, on: bool) {
        let at = self.parked.as_ref().map(|p| p.at).or_else(|| self.current());
        self.sleep_after = at.filter(|_| on).and_then(|i| self.seqs.get(i).copied());
        // A parked choice can still have the previous song on the output. Arm it on Play.
        if on && self.parked.is_some() {
            return;
        }
        // It replaces a handover waiting at the same end.
        if self.h.at_end.take().is_some() && !on {
            self.p.pause_at_end(false);
        }
        let Worker { p, off, .. } = self;
        let Some(o) = off.as_mut().filter(|o| o.active()) else { return p.pause_at_end(on) };
        // The next song is written already: restart here without it.
        if o.pause_at_end(on, &mut p.tracks, &p.queue) {
            if let Some((i, ms, _)) = o.heard() {
                self.jump(i, ms);
            }
        }
    }

    /// Both outputs start a jump with no stop. A seek or reopen can land on the same entry,
    /// even if an edit moved it. A skip to another copy of the song leaves the timer behind.
    fn restore_sleep_timer(&mut self) {
        let Some(seq) = self.sleep_after else { return };
        let Some(i) = self.current().filter(|&i| self.seqs.get(i) == Some(&seq)) else {
            self.sleep_after = None;
            return;
        };
        match self.chip_mut() {
            Some(o) => o.stop_after = Some(i),
            None => self.p.pause_at_end(true),
        }
    }

    /// Keep a prefetch only while the same queue entry is playing and a different entry follows.
    fn keep_prefetch(&mut self, heard: Option<usize>) {
        let next = heard.and_then(|i| self.p.queue.prefetch_after(i, None));
        self.p.queue.read(|q| self.p.tracks.keep_queued(q.current_id(), next.map(|n| &q.ids()[n])));
    }

    /// The queue changed: the song heard follows its entry, and the offload path finds its songs again,
    /// restarting where the ear is when a song it already wrote no longer follows.
    fn follow_queue(&mut self) {
        let old = std::mem::replace(&mut self.seqs, self.p.queue.read(|q| q.seqs().clone()));
        if let Some((i, _)) = self.told.heard.as_mut() {
            *i = crate::offload::follow(&old, &self.seqs, *i);
        }
        if let Some((i, _)) = self.told.read.as_mut() {
            *i = crate::offload::follow(&old, &self.seqs, *i);
        }
        if let Some(l) = self.told.leaving.as_mut() {
            if let Some(seq) = l.seq {
                if let Some(pos) = self.seqs.iter().position(|&n| n == seq) {
                    l.index = pos;
                }
            }
        }
        // The player has already followed the stop to its new index by entry sequence.
        if self.h.at_end.is_some() {
            self.h.at_end = self.p.stopping_after();
        }
        self.h.probe = None;
        let Worker { p, off, seqs, .. } = self;
        let Some(off) = off.as_mut().filter(|o| o.active()) else { return };
        let heard = off.heard().and_then(|(i, ms, _)| Some((old.get(i)?, ms)));
        if !off.queue_changed(&old, seqs, &mut p.tracks, &p.queue) {
            return;
        }
        // What follows the song heard changed: the track starts again where the ear is. The song heard
        // taken out plays on until the client's jump, as on the CPU.
        if let Some((k, ms)) = heard.and_then(|(seq, ms)| Some((seqs.iter().position(|n| n == seq)?, ms))) {
            self.jump(k, ms);
        }
    }

    /// Applies the settings through `nori_player::policy::audio_policy`: bit-perfect leaves samples
    /// untouched, high quality output runs it all in float, and anything touching samples keeps songs
    /// off offload.
    fn apply(&mut self, s: Settings) {
        let hi_res = s.hi_res && self.p.sink.track.takes_float();
        let bit_perfect = self.facts.bit_perfect;
        // Following, the leader's speed plays, its jumps skip silence, and nothing is offloaded.
        let (speed, pitch, skip_silence) = match self.led() {
            Some(f) => (f.speed.0, f.speed.1, false),
            None => (s.speed, s.pitch, s.skip_silence),
        };
        // A cast's device that decodes songs itself takes them whenever nothing touches the samples.
        let cast_decodes = matches!(self.card, Card::CastDecoding { .. });
        let card_offloads = match self.card {
            Card::Own => s.offload,
            Card::Cast => false,
            Card::CastDecoding { .. } => true,
        };
        let offload = card_offloads && self.off.is_some() && self.led().is_none();
        let prefs = AudioPrefs { dsp: s.sound.on() || !s.stages.is_empty(), skip_silence, offload, crossfade_s: s.crossfade_s, auto_mix: s.auto_mix, speed, pitch };
        let state = OutputState { hi_res, bit_perfect, usb: self.facts.usb && matches!(self.card, Card::Own), offload_refused: self.record.refused && !cast_decodes };
        let policy = audio_policy(&prefs, &state);
        let blocked = if self.off.is_some() { offload_blocked(&prefs, &state) } else { Some("the output does not decode songs itself") };
        // Turning up needs float samples and the limiter; the limiter alone does not block offload.
        let boost_db = if s.gain_boost_db > 0.0 { s.gain_boost_db.min(nori_player::gain::BOOST_MAX_DB) } else { 0.0 };
        let gain_max = if policy.untouched || boost_db == 0.0 { 1.0 } else { 10f32.powf(boost_db / 20.0) };
        let mut sound = if policy.untouched { Sound::default() } else { s.sound.clone() };
        sound.limiter |= gain_max > 1.0;
        let now = Applied { untouched: policy.untouched, bit_perfect, float: hi_res, gain_max };
        self.p.sink.track.set_float(hi_res);
        // Takes effect when the output is made again.
        self.p.sink.track.max_rate = s.max_rate;
        let first = self.applied.is_none();
        let was = self.applied.take().unwrap_or(Applied { gain_max: 1.0, ..Applied::default() });
        let encoding = if policy.float || gain_max > 1.0 { Encoding::Float } else { Encoding::Pcm16 };
        if first || was.gain_max != now.gain_max {
            self.p.tracks.encoding = encoding;
            self.p.gain_max = gain_max;
            self.gain_changed |= !first;
        }
        if first || (was.untouched, was.bit_perfect, was.float) != (now.untouched, now.bit_perfect, now.float) {
            self.p.tracks.encoding = encoding;
            self.p.sink.track.exact = policy.untouched;
            self.p.gain_off = bit_perfect;
            self.p.engine.lock_rate = !policy.untouched;
            self.p.app.transitions_off(policy.untouched);
            self.gain_changed |= was.bit_perfect != now.bit_perfect;
        }
        // The equalizer stays in (flat) but for bit-perfect output.
        let slot = |slot| if policy.untouched { Vec::new() } else { s.stages.iter().filter(|st| st.slot == slot).cloned().collect() };
        let (stages, song_stages) = (slot(nori_player::stage::Slot::Master), slot(nori_player::stage::Slot::Song));
        self.chain_wanted = Some(ChainSettings { sound, speed, pitch, skip_silence: policy.skip_silence, keep_eq: !policy.untouched, stages, around: self.around });
        self.p.set_song_stages(song_stages);
        if s.preparing != self.settings.preparing || first {
            let preparing = s.preparing.as_ref().and_then(|p| p.0.upgrade());
            if let Some(p) = &preparing {
                p.on_prepared(self.prepared.clone());
            }
            self.p.set_preparing(preparing);
        }
        // The plan out of the current song was made under the old transition settings.
        let mix_changed = self.settings.auto_mix != s.auto_mix;
        let replan = first || was.untouched != now.untouched || self.settings.crossfade_s != s.crossfade_s || mix_changed;
        self.applied = Some(now);
        self.settings = s;
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            // Keep the local settings for detach. Remote PCM already has its
            // own pace and never goes through the decoder or transition planner.
            self.blocked = blocked;
            return;
        }
        self.follow_chain(self.now());
        self.follow_offload(blocked);
        if !first && mix_changed {
            // The queue can stay put while its songs start needing beats
            // or go back to just lyrics timing.
            self.p.refresh_measurements();
        }
        if replan {
            self.replan();
        }
    }

    /// Applies the chain settings asked for, while music plays at most every [`CHAIN_EVERY_MS`].
    fn follow_chain(&mut self, now: i64) {
        // One at a time: a change made while the last is on its way to the ear would start that over.
        if self.chain_wanted.is_none() || (self.p.playing() && (now < self.chain_at + CHAIN_EVERY_MS || self.p.sink.track.replacing())) {
            return;
        }
        let c = self.chain_wanted.take().expect("checked");
        if *self.p.sink.settings() != c {
            self.p.set_chain(c);
            self.chain_at = now;
        }
    }

    /// Plans the transition out of the current song again; on the CPU an ending already made otherwise
    /// is made again ([`Player::replan_ending`]).
    fn replan(&mut self) {
        self.p.app.plans_changed();
        (self.for_news, self.news_waits) = (false, false);
        self.replan_on();
    }

    /// The plan asked for is worked out: asked again, it is there.
    fn take_plan(&mut self) {
        if !std::mem::take(&mut self.for_news) || self.may_follow_news() {
            self.replan_on();
        } else {
            self.news_waits = true;
        }
    }

    fn replan_on(&mut self) {
        self.p.now_ms = self.now();
        if self.offloading() {
            return self.p.replan();
        }
        self.p.replan_ending();
    }

    /// [`Engine::measured`]. A mix about to begin plays as it was made. Made again that late its first sound may not be
    /// ready, least of all at a jam's guests, who hear of it later still. The mix after it hears of the news once it has begun.
    fn replan_for_news(&mut self) {
        self.news_waits = !self.may_follow_news();
        if !self.news_waits {
            self.replan();
            self.for_news = true;
        }
    }

    fn may_follow_news(&mut self) -> bool {
        self.p.now_ms = self.now();
        self.offloading() || !self.p.mix_begins_within(MIX_SETTLED_MS)
    }

    /// The settings and output allow offload.
    fn offload_wanted(&self) -> bool {
        self.blocked.is_none()
    }

    /// Offload became allowed or not. Leaving is where the ear is; entering at the next song, the current one
    /// being the CPU's to its end or a pause ([`Worker::play`]).
    fn follow_offload(&mut self, blocked: Option<&'static str>) {
        let was = std::mem::replace(&mut self.blocked, blocked).is_none();
        let wanted = blocked.is_none();
        self.status.lock().offload_wanted = wanted;
        if was == wanted {
            return;
        }
        (self.h.probe, self.h.takeover) = (None, None);
        if !wanted {
            if self.h.at_end.take().is_some() {
                self.p.pause_at_end(false);
            }
            if self.offloading() {
                self.leave_chip();
            }
        } else if !self.p.playing() && self.p.current().is_some() && self.parked.as_ref().is_none_or(|p| !p.is_chosen()) {
            // Paused on the CPU: let go, so play opens the song where the output decodes it.
            self.let_go();
        }
    }

    /// Hands the offloaded song to the CPU. While the track can play on (playing, no USB, not refused),
    /// the CPU opens the song ahead first so the handover is a dip, not a gap.
    fn leave_chip(&mut self) {
        if !(self.going() && !self.facts.usb && !self.record.refused && self.leave_ahead()) {
            self.leave_now();
        }
    }

    /// Opens the offloaded song on the CPU [`REMAKE_LEAD_MS`] ahead of the track; the CPU takes over
    /// there once it is open ([`Worker::follow_takeover`]).
    fn leave_ahead(&mut self) -> bool {
        let Some((i, ms, _)) = self.off.as_mut().and_then(Offload::heard) else { return false };
        let id = self.p.id_at(i);
        let length = self.p.tracks.about(&id).duration_ms;
        let from_ms = ms + REMAKE_LEAD_MS;
        if length <= 0 || from_ms + REMAKE_LEAD_MS >= length {
            return false;
        }
        let Ok(r) = self.p.tracks.open(&id, from_ms, Patience::Full) else { return false };
        let dip_at = self.now() + REMAKE_LEAD_MS - HAND_DIP_MS;
        self.h.takeover = Some(Takeover { id, from_ms, r, ready: false, dip_at });
        self.p.app.log("offload given up: the CPU takes over once the song is open");
        // Looked at now: this turn may be past its own look.
        self.follow_takeover(self.now());
        true
    }

    /// The dip under way, or a new one fading down now over `down_ms`.
    fn dip_down(&mut self, now: i64, down_ms: i64, up_ms: i64) -> &mut Dip {
        if self.dip.is_none() {
            self.ramp(None, 0.0, down_ms);
            self.dip = Some(Dip { at: now + down_ms, up_ms, then: Vec::new() });
        }
        self.dip.as_mut().expect("set above")
    }

    /// Once the song opened ahead is open and the track a dip away from its start, the dip goes down and
    /// the CPU takes over at its bottom ([`Worker::hand_to_cpu`]). Paused, the handover is made at once.
    fn follow_takeover(&mut self, now: i64) {
        if self.h.takeover.is_none() || self.dip.as_ref().is_some_and(|d| d.then.iter().any(Switched::hands)) || self.pausing() {
            return;
        }
        if !self.offloading() {
            self.h.takeover = None;
            return;
        }
        let playing = self.playing();
        let t = self.h.takeover.as_mut().expect("checked");
        let failed = playing && !t.ready && {
            t.ready = t.r.ready();
            if !t.ready {
                // Its loader wakes the thread.
                return;
            }
            t.r.error().is_some()
        };
        if failed || !playing {
            self.h.takeover = None;
            self.leave_now();
        } else if self.dip.is_none() && self.beside_chip() {
            self.take_over_beside();
        } else if self.dip.is_none() && now >= self.h.takeover.as_ref().map_or(0, |t| t.dip_at) {
            self.dip_down(now, HAND_DIP_MS, HAND_DIP_MS).then.push(Switched::ToCpu);
        }
    }

    /// The CPU's output opens beside the output's decoder, and takes the music over in step with it.
    fn take_over_beside(&mut self) {
        let Some(t) = self.h.takeover.take() else { return };
        let Some((i, us)) = self.trail(TRAIL_SAME_MS) else { return };
        // The chip may have moved to another song or loop while the CPU reader opened.
        // Its opening position only matters if jump_from can reuse that reader.
        let from_ms = us / 1000 + BESIDE_LEAD_MS;
        self.p.app.log("offload given up: the CPU comes in beside it");
        self.p.sink.track.beside(Some(Beside::Heard(from_ms * 1000 - us)));
        self.p.jump_from(i, from_ms, (t.id, t.r, t.from_ms));
        self.restore_sleep_timer();
        self.told.placed = true;
        self.p.resume();
    }

    /// Plays from where the player is, fading in if the settings say so.
    fn resume(&mut self) {
        self.go_on();
        match self.settings.fade_ms {
            ms if ms > 0 => self.ramp(Some(0.0), 1.0, ms as i64),
            _ => self.ramp(None, 1.0, 0),
        };
        self.set_state(State::Playing);
    }

    fn play(&mut self) {
        let chosen = self.parked.as_ref().is_some_and(|p| p.is_chosen());
        if self.pausing() && !chosen {
            // Play during the pause's fade: back up from where the fade got to.
            self.ramp(None, 1.0, self.settings.fade_ms.max(0) as i64);
            return self.set_state(State::Playing);
        }
        // A place chosen during the fade (a skip, a new queue) is played below.
        if self.playing() && self.state() == State::Playing {
            return;
        }
        if let Some(p) = self.parked.take_if(|p| p.is_chosen()) {
            if self.join(p.at, p.ms, self.now()) {
                return;
            }
            self.open_entry(p.at, p.ms, Patience::Full, p.resume);
            return self.resume();
        }
        if self.state() == State::Paused && self.decodes_current() {
            // The CPU's song goes on where the output decodes it.
            if self.h.at_end.take().is_some() {
                self.p.pause_at_end(false);
            }
            self.let_go();
        }
        let reopened = self.reopen();
        if self.offloading() {
            if self.state() == State::Ended {
                self.jump(self.p.queue.read(|q| q.current()).unwrap_or(0), 0);
            }
        } else if let Some(i) = self.p.stopped_at() {
            // Stopped at a failing song: try it again, unless opening the place again just did.
            if !reopened {
                self.jump(i, 0);
            }
        } else if self.p.current().is_none() || self.state() == State::Ended {
            if self.p.queue.read(|q| q.is_empty()) {
                return;
            }
            self.jump(self.p.queue.read(|q| q.current()).or(self.p.current()).unwrap_or(0), 0);
        }
        self.resume();
    }

    fn pause(&mut self, now: i64, fade_ms: i32) {
        if self.pausing() {
            if fade_ms <= 0 {
                // At once, during a fade.
                self.faded();
                self.halt();
            }
            return;
        }
        if !self.playing() {
            return;
        }
        // A pause never swallows the switch it interrupts.
        self.end_dip();
        if fade_ms > 0 {
            // The device stops once the fade's bottom is heard, not when it was pulled.
            let until = now + self.ramp(None, 0.0, fade_ms as i64);
            self.set(Playback::Pausing { until });
        } else {
            self.halt();
            self.set_state(State::Paused);
        }
    }

    /// A pause's fade is over, its output stopped by the caller.
    fn faded(&mut self) {
        if self.pausing() {
            self.playback = Playback::Paused;
        }
    }

    /// A jump or seek that keeps playing or paused: made behind its dip while playing, parked while
    /// paused. After the end of the queue it plays, as the music did before it ended.
    fn go(&mut self, s: Switched, kind: Switch, now: i64) {
        if self.playing() && !self.pausing() {
            self.switch(s, kind, now);
        } else {
            self.hold(s);
            if self.state() == State::Ended {
                self.play_with_focus();
            }
        }
    }

    /// Plays from something other than play itself (a skip while paused, a seek after the end, a cast
    /// ending): asked of the audio focus first, as play is ([`Worker::command`]); refused, the place
    /// chosen waits.
    fn play_with_focus(&mut self) {
        if self.focus_play() {
            self.play();
        }
    }

    /// Parks the place `s` leads to, from the place chosen before or the player's.
    fn hold(&mut self, s: Switched) {
        let len = self.p.queue.read(|q| q.len());
        if len == 0 {
            return;
        }
        // Release saved the audible entry before resetting the mix clock. The
        // underlying stream can be on the other side of the takeover.
        let chosen = self.parked.as_ref().filter(|p| p.is_chosen() || matches!(s, Switched::Seek(_))).map(|p| (p.at, p.ms));
        let (at, ms) = match chosen {
            Some(place) => place,
            None => match self.shown() {
                Some(place) => place,
                None => (self.p.queue.read(|q| q.current()).unwrap_or(0), self.position_ms()),
            },
        };
        // Stopped at a failed song (perhaps one opened ahead of the song shown), Next goes on from it.
        let stopped = self.p.stopped_at().filter(|_| chosen.is_none() && self.p.stopped_for() == Some(Halt::Stop));
        let (i, ms) = match s {
            Switched::To(i, ms) => (i.min(len - 1), ms.max(0)),
            Switched::Seek(ms) => (at, ms.max(0)),
            Switched::Next => match self.p.queue.read(|q| q.next_of(stopped.unwrap_or(at), q.walk_repeat())) {
                Some(n) => (n, 0),
                None => return,
            },
            Switched::Previous => {
                let before = self.p.queue.read(|q| q.previous_of(at, q.walk_repeat()));
                (if previous_restarts(ms, before.is_some(), self.settings.previous_always_skips) { at } else { before.unwrap_or(at) }, 0)
            }
            // Paused, the music is made again on play.
            Switched::ToCpu => return,
        };
        let i = if matches!(s, Switched::Next | Switched::Previous) { self.p.queue.playable(i) } else { i };
        if !matches!(s, Switched::Seek(_)) && !self.same_heard(i) {
            self.capture_leaving(self.now(), false);
        }
        let seek = matches!(s, Switched::Seek(_)) || (matches!(s, Switched::Previous | Switched::To(..)) && i == at && self.same_heard(i));
        self.parked = Some(Parked { resume: !seek, ..Parked::chosen(i, ms, self.p.id_at(i)) });
        self.told.seek_landed |= seek;
        // The queue moves now, so a queue saved while paused restores this song.
        if !matches!(s, Switched::Seek(_)) {
            self.p.queue.moved_to(i);
            self.p.refresh_parked_measurements();
        }
    }

    /// The queue was edited: a parked place follows its entry, or goes with it; a jump waiting in the
    /// dip follows its entry, or goes to what took its place.
    fn follow_parked(&mut self) {
        let now_at = |seqs: &[u64], q: &Known<Q>, i: usize| seqs.get(i).and_then(|&s| q.read(|q| q.index_of(s)));
        // A title waiting for the buffered audio follows its station, or goes away with it.
        self.told.title = self.told.title.take().and_then(|(title, due, i)| {
            now_at(&self.seqs, &self.p.queue, i).map(|k| (title, due, k))
        });
        if let Some(d) = self.dip.as_mut() {
            for s in &mut d.then {
                if let Switched::To(i, _) = s {
                    *i = now_at(&self.seqs, &self.p.queue, *i).unwrap_or(*i);
                }
            }
        }
        let Some(p) = self.parked.as_mut() else { return };
        match now_at(&self.seqs, &self.p.queue, p.at) {
            Some(k) => p.at = k,
            None => self.parked = None,
        }
    }

    fn switch(&mut self, s: Switched, kind: Switch, now: i64) {
        let playing = self.playing() && !self.pausing();
        // Between two songs on the output itself, the output crosses over: no fade down and up.
        let crosses = playing && self.dip.is_none() && match self.offloading() {
            true => self.beside_chip(),
            // Still heard, the one jumped to being on its way.
            false => self.p.sink.track.crosses() || self.h.trailing.as_ref().is_some_and(|t| t.gone_at.is_none()),
        };
        match switch_dip(self.settings.fade_ms, kind, playing).filter(|_| !crosses) {
            Some(dip) => {
                let d = self.dip_down(now, dip.down_ms as i64, dip.up_ms as i64);
                d.up_ms = dip.up_ms as i64;
                d.then.push(s);
            }
            None => {
                self.reopen();
                self.crossing = crosses;
                if crosses {
                    // The place said till now does not run on.
                    self.told.said = None;
                }
                self.run_switch(s);
                self.crossing = false;
                // A song asked to play that would not even start stops as one failing later does (`check`).
                if self.playing() || kind == Switch::ToSong {
                    self.set_state(State::Playing);
                }
            }
        }
    }

    /// The dip is down, or a pause cuts it short: its switches are made and the music comes back up.
    fn end_dip(&mut self) {
        let Some(dip) = self.dip.take() else { return };
        if !dip.then.is_empty() {
            self.reopen();
        }
        let mut from = None;
        for s in dip.then {
            from = self.run_switch(s).or(from);
        }
        self.ramp(from, 1.0, dip.up_ms);
        if self.playing() {
            self.set_state(State::Playing);
        }
    }

    /// Makes one switch. Returns the level the music comes back up from when not where the fade left it.
    fn run_switch(&mut self, s: Switched) -> Option<f32> {
        let mut from = None;
        match s {
            Switched::To(i, ms) if i < self.p.queue.read(|q| q.len()) => {
                let seek = self.same_heard(i);
                self.told.seek_landed |= seek;
                self.open_entry(i, ms, Patience::Full, !seek);
            }
            Switched::Next => {
                if let Some(n) = self.p.queue.read(Playlist::next) {
                    self.jump(n, 0);
                }
            }
            Switched::Previous => {
                let has_previous = self.p.queue.read(|q| q.previous().is_some());
                if previous_restarts(self.position_ms(), has_previous, self.settings.previous_always_skips) {
                    self.seek(0);
                    self.told.seek_landed = true;
                } else if let Some(n) = self.p.queue.read(Playlist::previous) {
                    self.jump(n, 0);
                }
            }
            Switched::Seek(ms) => {
                self.seek(ms);
                self.told.seek_landed = true;
            }
            Switched::ToCpu => from = self.hand_to_cpu(),
            Switched::To(..) => {}
        }
        // Only a play_at comes here paused or pausing (a skip or a go_to is parked instead): music is
        // wanted.
        if s.jumps() && (!self.playing() || self.pausing()) && self.current().is_some() {
            self.resume();
        }
        from
    }

    /// At the dip's bottom: the CPU takes the song over from the output's decoder, unless the takeover
    /// was given up meanwhile. Returns the level to come back up from, if not the fade's.
    fn hand_to_cpu(&mut self) -> Option<f32> {
        let t = self.h.takeover.take()?;
        // The track's fade ends at silence, whatever tick it last took.
        self.ramp(None, 0.0, 0);
        let now = self.now();
        let (i, ms) = self.off.as_mut().and_then(|o| o.leave(now))?;
        self.p.app.log("offload given up: the CPU plays on from here");
        let opened = t.ready.then_some((t.id, t.r, t.from_ms));
        self.onto_cpu(i, ms, opened)
    }

    /// Leaves the output's decoder at once, where the ear is.
    fn leave_now(&mut self) {
        let now = self.now();
        if let Some((i, ms)) = self.off.as_mut().and_then(|o| o.leave(now)) {
            self.p.app.log("offload given up: the CPU plays on from here");
            self.onto_cpu(i, ms, None);
        }
    }

    /// A seek in the current song; offloaded, the track restarts at the packet it lands in.
    fn seek(&mut self, ms: i64) {
        self.h.takeover = None;
        match self.chip().and_then(Offload::current) {
            Some(i) => self.open_entry(i, ms, Patience::Full, false),
            None => {
                self.told.title = None;
                self.p.seek(ms);
            }
        }
    }

    fn due(&mut self, now: i64) {
        if self.idle_at.is_some_and(|t| now >= t) {
            self.release();
            if self.state() == State::Paused && self.following.as_ref().is_none_or(|f| f.held) {
                (self.events)(Event::LongPause);
            }
        }
        if matches!(self.playback, Playback::Waiting { retry_at: Some(at) } if now >= at) {
            self.try_again();
        }
        if matches!(self.playback, Playback::Pausing { until } if now >= until) {
            self.faded();
            self.halt();
        }
        if self.dip.as_ref().is_some_and(|d| now >= d.at) {
            self.end_dip();
        }
        self.follow_chain(now);
        self.follow_takeover(now);
    }

    /// A ReplayGain settings change: heard from what the output can still replace on the CPU, or on the
    /// offloaded track's volume.
    fn follow_gain(&mut self) {
        if !std::mem::take(&mut self.gain_changed) {
            return;
        }
        if !self.offloading() {
            return self.p.gain_changed();
        }
        let level = self.current().map_or(1.0, |i| self.gain_of(i));
        let off = self.off.as_mut().expect("offloading");
        if nori_player::gain::offload_allows(level) {
            return off.set_level(level);
        }
        // Turned up: that needs the samples.
        off.on_cpu = Some(OnCpu::TurnedUp);
        self.leave_chip();
    }

    /// Song `i`'s ReplayGain, capped at what may be turned up now.
    fn gain_of(&mut self, i: usize) -> f32 {
        let p = &mut self.p;
        p.queue.read(|q| p.app.gain(q, i)).min(p.gain_max)
    }

    /// A song the network would not bring: held where it was, the output let go, still playing to the
    /// listener, and tried again after [`WAIT_FIRST_MS`], then every [`WAIT_EVERY_MS`]. Following another
    /// device, each start tries it: said once, until one is heard.
    fn wait(&mut self) {
        let Some((i, ms)) = self.p.stopped_place() else { return };
        let again = self.waiting();
        self.release_cpu();
        self.p.sink.track.release();
        self.parked = Some(Parked::let_go((i, ms)));
        let retry_at = self.following.is_none().then(|| self.now() + if self.tries == 0 { WAIT_FIRST_MS } else { WAIT_EVERY_MS });
        self.set(Playback::Waiting { retry_at });
        self.tries += 1;
        self.p.app.log(&format!("waiting for the network, song {i} at {ms} ms"));
        if again {
            return;
        }
        {
            let mut st = self.status.lock();
            st.waiting = true;
            st.buffering = true;
        }
        if !std::mem::replace(&mut self.told.stalled, true) {
            (self.events)(Event::Buffering(true));
        }
        (self.events)(Event::Waiting(true));
    }

    /// Ends a wait; false when there was none.
    fn unwait(&mut self) -> bool {
        if !self.waiting() {
            return false;
        }
        self.set(Playback::Playing);
        true
    }

    /// A press during a wait: the player stands paused on the song, for the press to act on.
    fn end_wait(&mut self) -> bool {
        if !self.unwait() {
            return false;
        }
        self.tries = 0;
        self.set_state(State::Paused);
        true
    }

    /// The song waited on is opened again where it was, or where the device followed is now.
    fn try_again(&mut self) {
        if let Some(f) = self.following.as_mut() {
            return f.start_again();
        }
        self.unwait();
        self.reopen();
        self.resume();
    }

    fn check(&mut self) {
        if self.offloading() {
            self.check_offload();
            // Still offloaded; handed to the CPU for a failure, the failure is said and acted on below.
            if self.offloading() {
                return;
            }
        }
        if let Some(message) = self.p.sink.track.take_warning() {
            self.p.app.log(&message);
        }
        if let Some(message) = self.p.sink.track.take_failure() {
            self.p.app.log(&format!("the output failed: {message}"));
            (self.events)(Event::Error { id: None, kind: PlaybackError::Output, message });
            self.p.pause();
            self.set_state(State::Idle);
            // Let go as after a long pause: the next play opens a new device.
            self.let_go();
        }
        // Following, each start tries a song waited on: said when the wait began.
        let said = self.waiting() && self.following.is_some();
        for (id, kind, message) in std::mem::take(&mut self.p.failures) {
            if self.told.heard.as_ref().is_some_and(|(_, h)| h == &id) {
                self.told.heard_failed = true;
            }
            if said && kind == PlaybackError::Network {
                continue;
            }
            (self.events)(Event::Error { id: Some(id), kind, message });
        }
        self.p.changes.clear();
        let ended = self.p.playing() && self.p.ended();
        let handing = self.h.at_end.filter(|_| self.p.stopping_after() == self.h.at_end);
        let next = handing.map(|i| self.p.queue.read(|q| q.next_of(i, q.repeat())));
        // A device that takes the next song's packets in its stream gets them before it runs dry.
        let hands_on = matches!(next, Some(Some(_))) && self.hands_on_in_ms().is_some_and(|ms| ms <= 0);
        if let Some(next) = next.filter(|_| ended || hands_on) {
            // The output's decoder takes the next song from its start.
            self.h.at_end = None;
            self.p.pause_at_end(false);
            if hands_on {
                self.p.sink.track.hand_on();
            }
            match next {
                Some(n) => {
                    if !self.same_heard(n) {
                        self.capture_leaving(self.now(), true);
                    }
                    self.jump(n, 0);
                }
                None => {
                    self.p.pause();
                    self.set_state(State::Ended);
                }
            }
        } else if let Some(i) = self.p.stopping_after().filter(|_| ended) {
            self.p.pause_at_end(false);
            self.p.pause();
            self.stopped_after(i);
        } else if ended {
            self.p.pause();
            self.set_state(State::Ended);
        } else if !self.p.playing() && self.playback == Playback::Playing && self.dip.is_none() && !self.p.priming() && !self.joins() {
            // The queue's rules stopped playback (a run of songs that would not play), the bridge takes
            // over, or the song waits for the network.
            match self.p.stopped_for() {
                Some(Halt::Wait) => return self.wait(),
                Some(Halt::Bridge) => (self.events)(Event::Bridge { plays: self.plays }),
                _ => self.stopped(),
            }
            self.set_state(State::Paused);
        }
    }

    /// ms until the next song's packets are to follow in the device's stream, where they can.
    fn hands_on_in_ms(&self) -> Option<i64> {
        let track = &self.p.sink.track;
        track.hands_on_in_us().filter(|_| self.p.playing() && self.p.given_out()).map(|us| (us + 999) / 1000)
    }

    fn stopped(&mut self) {
        self.sleep_after = None;
        (self.events)(Event::Stopped { plays: self.plays });
    }

    /// Played to the end of song `i`, where the sleep timer stops: paused on the next song's start
    /// (fetched on play), or ended.
    fn stopped_after(&mut self, i: usize) {
        self.p.queue.live.cancel_waiting_next();
        self.capture_leaving(self.now(), true);
        let next = self.p.queue.read(|q| q.next_of(i, q.repeat()));
        if let Some(n) = next {
            self.parked = Some(Parked::chosen(n, 0, self.p.id_at(n)));
        }
        self.stopped();
        if next.is_some() {
            self.set_state(State::Paused);
        } else {
            self.set(Playback::StoppedAtEnd);
        }
    }

    /// Everything written to the offload track was heard: the end of the queue (or of the sleep timer's
    /// song), or a next song that needs another track or the CPU.
    fn check_offload(&mut self) {
        let Some(off) = self.off.as_mut() else { return };
        let Some(tail) = off.done() else { return };
        let stop_after = off.stop_after;
        let heard = off.heard();
        match tail {
            Tail::Failed { index, kind, why } => self.failed_offloaded(index, 0, kind, why, false, None),
            Tail::Cut { kind, why, alternate } => {
                let (i, ms, _) = heard.expect("a song cut short was placed");
                // The sleep timer's song ends there: nothing follows it.
                self.failed_offloaded(i, ms, kind, why, stop_after == Some(i), alternate);
            }
            Tail::Then(n, patience) => {
                if !self.same_heard(n) {
                    self.capture_leaving(self.now(), true);
                }
                self.jump_with(n, 0, patience);
                if self.state() == State::Playing && !self.playing() {
                    self.go_on();
                }
            }
            Tail::End => {
                let at = off.current();
                off.pause();
                off.stop_after = None;
                match stop_after.filter(|&s| Some(s) == at) {
                    Some(i) => self.stopped_after(i),
                    None => self.set_state(State::Ended),
                }
            }
        }
    }

    /// Says a live stream's title once playback reaches it (after what the output holds).
    fn announce(&mut self, now: i64) {
        if let Some((t, _, i)) = self.told.title.take_if(|t| now >= t.1) {
            if self.told.heard.as_ref().is_some_and(|h| h.0 == i) {
                self.told.announced_for = self.told.heard_seq;
                self.status.lock().announced = Some(t.clone());
                (self.events)(Event::Title(t));
            } else if self.p.reading_index() == Some(i) {
                // Its stream is not the one heard yet.
                self.told.title = Some((t, now + TITLE_AGAIN_MS, i));
            }
        }
        let Some(i) = self.p.reading_index().filter(|_| !self.offloading()) else { return };
        let fresh = self.loading_at(i).and_then(|l| l.announced());
        if let Some(t) = fresh {
            let track = &self.p.sink.track;
            self.told.title = Some((t, now + (track.filled_us() + track.latency_us()) / 1000, i));
        }
    }

    /// Tells a watching client what this wake saw ([`crate::watch`]).
    fn watch(&mut self, now: i64) {
        crate::watch::look(self.watch.as_ref(), || {
            let offloaded = self.offloading();
            let in_output_ms = match self.chip() {
                Some(o) => o.in_track_us() / 1000,
                None => (self.p.sink.track.filled_us() + self.p.sink.track.latency_us()) / 1000,
            };
            let waiting = self.told.stalled || self.waiting_for_bytes();
            let state = self.words(in_output_ms);
            let quiet_ms = self.stall.as_ref().filter(|q| q.standing).map_or(0, |q| now - q.since);
            let output_open = if offloaded { self.off.as_ref().is_some_and(|o| o.track().is_some()) } else { self.p.sink.track.opened() };
            let s = self.status.lock();
            let playing = s.state == State::Playing && !s.switching && !waiting;
            crate::watch::Seen { now_ms: now, playing, offloaded, index: s.index, id: s.id.clone(), position_ms: s.position_ms, in_output_ms, quiet_ms, output_open, state }
        });
    }

    /// The engine's state in words, for a stall report.
    fn words(&self, in_output_ms: i64) -> String {
        let parked = self.parked.as_ref().map(|p| if p.is_chosen() { ", a place chosen" } else { ", output let go" });
        let marks = [(self.dip.is_some(), ", switching"), (self.pausing(), ", pausing"), (self.offloading(), ", offloaded")];
        let mut w = format!("{:?}", self.state());
        marks.iter().filter(|m| m.0).for_each(|m| w.push_str(m.1));
        w.push_str(parked.unwrap_or_default());
        w.push_str(&format!("; {}; ring {} ms, output {in_output_ms} ms", self.p.words(), self.p.sink.track.filled_us() / 1000));
        if self.waiting_for_bytes() {
            w.push_str(", waiting for a song's bytes");
        }
        if self.told.stalled {
            w.push_str(", said to be buffering");
        }
        w.push_str(&format!("; loaders: {}", self.p.tracks.words()));
        w
    }

    /// Keeps [`Status::pcm_why`] current, logging each change.
    fn follow_why(&mut self) {
        let offloaded = self.offloading();
        let mut why = std::mem::take(&mut self.why);
        why.clear();
        let known = match self.chip() {
            Some(o) => o.gapped.as_deref().map(|g| why.push_str(g)).is_some(),
            None => self.current().is_some() && self.why_on_cpu(&mut why).is_ok(),
        };
        let now = known.then_some(why.as_str());
        let mut s = self.status.lock();
        if s.pcm_why.as_deref() != now {
            s.pcm_why = now.map(str::to_owned);
            drop(s);
            if let Some(w) = now {
                self.p.app.log(&format!("{}: {w}", if offloaded { "offloaded" } else { "playing on the CPU" }));
            }
        }
        self.why = why;
    }

    fn why_on_cpu(&self, w: &mut String) -> std::fmt::Result {
        use std::fmt::Write;
        match self.blocked {
            Some(b) => w.write_str(b),
            _ if self.h.at_end.is_some() => w.write_str("offload takes over at the next song"),
            _ => match self.off.as_ref().and_then(|o| o.on_cpu.as_ref()) {
                Some(on_cpu) => write!(w, "{on_cpu}"),
                None => w.write_str("the song began on the CPU before offload was wanted"),
            },
        }
    }

    /// Ends a [`Event::Buffering`]: the CPU path no longer waits for bytes.
    fn unstall(&mut self) {
        self.told.waited = None;
        self.status.lock().buffering = false;
        if std::mem::take(&mut self.told.stalled) {
            (self.events)(Event::Buffering(false));
        }
    }

    /// Keep the sequence with the audio. An edit may reuse its index before the next jump lands.
    fn note_song(&mut self, i: usize, id: ItemKey) {
        self.told.heard = Some((i, id));
        self.told.heard_seq = self.seqs.get(i).copied();
    }

    /// An edit can put another entry of the same song at the same index. The old one
    /// plays on until we jump to the replacement or park there while paused.
    fn other(&self, i: usize, id: Option<&ItemKey>) -> bool {
        let replaced = || self.told.heard_seq != self.seqs.get(i).copied();
        match &self.told.heard {
            Some((h, heard_id)) if *h == i => match id {
                Some(id) => replaced() || id != heard_id,
                None => self.jumped_to.is_some_and(|seq| self.seqs.get(i) == Some(&seq))
                    && (replaced() || self.p.queue.read(|q| q.ids().get(i) != Some(heard_id))),
            },
            _ => true,
        }
    }

    /// Writes the status, then says what changed: a client reading the status on an event finds the
    /// event's song and state there.
    fn report(&mut self, now: i64) {
        let was = self.told.output_playing;
        self.told.output_playing = false;
        let seek = self.told.seek_landed;
        self.report_status(now);
        // Play after the queue ends can restart the same entry without another Song event.
        if !self.told.active && self.state() == State::Playing {
            self.start_progress();
        }
        if let Some(progress) = &mut self.told.progress {
            if let Some((_, ms)) = self.told.read {
                progress.report(now, ms, self.told.output_playing, seek);
            }
        }
        let jumps = self.made();
        // Say the song first, so a start belongs to the new entry even after a jump.
        if self.told.output_playing != was || (self.told.output_playing && jumps != self.told.output_playing_jumps) {
            self.told.output_playing_jumps = jumps;
            self.status.lock().output_playing = self.told.output_playing;
            let credit_ms = if self.told.output_playing {
                self.chip().map_or(0, Offload::presented_since_play_ms)
            } else {
                0
            };
            (self.events)(Event::OutputPlaying { playing: self.told.output_playing, jumps, credit_ms });
        }
    }

    fn report_status(&mut self, now: i64) {
        // These paths can return without a CPU clock reading to retire a due check.
        if self.parked.is_some() || self.waiting() || self.offloading() || self.p.current().is_none() {
            self.told.settles = None;
        }
        // Waiting for the network: the place and the loading said when it began stand, until a start
        // where the device followed is now.
        if self.waiting() && (self.following.is_none() || self.parked.is_some()) {
            return;
        }
        if let Some(p) = self.parked.as_ref() {
            let (i, ms) = (p.at, p.ms);
            // Chosen: its id, if another song than the one last said.
            let chosen = match &p.why {
                Parking::Chosen(id) => Some(self.other(i, Some(id)).then(|| id.clone())),
                Parking::LetGo => None,
            };
            // Playing all the same, a start among others opens it again on its new output: still loading.
            if chosen.is_some() || self.state() != State::Playing {
                self.unstall();
            }
            let Some(another) = chosen else {
                // Let go: the place last reported stands.
                let mut s = self.status.lock();
                s.releases = self.releases;
                s.path = Path::Idle;
                return;
            };
            // A place chosen while paused is where the player is, to the screen; a cast's device's
            // place runs on as it plays there.
            let other = another.is_some();
            let left = self.take_leaving_parked(other);
            if other {
                self.told.period_end_ms = None;
            }
            if let Some(id) = another {
                self.note_song(i, id);
            }
            let there = self.away.as_ref().map(|a| (a.playing, ms + if a.playing { now - a.since } else { 0 }));
            let shown_ms = there.map_or(ms, |t| t.1);
            self.told.read = Some((i, shown_ms));
            self.told.output_playing = there.is_some_and(|(playing, _)| playing);
            let mut mixes = (None, None);
            let mixing_was = self.write_status(i, shown_ms, Moment::now(), |s| {
                s.switching = false;
                s.path = s.path.unheard();
                // The place chosen stands: a pause's fade still heard is of the music before it.
                s.fading_until = None;
                if let Some((playing, _)) = there {
                    s.state = if playing { State::Playing } else { State::Paused };
                    s.buffering = false;
                    // The device's clock runs at real time again after a seek.
                    s.pace = 1.0;
                }
                // A seek while paused starts the song alone but keeps its planned ending.
                s.mixing = false;
                s.mix_from = None;
                s.mix_position_ms = 0;
                if !other && s.index == Some(i) {
                    mixes.1 = s.mix_out;
                }
                (s.mix_in_ms, s.mix_out) = mixes;
            });
            self.say_mixes(mixes);
            if let Some(l) = left {
                self.say_left(l);
            }
            if other {
                self.say_song(i, false);
            }
            if mixing_was {
                (self.events)(Event::Mixing(false));
            }
            self.say_position(now, i, ms);
            return;
        }
        if self.offloading() {
            // The output's decoder says its own waits.
            self.unstall();
            self.told.audible = self.state() == State::Playing;
            self.told.output_playing = self.told.audible && self.chip().is_some_and(Offload::presenting);
            return self.report_offload(now);
        }
        if self.p.current().is_none() {
            self.unstall();
            let mut s = self.status.lock();
            s.path = s.path.unheard();
            return;
        }
        let track = &self.p.sink.track;
        // A start from silence is loading until its first sample is heard; a jump while music plays is not.
        let awaiting = self.p.unheard() && self.state() == State::Playing;
        self.told.first_heard |= self.told.awaiting_audio && !self.p.unheard() && self.state() == State::Playing;
        self.told.awaiting_audio = awaiting;
        // A guest may already have the new song decoded while waiting for its start deadline; a jam's host
        // plays its new place to the others once it is heard there, as they start at that word.
        let unheard = self.p.unheard() && (!self.told.audible || self.following.is_some() || self.p.app.listened_along());
        let stalled = self.state() == State::Playing && ((self.p.starved() && track.filled_us() < STALL_US && track.latency_us() < STALL_US) || unheard);
        self.told.audible = self.state() == State::Playing && !stalled && (self.told.audible || !self.p.unheard());
        self.told.output_playing = self.told.audible && !self.p.unheard();
        if self.told.audible {
            self.tries = 0;
        }
        let stall_changed = std::mem::replace(&mut self.told.stalled, stalled) != stalled;
        let seen = self.p.bar();
        let Some(i) = seen.index.or(self.p.current()) else { return };
        let ms = if seen.index.is_some() { seen.ms } else { self.p.position_ms() };
        let other = self.other(i, None);
        let looped = !other && self.p.loops != self.told.loops;
        let left = self.take_leaving_cpu(other, looped);
        if other || looped {
            self.told.period_end_ms = None;
        }
        if other {
            self.note_song(i, self.p.id_at(i));
        }
        self.told.loops = self.p.loops;
        let mixing = self.p.mixing();
        let mix_from = self.p.mix_from();
        let mix_position_ms = self.p.mix_position_ms().unwrap_or(0);
        // The place moves at the speed times the tempo a mix brings the song in at; a song held while it
        // is mixed out of runs on at 1 ms per ms (`Heard::id`).
        let held = self.p.heard().id.is_some();
        let tempo = self.p.sink.pace_heard();
        let stretched = (tempo - 1.0).abs() > 1e-3;
        self.told.placed |= self.told.stretched && !stretched;
        self.told.stretched = stretched;
        let (speed, underruns, switching) = (self.p.speed().0, self.p.sink.track.underruns(), self.dip.is_some());
        let (chain, meter, compression) = (self.p.sink.chain_in(), self.p.sink.meter_db(), self.p.sink.compression_db());
        let heard = self.state() == State::Playing && !stalled && !switching;
        let mut mixes = (self.p.mix_in_ms(i), self.p.mix_out(i));
        let need_quality = self.told.quality_for.as_ref() != self.told.heard.as_ref();
        let song = self.told.heard.as_ref().filter(|_| need_quality);
        let file_quality = song.and_then(|h| self.p.file_quality(i, &h.1)).cloned();
        if file_quality.is_some() {
            self.told.quality_for = self.told.heard.clone();
        } else if other {
            self.told.quality_for = None;
        }
        let sought = self.sought();
        // Keep a Jam target marked until its first sample. Outside a Jam
        // a jump reports its pace as soon as it lands, as before.
        let awaiting_target = awaiting && (self.jumped_to.is_none() || self.p.app.listened_along());
        let mixing_was = self.write_status(i, sought.unwrap_or(ms), self.p.placed_at(), |s| {
            // Only song `i`'s, under song `i`: a jump pressed and not taken yet shows the song it asks for.
            if s.index != Some(i) {
                mixes = (None, None);
            }
            (s.mix_in_ms, s.mix_out) = mixes;
            if let Some(fq) = file_quality {
                if s.index == Some(i) {
                    s.file_quality = Some(fq);
                }
            }
            s.speed = speed;
            s.pace = if sought.is_some() || (awaiting_target && s.pace == 0.0) { 0.0 }
                else if held { 1.0 } else { speed * tempo as f32 };
            s.mixing = mixing;
            s.mix_from = mix_from;
            s.mix_position_ms = mix_position_ms;
            s.underruns = underruns;
            s.switching = switching;
            s.path = Path::Cpu { chain, heard };
            s.gain_reduction_db = meter;
            s.compression_db = compression;
            s.buffering = stalled;
        });
        if stall_changed {
            (self.events)(Event::Buffering(stalled));
        }
        self.say_mixes(mixes);
        self.say_waits(now, stalled);
        self.say_changes(now, i, ms, other, looped, left, mixing_was, mixing);
    }

    /// Logs playing with no music heard for [`SLOW_MUSIC_MS`], with what the engine holds, and how long
    /// it took once music comes: a wait the user sees as loading.
    fn say_waits(&mut self, now: i64, stalled: bool) {
        match (stalled, self.told.waited) {
            (true, None) => self.told.waited = Some((now, false)),
            (true, Some((since, false))) if now - since >= SLOW_MUSIC_MS => {
                self.told.waited = Some((since, true));
                let words = self.words((self.p.sink.track.filled_us() + self.p.sink.track.latency_us()) / 1000);
                self.p.app.log(&format!("playing, and no music heard for {} ms: {words}", now - since));
            }
            (false, Some((since, said))) => {
                if said {
                    self.p.app.log(&format!("music heard after {} ms of waiting", now - since));
                }
                self.told.waited = None;
            }
            _ => {}
        }
    }

    /// [`Worker::report`] while the songs go to the output's decoder: the queue follows the song heard,
    /// the one after it is fetched, and a song placed again (repeat one) is a loop.
    fn report_offload(&mut self, now: i64) {
        let Some((i, ms, seq)) = self.off.as_mut().and_then(Offload::heard) else { return };
        let other = self.other(i, None);
        let looped = !other && seq != self.record.seq && self.record.seq != 0;
        let left = self.take_leaving_offload(now, ms, other, looped);
        if other || looped {
            self.told.period_end_ms = None;
        }
        self.record.seq = seq;
        if other {
            self.note_song(i, self.p.id_at(i));
            self.p.queue.moved_to(i);
            if let Some(n) = self.p.queue.prefetch_after(i, self.chip().and_then(|o| o.stop_after)) {
                let next = self.p.id_at(n);
                self.p.tracks.upcoming(&next);
            }
        }
        if !self.record.heard && ms > 0 && self.state() == State::Playing {
            // Music is heard: a run of songs that would not play is broken.
            self.record.heard = true;
            self.p.errors.played();
            self.p.app.playing();
        }
        let switching = self.dip.is_some();
        let need_quality = self.told.quality_for.as_ref() != self.told.heard.as_ref();
        let song = self.told.heard.as_ref().filter(|_| need_quality);
        let file_quality = song.and_then(|h| self.off.as_ref()?.file_quality(i, &h.1)).cloned();
        if file_quality.is_some() {
            self.told.quality_for = self.told.heard.clone();
        } else if other {
            self.told.quality_for = None;
        }
        let sought = self.sought();
        let mixing_was = self.write_status(i, sought.unwrap_or(ms), Moment::now(), |s| {
            if let Some(fq) = file_quality {
                if s.index == Some(i) {
                    s.file_quality = Some(fq);
                }
            }
            s.speed = 1.0;
            s.pace = if sought.is_some() { 0.0 } else { 1.0 };
            s.mixing = false;
            s.mix_from = None;
            (s.mix_in_ms, s.mix_out) = (None, None);
            s.switching = switching;
            s.path = Path::Offloaded;
            s.gain_reduction_db = 0.0;
            s.compression_db = 0.0;
        });
        self.say_mixes((None, None));
        self.say_changes(now, i, ms, other, looped, left, mixing_was, false);
    }

    /// Where a seek waiting out the switch's dip goes: the status shows it rather than the place the music
    /// fades out at.
    fn sought(&self) -> Option<i64> {
        match self.dip.as_ref()?.then.last()? {
            Switched::Seek(ms) => Some((*ms).max(0)),
            _ => None,
        }
    }

    /// Writes the song, place (as of `at`), state and releases into the status, then `more`; returns
    /// whether a mix was audible before.
    fn write_status(&mut self, i: usize, ms: i64, at: Moment, more: impl FnOnce(&mut Status)) -> bool {
        self.jumped_to = None;
        let id = self.told.heard.as_ref().map(|h| &h.1);
        // The old song may still be fading. Keep the Jam target visible
        // through the dip, including a queue edit or a seek after the jump.
        let jump = self.dip.as_ref().and_then(|d| d.then.iter().rev().find(|c| c.jumps()));
        let target = match jump {
            Some(Switched::To(index, ms)) if self.p.app.listened_along() => {
                Some((*index, self.sought().unwrap_or((*ms).max(0))))
            }
            _ => None,
        };
        let mut s = self.status.lock();
        let was = s.mixing;
        s.output_playing = self.told.output_playing;
        // A press not taken yet shows what it asks for: this reading is from before it.
        let pressed = self.pressed.load(Ordering::Acquire) != 0;
        if !pressed {
            s.state = self.state();
            if s.announced.is_some() && (s.id.as_ref() != id || self.told.announced_for != self.told.heard_seq) {
                s.announced = None;
                self.told.announced_for = None;
            }
            let (index, position, id, seq) = match target {
                Some((index, from)) => (index, from, None, None),
                None => (i, ms, id, self.told.heard_seq),
            };
            if s.index != Some(index) || s.id.as_ref() != id {
                s.index = Some(index);
                s.id = id.cloned();
                s.file_quality = None;
            }
            s.seq = seq;
            s.position_ms = position;
            s.at = at;
            // The pause was announced at the start of the fade. Remotes need the final position too.
            self.told.placed |= self.playback == Playback::Paused && s.fading_until.is_some() && self.parked.is_none();
            // A fade over music not heard yet is not heard either: the place stays.
            s.fading_until = match self.playback {
                Playback::Pausing { until } if !self.p.unheard() => Some(Moment::now() + Duration::from_millis((until - self.now()).max(0) as u64)),
                _ => None,
            };
        }
        s.releases = self.releases;
        let pending_target = if pressed { s.pace == 0.0 } else { target.is_some() };
        more(&mut s);
        if pending_target {
            s.pace = 0.0;
        }
        let speed = if s.state == State::Playing { s.speed } else { 0.0 };
        drop(s);
        if let Some((_, id)) = &self.told.heard {
            self.p.app.placed(id, ms, speed);
        }
        was
    }

    /// Says the mixes shown, if they are not what was said last.
    fn say_mixes(&mut self, mixes: (Option<i64>, Option<crate::MixSpan>)) {
        if self.told.mixes != mixes {
            self.told.mixes = mixes;
            let (in_ms, out) = mixes;
            (self.events)(Event::Mixes { in_ms, out });
        }
    }

    /// Whether queue index `i` is the same entry last reported (`heard` and `heard_seq`).
    fn same_heard(&self, i: usize) -> bool {
        self.told.heard.as_ref().is_some_and(|(h, _)| *h == i) && self.told.heard_seq == self.seqs.get(i).copied()
    }

    /// Last position recorded for `index`, without extra clock calls or allocations.
    fn last_read_ms(&self, index: usize) -> i64 {
        if let Some((_, ms)) = self.told.read.filter(|&(at, _)| at == index) {
            return ms.max(0);
        }
        let s = self.status.lock();
        if s.index == Some(index) && s.seq == self.told.heard_seq {
            return s.position_ms.max(0);
        }
        0
    }

    /// Best known end position in ms for an outgoing entry that finished naturally.
    fn ended_ms(&self, index: usize, seq: Option<u64>, floor_ms: i64, mixed: bool) -> i64 {
        if mixed {
            if let Some(mix) = self.told.mixes.1 {
                let end = mix.start_ms + mix.length_ms;
                if end > 0 {
                    return end.max(floor_ms);
                }
            }
        }
        if let Some((_, end_ms)) = self.told.period_end_ms.filter(|&(s, end)| s == seq && end > 0) {
            return end_ms;
        }
        if let Some((_, id)) = self.told.heard.as_ref().filter(|(h, _)| *h == index) {
            let dur = self.p.tracks.about(id).duration_ms;
            if dur > 0 {
                return dur.max(floor_ms);
            }
        }
        floor_ms.max(0)
    }

    /// Current audible position of the outgoing entry `(index, seq)` before it is replaced or stopped.
    /// `closing`: true on shutdown so offload can read its live count once as it closes.
    fn live_outgoing_ms(&mut self, now: i64, index: usize, seq: Option<u64>, ended: bool, closing: bool) -> i64 {
        if let Some(a) = self.away.as_ref() {
            if let Some(p) = self.parked.as_ref().filter(|p| p.at == index) {
                return (p.ms + if a.playing { (now - a.since).max(0) } else { 0 }).max(0);
            }
        }
        if let Some(p) = self.parked.as_ref().filter(|p| p.at == index) {
            return p.ms.max(0);
        }
        if self.offloading() {
            if closing {
                if let Some((cur, ms)) = self.off.as_mut().and_then(|o| o.leave(now)) {
                    if cur == index {
                        return ms.max(0);
                    }
                    return self.ended_ms(index, seq, self.last_read_ms(index), false);
                }
            }
            let off_heard = self.off.as_mut().and_then(|o| {
                let (cur, ms, _) = o.heard()?;
                Some((cur, ms, o.in_track_us().max(0) / 1000))
            });
            if let Some((cur, ms, left_ms)) = off_heard {
                if cur == index {
                    if ended {
                        return (ms + left_ms).max(0);
                    }
                    if self.state() == State::Playing {
                        if let Some((_, said_ms, when, pace)) = self.told.said.filter(|s| s.0 == index) {
                            let est = said_ms + ((now - when).max(0) as f64 * pace) as i64;
                            return est.clamp(ms, ms + left_ms).max(0);
                        }
                    }
                    return ms.max(0);
                }
                return self.ended_ms(index, seq, self.last_read_ms(index), false);
            }
            return self.last_read_ms(index);
        }
        if self.p.playing() {
            self.p.clock(now);
        }
        if self.p.mix_from() == Some(index) {
            if let Some(m) = self.p.mix_position_ms() {
                return m.max(0);
            }
        }
        if let Some((cur, ms)) = self.shown() {
            if cur == index && self.p.loops == self.told.loops {
                if ended && !self.p.ended() {
                    return self.ended_ms(index, seq, ms.max(0), false);
                }
                return ms.max(0);
            }
            return self.ended_ms(index, seq, self.last_read_ms(index), false);
        }
        if let Some((_, ms)) = self.p.stopped_place().filter(|&(i, _)| i == index) {
            return ms.max(0);
        }
        self.last_read_ms(index)
    }

    /// Computes [`Leaving`] for the currently reported active entry without storing it.
    fn make_leaving(&mut self, now: i64, ended: bool) -> Option<Leaving> {
        if !self.told.active {
            return None;
        }
        let (index, _) = self.told.heard.as_ref()?;
        let index = *index;
        let seq = self.told.heard_seq;
        let ms = self.live_outgoing_ms(now, index, seq, ended, false);
        Some(Leaving { index, seq, ms, ended })
    }

    /// Saves the outgoing entry's identity and live position before it is replaced.
    fn capture_leaving(&mut self, now: i64, ended: bool) {
        if self.told.leaving.is_some() {
            return;
        }
        self.told.leaving = self.make_leaving(now, ended);
    }

    /// Resolves the outgoing entry's [`Leaving`] before a parked song replaces `told.heard`.
    fn take_leaving_parked(&mut self, other: bool) -> Option<Leaving> {
        self.told.heard_failed = false;
        if !other || !self.told.active {
            self.told.leaving = None;
            return None;
        }
        if let Some(l) = self.told.leaving.take() {
            return Some(l);
        }
        let (old_i, _) = self.told.heard.as_ref()?;
        let old_i = *old_i;
        Some(Leaving { index: old_i, seq: self.told.heard_seq, ms: self.last_read_ms(old_i), ended: false })
    }

    /// Resolves the outgoing entry's [`Leaving`] before a CPU song change or loop replaces `told.heard`.
    fn take_leaving_cpu(&mut self, other: bool, looped: bool) -> Option<Leaving> {
        let failed = std::mem::take(&mut self.told.heard_failed);
        if (!other && !looped) || !self.told.active {
            self.told.leaving = None;
            return None;
        }
        if let Some(l) = self.told.leaving.take() {
            return Some(l);
        }
        let (old_i, _) = self.told.heard.as_ref()?;
        let old_i = *old_i;
        let seq = self.told.heard_seq;
        if failed {
            return Some(Leaving { index: old_i, seq, ms: self.last_read_ms(old_i), ended: false });
        }
        let ms = if self.p.mix_from() == Some(old_i) {
            self.p.mix_position_ms().unwrap_or_else(|| self.ended_ms(old_i, seq, self.last_read_ms(old_i), true))
        } else {
            let mixed = self.status.lock().mixing;
            self.ended_ms(old_i, seq, self.last_read_ms(old_i), mixed)
        };
        Some(Leaving { index: old_i, seq, ms: ms.max(0), ended: true })
    }

    /// Resolves the outgoing entry's [`Leaving`] before an offload song change or loop replaces `told.heard`.
    fn take_leaving_offload(&mut self, now: i64, new_ms: i64, other: bool, looped: bool) -> Option<Leaving> {
        self.told.heard_failed = false;
        if (!other && !looped) || !self.told.active {
            self.told.leaving = None;
            return None;
        }
        if let Some(l) = self.told.leaving.take() {
            return Some(l);
        }
        let (old_i, _) = self.told.heard.as_ref()?;
        let old_i = *old_i;
        let seq = self.told.heard_seq;
        let mut floor = self.last_read_ms(old_i);
        if let Some((_, said_ms, when, pace)) = self.told.said.filter(|s| s.0 == old_i) {
            let est = said_ms + ((now - when).max(0) as f64 * pace) as i64 - new_ms.max(0);
            floor = floor.max(est);
        }
        let ms = self.ended_ms(old_i, seq, floor, false);
        Some(Leaving { index: old_i, seq, ms: ms.max(0), ended: true })
    }

    /// Emits [`Event::Left`] for the song that just finished playing at the end of the queue.
    fn say_left_ended(&mut self, now: i64) {
        if !self.told.active {
            self.told.leaving = None;
            return;
        }
        self.told.active = false;
        self.told.period_end_ms = None;
        if let Some(l) = self.told.leaving.take() {
            self.say_left(l);
            return;
        }
        let Some((index, _)) = self.told.heard.as_ref() else { return };
        let index = *index;
        let seq = self.told.heard_seq;
        let ms = if self.offloading() {
            self.live_outgoing_ms(now, index, seq, true, false)
        } else {
            self.last_read_ms(index)
        };
        self.say_left(Leaving { index, seq, ms, ended: true });
    }

    /// Emits [`Event::Left`] with the final outgoing position before the worker thread exits.
    fn shutdown(&mut self) {
        #[cfg(feature = "plugins")]
        if self.receiver.is_some() {
            return;
        }
        if !self.told.active {
            self.told.leaving = None;
            return;
        }
        self.told.active = false;
        self.told.period_end_ms = None;
        let left = if let Some(l) = self.told.leaving.take() {
            l
        } else {
            let Some((index, _)) = self.told.heard.as_ref() else { return };
            let index = *index;
            let seq = self.told.heard_seq;
            let ms = self.live_outgoing_ms(self.now(), index, seq, false, true);
            Leaving { index, seq, ms, ended: false }
        };
        {
            let mut s = self.status.lock();
            if self.pressed.load(Ordering::Acquire) == 0 && s.index == Some(left.index) && s.seq == left.seq {
                s.position_ms = left.ms;
            }
        }
        self.say_left(left);
    }

    fn say_left(&mut self, left: Leaving) {
        let Leaving { index, seq, ms, ended } = left;
        if let Some(progress) = self.told.progress.take().filter(|p| p.playing.is_some()) {
            (progress.write)(ms, if ended { ProgressState::Ended } else { ProgressState::Stopped });
        }
        (self.events)(Event::Left { index, seq, ms: ms.max(0), ended });
    }

    fn start_progress(&mut self) {
        let Some((_, id)) = &self.told.heard else { return };
        self.told.active = true;
        self.told.progress = self.p.tracks.library.progress_writer(id).map(|write| Progress { write, playing: None, next_ms: 0 });
    }

    fn say_song(&mut self, i: usize, looped: bool) {
        self.start_progress();
        let (id, jumps, seq) = (self.told.heard.as_ref().map(|h| h.1.clone()).unwrap_or_default(), self.made(), self.told.heard_seq);
        (self.events)(if looped { Event::Looped { index: i, seq, id, jumps } } else { Event::Song { index: i, seq, id, jumps } });
    }

    #[allow(clippy::too_many_arguments)]
    fn say_changes(&mut self, now: i64, i: usize, ms: i64, other: bool, looped: bool, left: Option<Leaving>, mixing_was: bool, mixing: bool) {
        if let Some(l) = left {
            self.say_left(l);
        }
        if other || looped {
            self.say_song(i, looped);
        }
        if mixing != mixing_was {
            (self.events)(Event::Mixing(mixing));
        }
        // The place heard, moving on, has left the one last said as it ran on: clients re-anchor. Not
        // through a switch's dip or while the place stands (a stall or a change of path, said otherwise),
        // nor while what was said is fresh (an output starting finds its pace) unless it jumped or the
        // music written moved it.
        if self.dip.is_some() {
            self.told.said = None;
        }
        let moving = self.told.read.replace((i, ms)).is_some_and(|(at, read)| at == i && ms > read);
        let off = |said: Option<(usize, i64, i64, f64)>| said.filter(|s| s.0 == i).map(|(_, said, when, pace)| ms as f64 - (said as f64 + (now - when) as f64 * pace));
        let due = std::mem::take(&mut self.told.due).is_some_and(|t| now >= t);
        let along = self.p.app.listened_along();
        let near = if along { PLACE_DUE_MS } else { PLACE_NEAR_MS } as f64;
        let first = std::mem::take(&mut self.told.first_heard) && (along || off(self.told.said).is_some_and(|o| o.abs() > PLACE_DUE_MS as f64));
        let left = moving
            && off(self.told.said).is_some_and(|o| {
                let age = self.told.said.map_or(0, |s| now - s.2);
                let jumped = age >= PLACE_STARTING_MS && (o > PLACE_LEAP_MS as f64 || (due && o.abs() > near) || (along && o.abs() > PLACE_WRONG_MS as f64));
                jumped || (age >= PLACE_SETTLE_MS && o.abs() > PLACE_LEFT_MS as f64)
            });
        let placed = std::mem::take(&mut self.told.placed) || first || (left && !other && !looped);
        if placed {
            (self.events)(Event::Placed { index: i, ms });
        }
        let started = self.told.said.is_none() || self.told.landing(self.made());
        let positioned = self.say_position(now, i, ms);
        let pace = self.status.lock().pace as f64;
        self.told.said = match self.state() {
            _ if self.dip.is_some() => None,
            State::Playing if other || looped || placed || positioned || self.told.said.is_none() => Some((i, ms, now, pace)),
            State::Playing => self.told.said,
            _ => None,
        };
        let looks_after: &[i64] = if along { &LOOKS_IN_STEP_MS } else { &LOOKS_AFTER_START_MS };
        self.told.settles = match self.told.settles {
            // The chip's own count is read there, and waking for it costs battery.
            _ if self.told.said.is_none() || self.offloading() || self.waiting() => None,
            _ if started => Some((now + looks_after[0], 1)),
            Some((at, looks)) if now >= at => looks_after.get(looks).map(|ms| (now + ms, looks + 1)),
            waiting => waiting,
        };
        // Where the music written will move the place away from what was said, it is looked at again. A
        // held song's place is not the music written's.
        if let (Some(o), false) = (off(self.told.said), self.offloading() || self.p.heard().id.is_some()) {
            let until = self.p.until_next_song_us();
            if let Some(u) = until.filter(|_| !mixing && self.p.current() == Some(i)) {
                self.told.period_end_ms = Some((self.told.heard_seq, (self.p.position_us() + u) / 1000));
            }
            let within = until.map_or(i64::MAX, |u| (u as f64 / self.p.speed().0.max(0.1) as f64) as i64);
            let said_pace = self.told.said.map_or(1.0, |s| s.3);
            let starting = self.told.said.map_or(now, |s| s.2 + PLACE_STARTING_MS);
            self.told.due = self.p.sink.track.leaves(o, said_pace, near, within).map(|us| (now + us / 1000 + 1).max(starting));
        }
    }

    /// [`Event::Position`]: at the pace asked for while playing, and once when a seek or jump lands.
    /// Whether it was said.
    fn say_position(&mut self, now: i64, index: usize, ms: i64) -> bool {
        let jumps = self.made();
        let landed = self.told.landing(jumps);
        let seek = std::mem::take(&mut self.told.seek_landed);
        let due = self.told.positions.is_some() && self.state() == State::Playing && now >= self.told.next_position;
        if due {
            self.told.next_position = now + self.told.positions.expect("checked");
        }
        if landed || due {
            self.told.landed_jumps = jumps;
            (self.events)(Event::Position { index, ms, jumps, seek });
        }
        landed || due
    }

    /// How long the thread may sleep: `None` until a command, `Some(0)` not at all. The music's timers,
    /// and while music should move, the stall checks ([`Worker::restart_if_stalled`]).
    fn wake_in(&self, now: i64) -> Option<i64> {
        let d = [self.wake_for_music(now), self.wake_to_start(), self.p.sink.track.step_in_ms().map(|ms| ms.max(1))].into_iter().flatten().min();
        let look = match &self.stall {
            Some(q) if q.standing && now - q.since < STALL_SAY_MS => Some((q.since + STALL_SAY_MS - now).max(1)),
            Some(q) if q.standing => Some((q.since + STALL_RESTART_MS - now).max(1)),
            Some(_) if d.is_none() && !self.offloading() => Some(STALL_GUARD_MS),
            _ => None,
        };
        [d, look].into_iter().flatten().min()
    }

    fn wake_for_music(&self, now: i64) -> Option<i64> {
        let mut d: Option<i64> = None;
        let mut at = |ms: i64| d = Some(d.map_or(ms, |x| x.min(ms)));
        let (pause_heard, retry_at) = match self.playback {
            Playback::Pausing { until } => (Some(until), None),
            Playback::Waiting { retry_at } => (None, retry_at),
            _ => (None, None),
        };
        if let Some(t) = &self.h.trailing {
            at(match t.gone_at {
                Some(gone) => (gone - now).min(nori_player::transport::FADE_TICK_MS),
                None => t.quiet_at - now,
            });
        }
        for t in [pause_heard, self.dip.as_ref().map(|d| d.at), self.idle_at, retry_at, self.told.title.as_ref().map(|t| t.1)].into_iter().flatten() {
            at(t - now);
        }
        // A replacement on its way wakes the thread as it ends.
        if self.chain_wanted.is_some() && !self.p.sink.track.replacing() {
            at(self.chain_at + CHAIN_EVERY_MS - now);
        }
        // Loaders wake the thread for openings; these are fallbacks.
        if let Some(m) = self.h.takeover.as_ref().filter(|_| self.dip.is_none() && !self.pausing()) {
            at(if m.ready { m.dip_at - now } else { 1_000 });
        }
        let positions = self.told.positions.is_some() && self.state() == State::Playing;
        if let Some(off) = self.chip() {
            if off.unlooked() {
                return Some(0);
            }
            if let Some(ms) = off.wake_in() {
                at(ms);
            }
            if positions {
                at(self.told.next_position - now);
            }
            return d.map(|x| x.max(1));
        }
        if self.p.hungry() && (self.p.playing() || self.p.priming()) {
            return Some(0);
        }
        if !self.p.playing() {
            return d.map(|x| x.max(1));
        }
        let track = &self.p.sink.track;
        let speed = self.p.speed().0.max(0.1) as f64;
        let fill = track.left_us();
        let low = track.low_us();
        if self.p.source_ended() || self.p.sink.reopening() {
            // The end of the queue, or a format change the device reopens for: the pull says when the
            // last of it has played.
            track.wake_at(0);
            at((track.filled_us() + track.latency_us()) / 1000 + 5);
            if let Some(ms) = self.hands_on_in_ms().filter(|&ms| ms > 0 && self.h.at_end.is_some()) {
                at(ms);
            }
        } else if self.p.starved() {
            // The loader wakes the thread; this guards against one that never answers.
            at(1_000);
        } else if fill > low {
            track.wake_at(low);
            // The pull wakes the thread at the low mark; the timer covers a slow device clock. A device
            // that pulls in bursts leaves the ring standing between them, so it gets no timer.
            if !track.wakes_engine() {
                at((fill - low) / 1000 + 1);
            } else if !track.bursts() {
                at((fill - low) / 1000 + 250);
            }
        } else {
            // The burst's own count (which includes the device) does not agree yet.
            at(200);
        }
        // A start is said once its first sample is heard, the output's latency after it was written.
        if self.p.waiting_for_output() && (!self.told.audible || self.told.awaiting_audio) {
            at((track.latency_us() / 1000).max(START_HEARD_MS));
        }
        if let Some((since, false)) = self.told.waited {
            at((since + SLOW_MUSIC_MS - now).max(1));
        }
        // With no screen watching, a change of song (the notification, a car) and a mix's start and end (what shows
        // it, another device's screen among them) are still said on time.
        for u in [self.p.until_next_song_us().map(|u| (u, 5)), self.p.until_heard_changes_us(!positions).map(|u| (u, 1))].into_iter().flatten() {
            at((u.0 as f64 / speed / 1000.0) as i64 + u.1);
        }
        if matches!(self.h.probe, Some(Probe::Opening { .. })) {
            at(1_000);
        }
        if positions {
            at(self.told.next_position - now);
        }
        if let Some((t, _)) = self.told.settles {
            at(t - now);
        }
        if let Some(t) = self.told.due {
            at(t - now);
        }
        d.map(|x| x.max(1))
    }
}
