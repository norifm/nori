//! Steps that can take the process down with them (a system library, a GPU driver, data saved by an
//! earlier run), marked on disk while they run. A run that ends inside one leaves its mark, and the next
//! run skips that step: once for one that reads saved data (the data is replaced), until the app's
//! version changes for one that calls into the system (a new build may fix it).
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
    /// Choosing and opening the GPU.
    Renderer,
    /// Decoding a moving cover.
    MovingCover,
}

const STEPS: [Step; 5] = [Step::RestoreQueue, Step::MediaControls, Step::MediaCover, Step::Renderer, Step::MovingCover];

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::RestoreQueue => "restore-queue",
            Step::MediaControls => "media-controls",
            Step::MediaCover => "media-cover",
            Step::Renderer => "renderer",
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
    /// Steps running now, the latest last.
    running: Vec<Step>,
    /// Steps this run skips.
    skipped: Vec<Step>,
}

impl Marks {
    /// The steps to skip on later runs of this version: those skipped now that are not skipped once.
    fn kept(&self) -> impl Iterator<Item = Step> + '_ {
        self.skipped.iter().copied().filter(|s| !s.once())
    }

    fn write(&mut self) {
        let names = |steps: &mut dyn Iterator<Item = Step>| steps.map(Step::name).collect::<Vec<_>>().join(" ");
        let text = format!("version {}\nskip {}\nrunning {}\n", self.version, names(&mut self.kept()), names(&mut self.running.iter().copied()));
        let written = self.file.seek(SeekFrom::Start(0)).and_then(|_| self.file.write_all(text.as_bytes())).and_then(|()| self.file.set_len(text.len() as u64));
        if let Err(e) = written {
            alog::info(&format!("recovery: the marks were not written: {e}"));
        }
    }
}

static MARKS: Mutex<Option<Marks>> = Mutex::new(None);

/// What an earlier run of `version` left: the steps it skipped for good, and the step it ended in.
fn read(text: &str, version: &str) -> Vec<Step> {
    let mut lines = text.lines().filter_map(|l| l.split_once(' ').or(Some((l, ""))));
    let Some(("version", was)) = lines.next() else { return Vec::new() };
    let mut skipped = Vec::new();
    for (key, steps) in lines {
        let mut steps = steps.split(' ').filter_map(Step::named);
        match key {
            "skip" if was == version => skipped.extend(steps),
            // The step entered last is the one the run ended in.
            "running" => skipped.extend(steps.next_back()),
            _ => {}
        }
    }
    let mut once = Vec::new();
    for s in skipped {
        if !once.contains(&s) {
            once.push(s);
        }
    }
    once
}

/// Reads what the last run left in `dir` and keeps this run's marks there. Steps are never skipped
/// without it.
pub fn start(dir: &Path, version: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("recovery");
    let opened = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path);
    let mut file = match opened {
        Ok(f) => f,
        Err(e) => return alog::info(&format!("recovery: {}: {e}", path.display())),
    };
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let skipped = read(&text, version);
    for &step in &skipped {
        alog::info(&format!("recovery: {step:?} is skipped, the last run ended in it"));
        alog::crash(CrashEvent::StepSkipped(step));
    }
    let mut marks = Marks { file, version: version.into(), running: Vec::new(), skipped };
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

    /// A run that ended inside a step skips it next time: a system step until the version changes, the
    /// saved queue once; the step entered last is the one blamed.
    #[test]
    fn a_step_a_run_ended_in_is_skipped() {
        let cases: [(&str, &str, &[Step]); 7] = [
            ("", "1", &[]),
            ("version 1\nskip \nrunning \n", "1", &[]),
            ("version 1\nskip \nrunning media-controls media-cover\n", "1", &[Step::MediaCover]),
            ("version 1\nskip media-cover renderer\nrunning \n", "1", &[Step::MediaCover, Step::Renderer]),
            ("version 1\nskip media-cover\nrunning \n", "2", &[]),
            ("version 1\nskip media-cover\nrunning restore-queue\n", "2", &[Step::RestoreQueue]),
            ("version 1\nskip what\nrunning gone\n", "1", &[]),
        ];
        for (left, version, want) in cases {
            assert_eq!(read(left, version), want, "{left:?} read by {version}");
        }
    }

    /// Steps end their marks and a crash keeps them, across runs: the marks of one run are what the
    /// next reads. One process stands for every run, so this is the only test that starts marks.
    #[test]
    fn runs_skip_what_the_last_ended_in() {
        let dir = nori_testdir::TempDir::new("recovery");
        let run = || start(dir.path(), "1");
        run();
        drop(step(Step::RestoreQueue).expect("nothing skipped yet"));
        let crashed = step(Step::MediaCover).expect("nothing skipped yet");
        std::mem::forget(crashed);

        run();
        assert!(skips(Step::MediaCover) && !skips(Step::RestoreQueue));
        assert!(step(Step::MediaCover).is_none());
        std::mem::forget(step(Step::RestoreQueue).expect("not skipped"));

        run();
        assert!(skips(Step::MediaCover) && skips(Step::RestoreQueue), "the cover until an update, the queue once");
        run();
        assert!(skips(Step::MediaCover) && !skips(Step::RestoreQueue));
        start(dir.path(), "2");
        assert!(!skips(Step::MediaCover), "a new version tries again");
        *MARKS.lock().unwrap() = None;
    }
}
