//! Steps that can take the process down with them (a system library, a GPU driver, data saved by an
//! earlier run), marked on disk while they run. A run that ends inside one leaves its mark, and the next
//! run skips that step. A step that reads saved data is skipped that once (the data is replaced); one
//! that calls into the system is tried again on the run after, and skipped until the app's version
//! changes once it has crashed twice (a new build may fix it).
//!
//! The state is global for the same reason as the log's: steps start on any thread, inside code that
//! carries no handle (a window procedure, a decoder's thread).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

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
}

struct Marks {
    file: File,
    version: String,
    /// The crashes in each step in this version, of steps not skipped once.
    crashes: Vec<(Step, u32)>,
    /// Steps running now, the latest last.
    running: Vec<Step>,
    /// Steps this run skips.
    skipped: Vec<Step>,
}

impl Marks {
    fn write(&mut self) {
        let crashes = self.crashes.iter().map(|(s, n)| format!("{}:{n}", s.name())).collect::<Vec<_>>().join(" ");
        let running = self.running.iter().map(|s| s.name()).collect::<Vec<_>>().join(" ");
        let text = format!("version {}\ncrashed {crashes}\nrunning {running}\n", self.version);
        let written = self.file.seek(SeekFrom::Start(0)).and_then(|_| self.file.write_all(text.as_bytes())).and_then(|()| self.file.set_len(text.len() as u64));
        if let Err(e) = written {
            alog::info(&format!("recovery: the marks were not written: {e}"));
        }
    }
}

static MARKS: Mutex<Option<Marks>> = Mutex::new(None);

/// What an earlier run left, read by a run of `version`: the crashes in each step in this version, that
/// run's own counted (the step it ended in: the one entered last), and the steps this run skips.
fn read(text: &str, version: &str) -> (Vec<(Step, u32)>, Vec<Step>) {
    let mut lines = text.lines().map(|l| l.split_once(' ').unwrap_or((l, "")));
    let Some(("version", was)) = lines.next() else { return (Vec::new(), Vec::new()) };
    let (mut crashes, mut ended_in) = (Vec::new(), None);
    for (key, rest) in lines {
        match key {
            "crashed" if was == version => {
                let counted = rest.split(' ').filter_map(|c| c.split_once(':')).filter_map(|(s, n)| Some((Step::named(s)?, n.parse::<u32>().ok()?)));
                crashes.extend(counted.filter(|(s, _)| !s.once()));
            }
            "running" => ended_in = rest.split(' ').filter_map(Step::named).next_back(),
            _ => {}
        }
    }
    if let Some(step) = ended_in.filter(|s| !s.once()) {
        match crashes.iter_mut().find(|(s, _)| *s == step) {
            Some((_, n)) => *n += 1,
            None => crashes.push((step, 1)),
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
    let mut marks = Marks { file, version: version.into(), crashes, running: Vec::new(), skipped };
    marks.write();
    *MARKS.lock().unwrap_or_else(|e| e.into_inner()) = Some(marks);
}

/// Marks `step` running until the guard drops; None when this run skips it.
pub fn step(step: Step) -> Option<Running> {
    let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = marks.as_mut() {
        if m.skipped.contains(&step) {
            return None;
        }
        m.running.push(step);
        m.write();
    }
    drop(marks);
    alog::crash(CrashEvent::StepStarted(step));
    Some(Running(step))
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

/// [`step`] of [`Step::RestoreQueue`] for the Android app; None when the last run ended in it, and this
/// one starts with an empty queue.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn restoring_queue() -> Option<std::sync::Arc<RestoringQueue>> {
    step(Step::RestoreQueue).map(|_running| std::sync::Arc::new(RestoringQueue { _running }))
}

/// True when this run skips `step`.
pub fn skips(step: Step) -> bool {
    MARKS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.skipped.contains(&step))
}

/// A step running; its mark goes when it drops, except while a panic unwinds out of it: the step failed,
/// and the next run skips it.
pub struct Running(Step);

impl Drop for Running {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        alog::crash(CrashEvent::StepEnded(self.0));
        let mut marks = MARKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = marks.as_mut() {
            if let Some(at) = m.running.iter().rposition(|&s| s == self.0) {
                m.running.remove(at);
                m.write();
            }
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
        let cases: [Case; 9] = [
            ("", "1", &[], &[]),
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
        *MARKS.lock().unwrap() = None;
    }
}
