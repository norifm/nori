
use nori_player::automix::synth::Synth;
use nori_player::pcm::Encoding;

use super::*;
use crate::{Core, ItemKey};

fn keys(ids: &[&str]) -> Vec<ItemKey> {
    ids.iter().map(|id| ItemKey::own(*id)).collect()
}

#[test]
fn analysis_stored_or_missing() {
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    assert_eq!(core.analysis_get(ItemKey::own("a")).unwrap(), None);
    assert_eq!(core.analysis_missing(vec![ItemKey::own("a"), ItemKey::own("b")]).unwrap(), keys(&["a", "b"]));
    let s = Synth::new(120.0);
    let bytes: Vec<u8> = s.render().iter().flat_map(|v| v.to_le_bytes()).collect();
    let t = core.analysis_run("a".into(), bytes, s.rate as i32, 1, Encoding::Float).unwrap();
    assert_eq!(core.analysis_get(ItemKey::own("a")).unwrap(), Some(t.clone()));
    assert_eq!(core.analysis_missing(vec![ItemKey::own("a"), ItemKey::own("b")]).unwrap(), keys(&["a", "b"]), "no vocal curve yet");
    let curve = nori_player::automix::vocal::VocalCurve { fps: 10.0, t0: 0.0, level: vec![1, 2, 3], loudness: vec![4, 5, 6] };
    nori_automix::store::put_voice(&core.db.lock(), "a", &curve).unwrap();
    assert_eq!(core.analysis_missing(vec![ItemKey::own("a"), ItemKey::own("b")]).unwrap(), keys(&["b"]));
    core.analysis_store(TrackAnalysis { song_id: "b".into(), analysis_version: 38, ..t.clone() }).unwrap();
    nori_automix::store::put_voice(&core.db.lock(), "b", &curve).unwrap();
    assert_eq!(core.analysis_missing(vec![ItemKey::own("a"), ItemKey::own("b")]).unwrap(), keys(&["b"]), "old version");
    core.analysis_store(TrackAnalysis { bpm: 99.5, ..t.clone() }).unwrap();
    assert_eq!(core.analysis_get(ItemKey::own("a")).unwrap().unwrap().bpm, 99.5, "store replaces");
}

#[test]
fn finish_stores_row_and_voice() {
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    let s = Synth::new(128.0);
    let x = s.render();
    let mut a = analysis::Analyzer::new(s.rate, 60_000);
    a.feed(&x[..s.rate as usize * 10]);
    assert_eq!(core.analysis_finish(&ItemKey::own("x"), a).unwrap(), None, "10 s is not a track");
    let mut a = analysis::Analyzer::new(s.rate, 60_000);
    a.feed(&x);
    let t = core.analysis_finish(&ItemKey::own("x"), a).unwrap().unwrap();
    assert!((t.bpm - 128.0).abs() < 0.05);
    assert_eq!(core.analysis_get(ItemKey::own("x")).unwrap(), Some(t));
    let voice = core.analysis_voice(&ItemKey::own("x")).unwrap().expect("a curve");
    let secs = x.len() as f64 / s.rate as f64;
    assert!((voice.seconds() - secs).abs() < 0.5, "{} s of curve for {secs} s", voice.seconds());
    assert_eq!(core.analysis_voice(&ItemKey::own("none")).unwrap(), None);
}

impl Core {
    fn analysis_store(&self, analysis: TrackAnalysis) -> Result<()> {
        Ok(put(&self.db.lock(), &analysis)?)
    }

    fn analysis_run(&self, song_id: String, pcm: Vec<u8>, sample_rate: i32, channels: i32, encoding: Encoding) -> Result<TrackAnalysis> {
        let a = analyse_bytes(&song_id, &pcm, sample_rate, channels, encoding).track;
        Ok(nori_automix::store::put_measured(&self.db.lock(), a, 0)?)
    }
}

#[test]
fn what_the_model_read_stays() {
    use nori_player::automix::beats::{EndGrid, EndRead, GRID_CHECKED, GRID_NEURAL};
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    let id = ItemKey::own("s");
    let s = Synth { secs: 60.0, ..Synth::new(120.0) };
    let x = s.render();
    let measured = |id: &ItemKey| {
        let mut a = analysis::Analyzer::new(s.rate, 60_000);
        a.feed(&x);
        core.analysis_measure(id, a).unwrap().unwrap()
    };
    let first = measured(&id);
    core.analysis_store(TrackAnalysis { song_id: "old".into(), analysis_version: 1, ..first.track.clone() }).unwrap();
    assert_eq!(core.analysis_neural_missing(vec![id.clone(), ItemKey::own("old"), ItemKey::own("none")]).unwrap(), keys(&["s"]));
    let sure = EndGrid { bpm: 90.0, offset_ms: 10.0, confidence: 1.0, stability: 1.0, downbeat_phase: 0, beats_per_bar: 3, other_phase: None, anchor_ms: 0.0, span_ms: None };
    let read = core.analysis_read(&id, first, &EndRead { grid: Some(sure), ..EndRead::default() }, &EndRead::default()).unwrap().unwrap();
    assert_eq!((read.intro_bpm, read.intro_beats_per_bar, read.intro_grid_source, read.outro_grid_source), (90.0, 3, GRID_NEURAL, GRID_CHECKED));
    assert_eq!(core.analysis_get(id.clone()).unwrap().as_ref(), Some(&read));
    assert!(core.analysis_neural_missing(vec![id.clone()]).unwrap().is_empty());
    // Measured again as it plays, the song is still what the model made of it.
    assert_eq!(measured(&id).track, read);
    // Replacing a file in place can keep its id. Both paths must ask to measure the new recording.
    let requeue = |duration| {
        core.session.register(vec![crate::Song { id: id.id.clone(), duration, ..Default::default() }]);
        core.session.set(vec![id.clone()], Some(0), false, None);
        core.session.window()
    };
    core.analysis_store(TrackAnalysis { duration_ms: 90_000, ..read.clone() }).unwrap();
    assert!(requeue(90));
    assert_eq!(core.session.planner.wants_analysis(&id), None);
    assert!(requeue(60));
    assert!(core.session.planner.analysis(&id).is_none());
    assert_eq!(core.analysis_missing(vec![id.clone()]).unwrap(), keys(&["s"]), "measure ahead");
    assert_eq!(core.session.planner.wants_analysis(&id), Some(60_000), "measure during playback");
    assert_eq!(measured(&id).track.intro_grid_source, 0);
    assert!(core.analysis_missing(vec![id.clone()]).unwrap().is_empty());
    assert_eq!(core.session.planner.wants_analysis(&id), None);
    assert_eq!(core.session.planner.analysis(&id).unwrap().duration_ms, 60_000);
    // An analysis from before an update also starts again.
    core.analysis_store(TrackAnalysis { analysis_version: 38, ..read }).unwrap();
    assert_eq!(measured(&id).track.intro_grid_source, 0);
}

/// The loudness by itself is what a whole analysis finds, and counts until either is out of date.
#[test]
fn loudness_alone_is_the_analysis_loudness() {
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    let id = ItemKey::own("s");
    let song = Synth::new(120.0);
    // Interleaved, louder on one side.
    let samples: Vec<f32> = song.render().iter().flat_map(|v| [*v, v * 0.4]).collect();
    let ms = (samples.len() / 2) as i64 * 1000 / song.rate as i64;
    let hear = |mut stream: AnalysisStream| {
        samples.chunks(4096).for_each(|x| stream.feed_f32(x));
        stream
    };
    let light = || hear(AnalysisStream::loudness(song.rate, 2, 0));
    let register = |ms: i64| core.session.register(vec![crate::Song { id: id.id.clone(), duration: (ms / 1000) as u32, ..Default::default() }]);
    let missing = || !core.loudness_missing(vec![id.clone()]).unwrap().is_empty();
    register(ms);
    assert!(missing());
    assert!(core.loudness_finish_whole(&id, light(), ms).unwrap());
    let alone = core.session.loudness(&id).expect("leveled by it");
    assert!(!missing());
    assert_eq!(core.analysis_missing(vec![id.clone()]).unwrap(), std::slice::from_ref(&id), "all else is still to be measured");
    register(ms * 2);
    assert!(missing(), "of a recording of another length");
    assert!(!core.loudness_finish_whole(&id, light(), ms * 2).unwrap(), "nor is part of a song stored");
    register(ms);

    let whole = core.analysis_finish_whole(&id, hear(AnalysisStream::new(song.rate, 2, 0)), ms).unwrap().unwrap();
    assert_eq!(core.session.loudness(&id), Some(alone), "to the bit");
    assert!(!missing());
    core.analysis_store(TrackAnalysis { analysis_version: 38, ..whole.track }).unwrap();
    assert!(missing(), "an analysis from before an update");
}

/// A song decoded again for its ends takes the analysis stored, unless that is out of date or of another recording.
#[test]
fn an_analysis_is_taken_again_only_while_it_counts() {
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    let id = ItemKey::own("s");
    let song = Synth::new(120.0);
    let samples = song.render();
    let stream = |seconds: u32| {
        let mut stream = AnalysisStream::new(song.rate, 1, seconds as u64 * 1000);
        stream.feed_f32(&samples[..(seconds * song.rate) as usize]);
        stream
    };
    let first = core.analysis_finish_whole(&id, stream(60), 60_000).unwrap().unwrap();
    let marked = TrackAnalysis { bpm: 99.5, ..first.track.clone() };
    core.analysis_store(marked.clone()).unwrap();
    let again = core.analysis_again(&id, stream(60), 60_000).unwrap().unwrap();
    assert_eq!(again.track, marked, "the row, not measured again");
    let [read, fresh] = [again, first].map(|m| core.analysis_read(&id, m, &EndRead::default(), &EndRead::default()).unwrap().unwrap());
    assert_eq!(TrackAnalysis { analysed_ms: 0, ..read }, TrackAnalysis { analysed_ms: 0, ..fresh }, "and the model makes the same of it");

    core.analysis_store(TrackAnalysis { analysis_version: nori_automix::store::COMPATIBLE_FROM - 1, ..marked.clone() }).unwrap();
    let older = core.analysis_again(&id, stream(60), 60_000).unwrap().unwrap();
    assert!(older.track.bpm != 99.5 && older.track.analysis_version == ANALYSIS_VERSION, "an older version is measured again");
    core.analysis_store(TrackAnalysis { analysis_version: ANALYSIS_VERSION, ..marked }).unwrap();
    let shorter = core.analysis_again(&id, stream(32), 32_000).unwrap().unwrap();
    assert!(shorter.track.duration_ms == 32_000 && shorter.track.bpm != 99.5, "so is a recording of another length");
    assert_eq!(core.analysis_get(id).unwrap(), Some(shorter.track), "and stored");
}

#[test]
fn delayed_analysis_cannot_replace_a_shorter_recording() {
    let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
    let id = ItemKey::own("s");
    let song = Synth::new(120.0);
    let samples = song.render();
    let stream = |seconds: u32| {
        let mut stream = AnalysisStream::new(song.rate, 1, seconds as u64 * 1000);
        stream.feed_f32(&samples[..(seconds * song.rate) as usize]);
        stream
    };
    let requeue = |duration| {
        core.session.register(vec![crate::Song { id: id.id.clone(), duration, ..Default::default() }]);
        core.session.set(vec![id.clone()], Some(0), false, None);
        assert!(core.session.window());
    };
    requeue(60);
    let old = core.analysis_finish_whole(&id, stream(60), 60_000).unwrap().unwrap();
    let arriving = stream(60);
    requeue(32);
    let new = core.analysis_finish_whole(&id, stream(32), 32_000).unwrap().unwrap();
    assert!(core.analysis_read(&id, old, &EndRead::default(), &EndRead::default()).unwrap().is_none());
    assert!(core.analysis_finish_whole(&id, arriving, 60_000).unwrap().is_none());
    assert_eq!(core.analysis_get(id.clone()).unwrap(), Some(new.track));
    assert!((core.analysis_voice(&id).unwrap().unwrap().seconds() - 32.0).abs() < 0.5);
    assert_eq!(core.session.planner.wants_analysis(&id), None);
}

#[test]
fn downloads_are_offered_an_analysis_when_automix_turns_on_and_once_per_version() {
    use crate::settings::AutoMixMode::{Dj, Off, Smooth};
    let dir = nori_testdir::TempDir::new("analysis-offer");
    let settings = std::sync::Arc::new(crate::settings_store::Settings::default());
    settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
    let core = Core::new(String::new(), "t".into(), std::sync::Arc::new(crate::queue::Session::new(settings.clone()))).unwrap();
    core.download_queue(vec![crate::Song { id: "a".into(), ..Default::default() }]).unwrap();
    core.download_settle(vec![ItemKey::own("a")], vec![true]).unwrap();
    assert_eq!(core.analysis_offer_on_switch(Smooth, Dj), None, "the styles share one analysis");
    assert_eq!(core.analysis_offer_on_switch(Dj, Off), None);
    assert_eq!(core.analysis_offer_on_switch(Off, Smooth).map(|o| (o.songs, o.reason, o.heavy)), Some((1, AnalysisReason::TurnedOn, false)));
    assert_eq!(core.analysis_offer_at_start(), None, "AutoMix off: nothing to offer");
    let mut p = settings.current().unwrap();
    p.auto_mix = Smooth;
    settings.put(p);
    assert_eq!(core.analysis_offer_at_start().map(|o| o.reason), Some(AnalysisReason::Changed));
    assert_eq!(core.analysis_offer_at_start(), None, "once per version");
    crate::db::kv_put(&core.db.lock(), OFFERED_KEY, &(ANALYSIS_VERSION - 1).to_string()).unwrap();
    assert!(core.analysis_offer_at_start().is_some(), "a newer version offers again");
}

#[test]
fn a_wait_is_felt_in_minutes() {
    assert_eq!([0, 29, 31, 3_570, 4_790, 7_000].map(felt_minutes), [0, 0, 1, 60, 80, 115]);
}
