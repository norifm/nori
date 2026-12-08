//! Songs as WAV files, and the simulated app planning one fixed mix out of song `a`.

use std::path::PathBuf;

use nori_engine::{Library, Located, Source};
use nori_player::automix::analysis::Analyzer;
use nori_player::engine::{Host, Plan};
use nori_player::key::ItemKey;
use nori_player::pipeline::App;
use nori_player::sim;
use nori_player::transitions::WindowSong;

/// Songs as WAV files in a temporary directory: id, path, length in ms.
pub struct WavFiles(Vec<(String, PathBuf, i64)>, #[allow(dead_code)] nori_testdir::TempDir);

impl WavFiles {
    /// `songs` (id, WAV bytes, seconds) written under a directory named for `test`.
    pub fn new<'a>(test: &str, songs: impl IntoIterator<Item = (&'a str, Vec<u8>, f64)>) -> WavFiles {
        let dir = nori_testdir::TempDir::new(test);
        let songs = songs
            .into_iter()
            .map(|(id, bytes, secs)| {
                let path = dir.join(format!("{id}.wav"));
                std::fs::write(&path, bytes).unwrap();
                (id.to_string(), path, (secs * 1000.0) as i64)
            })
            .collect();
        WavFiles(songs, dir)
    }
}

impl Library for WavFiles {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let (_, path, ms) = self.0.iter().find(|s| s.0 == id).cloned().ok_or("no such song")?;
        Ok(Located { source: Source::File(vec![path]), hint: Some("wav".into()), duration_ms: Some(ms), estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        let ms = self.0.iter().find(|s| s.0 == id).map_or(0, |s| s.2);
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: ms, ..Default::default() }
    }
}

/// The simulated app with AutoMix on, planning `.1` out of `a` and nothing out of any other song.
pub struct Planned(pub sim::App, pub fn() -> Plan);

impl Host for Planned {
    fn plan_for(&mut self, id_key: &ItemKey, _seq: u64) -> Option<Plan> {
        (id_key.id == "a").then(self.1)
    }
    fn wants_analysis(&mut self, id_key: &ItemKey) -> Option<u64> {
        self.0.wants_analysis(&ItemKey::own(&id_key.id))
    }
    fn analysed(&mut self, id_key: &ItemKey, a: Analyzer, channels: usize, frames: u64, rate: u32) {
        self.0.analysed(&ItemKey::own(&id_key.id), a, channels, frames, rate)
    }
    fn log(&mut self, message: &str) {
        self.0.log(message)
    }
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
}

impl App for Planned {
    fn clock(&mut self, now_ms: i64) {
        self.0.clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        true
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.window(songs, ids, seqs, shuffling)
    }
    fn transitions_off(&mut self, off: bool) {
        self.0.transitions_off(off)
    }
    fn gain(&mut self, list: &nori_player::playlist::Playlist, index: usize) -> f32 {
        self.0.gain(list, index)
    }
}
