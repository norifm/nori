//! Steps that can take the process down with them (a system library, a GPU driver, data saved by an
//! earlier run), marked on disk while they run. A run that ends inside one leaves its mark, and the next
//! run skips that step. A step that reads saved data is skipped that once (the data is replaced); one
//! that calls into the system is tried again on the run after, and skipped until the app's version
//! changes once it has crashed twice (a new build may fix it).
//!
//! A drawing step can also hang the app instead of crashing it (a GPU driver that never answers). Where
//! [`watch_hangs`] runs, one that runs past [`SLOW`] is marked hung, and one past [`STUCK`] has the
//! process ended; a run that ends in a hung step counts as [`STRIKES`] crashes, so the next run goes on to
//! the next way of drawing at once.
//!
//! A run that is ended as asked (quit, a signal, the session's end) says so in the marks ([`ended`],
//! [`ended_by_signal`]): the step it ended in did nothing wrong, unless it had hung.
//!
//! The state is global for the same reason as the log's: steps start on any thread, inside code that
//! carries no handle (a window procedure, a decoder's thread).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::alog::{self, CrashEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Opening the queue the last run saved.
    RestoreQueue,
    /// Handing the window to the system's media controls.
    MediaControls,
    /// Giving the system's media controls the cover.
    MediaCover,
    /// Drawing with wgpu on the lowest-power GPU: its driver opened, the window's surface made, the first
    /// frame drawn.
    Wgpu,
    /// The same on the highest-performance GPU (a laptop's other one), once the first crashed.
    OtherGpu,
    /// Drawing with OpenGL on a GPU, the same.
    OpenGl,
    /// Decoding a moving cover.
    MovingCover,
}

const STEPS: [Step; 7] = [Step::RestoreQueue, Step::MediaControls, Step::MediaCover, Step::Wgpu, Step::OtherGpu, Step::OpenGl, Step::MovingCover];

/// Crashes in one step, in one version, after which it is skipped until the next.
const STRIKES: u32 = 2;

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::RestoreQueue => "restore-queue",
            Step::MediaControls => "media-controls",
            Step::MediaCover => "media-cover",
            Step::Wgpu => "wgpu",
            Step::OtherGpu => "other-gpu",
            Step::OpenGl => "opengl",
            Step::MovingCover => "moving-cover",
        }
    }

    fn named(name: &str) -> Option<Step> {
        STEPS.into_iter().find(|s| s.name() == name)
    }

    /// Skipped once: what crashed was the saved data, which the run that skips it replaces.
    fn once(self) -> bool {
        self == Step::RestoreQueue
    }

    /// A step on the window's thread that only waits on the GPU's driver: one running past [`SLOW`] is
    /// the app hung, not working.
    fn drawing(self) -> bool {
        matches!(self, Step::Wgpu | Step::OtherGpu | Step::OpenGl)
    }
}

/// The marks' line of a run ended as asked.
const ENDED: &str = "ended\n";

/// How long a drawing step runs before it is marked hung (it takes well under a second where drawing
/// works): a run that ends in it now counts as hung.
pub const SLOW: Duration = Duration::from_secs(10);
/// How long a drawing step runs before the process is ended, so its watcher starts it again.
pub const STUCK: Duration = Duration::from_secs(20);

/// What [`watch_hangs`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hang {
    /// A drawing step has run past [`SLOW`]; it is marked hung.
    Slow(Step),
    /// A drawing step has run past [`STUCK`]: the process should end.
    Stuck(Step),
}

struct Active {
    step: Step,
    started: Option<Instant>,
    profile: Option<Arc<str>>,
}

struct Marks {
    file: File,
    version: String,
    /// The crashes in each step in this version, of steps not skipped once.
    crashes: Vec<(Step, u32)>,
    /// Steps running now, the latest last, with when they started where hangs are watched.
    running: Vec<Active>,
    /// A queue crash belongs to one profile. Older builds left only the step name.
    skipped_profile: Option<String>,
    /// Running steps that have run past [`SLOW`].
    hung: Vec<Step>,
    /// Steps this run skips.
    skipped: Vec<Step>,
    /// This run is ending as asked ([`ended`]).
    ended: bool,
}

impl Marks {
    fn write(&mut self) {
        let names = |steps: &mut dyn Iterator<Item = Step>| steps.map(|s| s.name()).collect::<Vec<_>>().join(" ");
        let crashes = self.crashes.iter().map(|(s, n)| format!("{}:{n}", s.name())).collect::<Vec<_>>().join(" ");
        let running = names(&mut self.running.iter().map(|a| a.step));
        let profile = self.running.last().and_then(|a| a.profile.as_ref()).map(|p| format!("queue-profile {p}\n")).unwrap_or_default();
        let hung = names(&mut self.hung.iter().copied());
        let ended = if self.ended { ENDED } else { "" };
        let text = format!("version {}\ncrashed {crashes}\nrunning {running}\nhung {hung}\n{profile}{ended}", self.version);
        let written = self.file.seek(SeekFrom::Start(0)).and_then(|_| self.file.write_all(text.as_bytes())).and_then(|()| self.file.set_len(text.len() as u64));
        if let Err(e) = written {
            alog::info(&format!("recovery: the marks were not written: {e}"));
        }
    }
}

static MARKS: Mutex<Option<Marks>> = Mutex::new(None);
/// Woken when a step starts, for [`watch_hangs`].
static STARTED: Condvar = Condvar::new();
/// Whether [`watch_hangs`] runs: only then are steps timed.
static WATCHED: AtomicBool = AtomicBool::new(false);

/// What an earlier run left, read by a run of `version`: the crashes in each step in this version, that
/// run's own counted (the step it ended in: the one entered last, as [`STRIKES`] when it had hung, and
/// not at all when it was ended as asked), and the steps this run skips.
fn read(text: &str, version: &str) -> (Vec<(Step, u32)>, Vec<Step>) {
    let mut lines = text.lines().map(|l| l.split_once(' ').unwrap_or((l, "")));
    let Some(("version", was)) = lines.next() else { return (Vec::new(), Vec::new()) };
    let (mut crashes, mut ended_in, mut hung, mut asked) = (Vec::new(), None, Vec::new(), false);
    for (key, rest) in lines {
        match key {
            "crashed" if was == version => {
                let counted = rest.split(' ').filter_map(|c| c.split_once(':')).filter_map(|(s, n)| Some((Step::named(s)?, n.parse::<u32>().ok()?)));
                crashes.extend(counted.filter(|(s, _)| !s.once()));
            }
            "running" => ended_in = rest.split(' ').filter_map(Step::named).next_back(),
            "hung" => hung = rest.split(' ').filter_map(Step::named).collect(),
            "ended" => asked = true,
            _ => {}
        }
    }
    let ended_in = ended_in.filter(|s| !asked || hung.contains(s));
    if let Some(step) = ended_in.filter(|s| !s.once()) {
        let strikes = if hung.contains(&step) { STRIKES } else { 1 };
        match crashes.iter_mut().find(|(s, _)| *s == step) {
            Some((_, n)) => *n += strikes,
            None => crashes.push((step, strikes)),
        }
    }
    let mut skipped: Vec<Step> = crashes.iter().filter(|(_, n)| *n >= STRIKES).map(|(s, _)| *s).collect();
    if let Some(step) = ended_in.filter(|s| !skipped.contains(s)) {
        skipped.push(step);
    }
    (crashes, skipped)
}

/// Reads what the last run left in `dir` and keeps this run's marks there, once a process. Steps are
/// never skipped without it.
pub fn start(dir: &Path, version: &str) {
    if MARKS.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("recovery");
    let opened = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path);
    let mut file = match opened {
        Ok(f) => f,
        Err(e) => return alog::info(&format!("recovery: {}: {e}", path.display())),
    };
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let (crashes, skipped) = read(&text, version);
    for &step in &skipped {
        alog::info(&format!("recovery: {step:?} is skipped, the last run ended in it"));
        alog::crash(CrashEvent::StepSkipped(step));
    }
    let skipped_profile = text.lines().find_map(|l| l.strip_prefix("queue-profile ")).map(String::from);
    let mut marks = Marks { file, version: version.into(), crashes, running: Vec::new(), hung: Vec::new(), skipped, skipped_profile, ended: false };
    marks.write();
    *MARKS.lock().unwrap_or_else(|e| e.into_inner()) = Some(marks);
}

/// The run is ending as asked: the steps still running are no crash.
pub fn ended() {
    if let Some(m) = MARKS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.ended = true;
        m.write();
    }
}

/// [`ended`] for a signal's handler, which can take no lock: what to `write`, and the descriptor to write it
/// to, both good for the whole run. The marks are written whole, so it lands behind them.
#[cfg(unix)]
pub fn ended_by_signal() -> Option<(std::os::fd::RawFd, &'static [u8])> {
    use std::os::fd::AsRawFd;
    MARKS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|m| (m.file.as_raw_fd(), ENDED.as_bytes()))
}

/// Marks `step` running until the guard drops; None when this run skips it.
pub fn step(step: Step) -> Option<Running> {
    begin(step, None)
}

fn begin(step: Step, profile: Option<Arc<str>>) -> Option<Running> {
    let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = marks.as_mut() {
        if m.skipped.contains(&step) {
            if step != Step::RestoreQueue {
                return None;
            }
            // A legacy mark has no ID. Bind it to the first profile restored, even if
            // clearing that queue fails and a second profile opens in this run.
            if m.skipped_profile.is_none() {
                m.skipped_profile = profile.as_deref().map(String::from);
            }
            if m.skipped_profile.as_deref() == profile.as_deref() {
                return None;
            }
        }
        let watched = WATCHED.load(Ordering::Relaxed) && step.drawing();
        m.running.push(Active { step, started: watched.then(Instant::now), profile: profile.clone() });
        m.write();
        if watched {
            STARTED.notify_all();
        }
    }
    drop(marks);
    alog::crash(CrashEvent::StepStarted(step));
    Some(Running(step, profile))
}

/// Times the drawing steps from now on, on a thread of its own, and calls `on` once a step runs past
/// [`SLOW`] (after marking it hung) and once past [`STUCK`]; the caller ends the process then. Once a
/// process; nothing is watched before [`start`].
pub fn watch_hangs(on: impl Fn(Hang) + Send + 'static) {
    if WATCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("nori-hang-watch".into()).spawn(move || {
        let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            let (found, next) = marks.as_mut().map_or((None, None), |m| m.overdue(now));
            if let Some(hang) = found {
                drop(marks);
                match hang {
                    Hang::Slow(step) => alog::crash(CrashEvent::StepHung { step, seconds: SLOW.as_secs() }),
                    Hang::Stuck(step) => alog::crash(CrashEvent::StepEndedHung { step, seconds: STUCK.as_secs() }),
                }
                on(hang);
                if matches!(hang, Hang::Stuck(_)) {
                    return;
                }
                marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            marks = match next {
                Some(at) => STARTED.wait_timeout(marks, at.saturating_duration_since(now)).unwrap_or_else(|e| e.into_inner()).0,
                None => STARTED.wait(marks).unwrap_or_else(|e| e.into_inner()),
            };
        }
    });
    if let Err(e) = spawned {
        alog::info(&format!("recovery: no watch for hangs: {e}"));
    }
}

impl Marks {
    /// The first hang among the running drawing steps at `now` (a step past [`SLOW`] is marked hung on
    /// the way), else when to look again.
    fn overdue(&mut self, now: Instant) -> (Option<Hang>, Option<Instant>) {
        let mut next: Option<Instant> = None;
        for &Active { step, started, .. } in &self.running {
            let Some(started) = started else { continue };
            let ran = now.saturating_duration_since(started);
            if ran >= STUCK {
                return (Some(Hang::Stuck(step)), None);
            }
            if ran >= SLOW && !self.hung.contains(&step) {
                self.hung.push(step);
                self.write();
                return (Some(Hang::Slow(step)), None);
            }
            let due = started + if self.hung.contains(&step) { STUCK } else { SLOW };
            next = Some(next.map_or(due, |n| n.min(due)));
        }
        (None, next)
    }
}

/// [`start`] for the Android app: its marks under `dir`, for this build.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn recovery_start(dir: String) {
    start(Path::new(&dir), env!("CARGO_PKG_VERSION"));
}

/// The saved queue being restored by the Android app, which closes it once the queue is the player's.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct RestoringQueue {
    _running: Running,
}

/// Marks this profile's restore. None once for the queue that crashed the last run.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn restoring_queue(profile: String) -> Option<Arc<RestoringQueue>> {
    // Recovery marks use one line per field, including for imported profile IDs.
    let key = Arc::from(profile.escape_default().to_string());
    begin(Step::RestoreQueue, Some(key)).map(|_running| Arc::new(RestoringQueue { _running }))
}

/// Once the failed queue is gone, a new one in the same profile can open normally.
pub fn queue_set_aside() {
    if let Some(m) = MARKS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.skipped.retain(|&s| s != Step::RestoreQueue);
        m.skipped_profile = None;
    }
}

/// True when this run skips `step`.
pub fn skips(step: Step) -> bool {
    MARKS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.skipped.contains(&step))
}

/// A step running; its mark goes when it drops, except while a panic unwinds out of it: the step failed,
/// and the next run skips it.
pub struct Running(Step, Option<Arc<str>>);

impl Drop for Running {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        alog::crash(CrashEvent::StepEnded(self.0));
        let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = marks.as_mut() {
            if let Some(at) = m.running.iter().rposition(|a| a.step == self.0 && a.profile == self.1) {
                m.running.remove(at);
                if !m.running.iter().any(|a| a.step == self.0) {
                    m.hung.retain(|&s| s != self.0);
                }
                m.write();
            }
        }
    }
}

impl Running {
    /// The step is going on, not hung: it is timed from now (a first frame the surface asked to be drawn
    /// again).
    pub fn renew(&self) {
        let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = marks.as_mut() else { return };
        if let Some(Active { started, .. }) = m.running.iter_mut().rev().find(|a| a.step == self.0) {
            if started.is_some() {
                *started = Some(Instant::now());
            }
        }
        if m.hung.contains(&self.0) {
            m.hung.retain(|&s| s != self.0);
            m.write();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that ended inside a step skips it next time (the step entered last is blamed); a system
    /// step is tried again after that, and skipped until the version changes once it crashed twice; the
    /// saved queue is skipped only the once.
    #[test]
    fn a_step_a_run_ended_in_is_skipped() {
        use Step::*;
        type Case<'a> = (&'a str, &'a str, &'a [(Step, u32)], &'a [Step]);
        let cases: [Case; 16] = [
            ("version 1\ncrashed opengl:1\nrunning opengl\nhung \nended\n", "1", &[(OpenGl, 1)], &[]),
            ("version 1\ncrashed \nrunning restore-queue\nhung \nended\n", "1", &[], &[]),
            ("version 1\ncrashed \nrunning wgpu\nhung wgpu\nended\n", "1", &[(Wgpu, 2)], &[Wgpu]),
            ("version 1\ncrashed \nrunning wgpu moving-cover\nhung wgpu\nended\n", "1", &[], &[]),
            ("", "1", &[], &[]),
            ("version 1\ncrashed \nrunning wgpu\nhung wgpu\n", "1", &[(Wgpu, 2)], &[Wgpu]),
            ("version 1\ncrashed wgpu:1\nrunning other-gpu\nhung other-gpu\n", "1", &[(Wgpu, 1), (OtherGpu, 2)], &[OtherGpu]),
            ("version 1\ncrashed \nrunning opengl\nhung wgpu\n", "1", &[(OpenGl, 1)], &[OpenGl]),
            ("version 1\ncrashed \nrunning \n", "1", &[], &[]),
            ("version 1\ncrashed \nrunning media-controls media-cover\n", "1", &[(MediaCover, 1)], &[MediaCover]),
            ("version 1\ncrashed media-cover:1\nrunning \n", "1", &[(MediaCover, 1)], &[]),
            ("version 1\ncrashed media-cover:1\nrunning media-cover\n", "1", &[(MediaCover, 2)], &[MediaCover]),
            ("version 1\ncrashed media-cover:2 wgpu:1\nrunning \n", "1", &[(MediaCover, 2), (Wgpu, 1)], &[MediaCover]),
            ("version 1\ncrashed media-cover:2\nrunning \n", "2", &[], &[]),
            ("version 1\ncrashed media-cover:2\nrunning restore-queue\n", "2", &[], &[RestoreQueue]),
            ("version 1\ncrashed what:3 opengl:x\nrunning gone\n", "1", &[], &[]),
        ];
        for (left, version, crashes, skipped) in cases {
            assert_eq!(read(left, version), (crashes.to_vec(), skipped.to_vec()), "{left:?} read by {version}");
        }
    }

    /// A drawing step is marked hung past [`SLOW`] (written for the next run), and stuck past [`STUCK`];
    /// steps that are not timed never are.
    #[test]
    fn a_drawing_step_past_its_time_is_hung_then_stuck() {
        let dir = nori_testdir::TempDir::new("recovery-hung");
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(dir.join("recovery")).unwrap();
        let t0 = Instant::now();
        let running = vec![
            Active { step: Step::MediaControls, started: None, profile: None },
            Active { step: Step::Wgpu, started: Some(t0), profile: None },
        ];
        let mut m = Marks { file, version: "1".into(), crashes: Vec::new(), running, hung: Vec::new(), skipped: Vec::new(), skipped_profile: None, ended: false };
        let secs = |n| t0 + Duration::from_secs(n);
        assert_eq!(m.overdue(secs(5)), (None, Some(t0 + SLOW)));
        assert_eq!(m.overdue(secs(11)), (Some(Hang::Slow(Step::Wgpu)), None));
        assert!(std::fs::read_to_string(dir.join("recovery")).unwrap().contains("\nhung wgpu\n"), "the next run counts it hung");
        assert_eq!(m.overdue(secs(12)), (None, Some(t0 + STUCK)), "marked once");
        assert_eq!(m.overdue(secs(21)), (Some(Hang::Stuck(Step::Wgpu)), None));
        m.running.retain(|a| a.step != Step::Wgpu);
        assert_eq!(m.overdue(secs(60)), (None, None), "nothing timed is left");
    }

    /// Steps end their marks and a crash keeps them, across runs: the marks of one run are what the
    /// next reads. One process stands for every run, so this is the only test that starts marks.
    #[test]
    fn runs_skip_what_the_last_ended_in() {
        let dir = nori_testdir::TempDir::new("recovery");
        let run = || {
            *MARKS.lock().unwrap() = None;
            start(dir.path(), "1")
        };
        run();
        drop(step(Step::RestoreQueue).expect("nothing skipped yet"));
        let crashed = step(Step::MediaCover).expect("nothing skipped yet");
        std::mem::forget(crashed);

        run();
        assert!(skips(Step::MediaCover) && !skips(Step::RestoreQueue), "the step the last run ended in");
        assert!(step(Step::MediaCover).is_none());
        std::mem::forget(step(Step::RestoreQueue).expect("not skipped"));

        run();
        assert!(!skips(Step::MediaCover) && skips(Step::RestoreQueue), "the cover tried again, the queue skipped");
        std::mem::forget(step(Step::MediaCover).expect("tried again"));
        for _ in 0..2 {
            run();
            assert!(skips(Step::MediaCover) && !skips(Step::RestoreQueue), "the cover after two crashes, the queue once");
        }
        *MARKS.lock().unwrap() = None;
        start(dir.path(), "2");
        assert!(!skips(Step::MediaCover), "a new version tries again");

        // Quit while a moving cover plays: kept said though another step's end is written after it.
        std::mem::forget(step(Step::MovingCover).expect("not skipped"));
        let last = step(Step::MediaCover).expect("not skipped");
        ended();
        drop(last);
        *MARKS.lock().unwrap() = None;
        start(dir.path(), "2");
        assert!(!skips(Step::MovingCover), "no crash");

        let other = restoring_queue("other".into()).unwrap();
        let crashed = restoring_queue("bad\nended".into()).unwrap();
        drop(other);
        std::mem::forget(crashed);
        run();
        drop(restoring_queue("other".into()).expect("opening a healthy queue first must preserve it"));
        assert!(restoring_queue("bad\nended".into()).is_none());
        drop(restoring_queue("other".into()).expect("the next profile is safe too"));
        assert!(restoring_queue("bad\nended".into()).is_none(), "a failed write must not retry the crash");
        queue_set_aside();
        drop(restoring_queue("bad\nended".into()).expect("a new queue in the recovered profile is safe"));
        *MARKS.lock().unwrap() = None;
    }
}
