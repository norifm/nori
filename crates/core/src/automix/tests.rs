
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
    use nori_player::gain::{GainMode, GainPrefs};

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
    let prefs = GainPrefs { mode: GainMode::Auto, target_lufs: -18.0 };
    let gain = || core.session.queue_gain(None, Some(id.clone()), None, &prefs, false, false);
    register(ms);
    let fallback = gain();
    assert!(missing());
    assert!(core.loudness_finish_whole(&id, light(), ms).unwrap());
    let alone = core.session.loudness(&id).expect("leveled by it");
    assert!(!missing());
    assert_eq!(core.analysis_missing(vec![id.clone()]).unwrap(), std::slice::from_ref(&id), "all else is still to be measured");
    register(ms * 2);
    assert!(missing(), "of a recording of another length");
    assert_eq!(core.session.loudness(&id), None);
    assert_eq!(gain(), fallback, "do not level the replacement with the old recording");
    assert!(!core.loudness_finish_whole(&id, light(), ms * 2).unwrap(), "nor is part of a song stored");
    register(ms);

    let whole = core.analysis_finish_whole(&id, hear(AnalysisStream::new(song.rate, 2, 0)), ms).unwrap().unwrap();
    assert_eq!(core.session.loudness(&id), Some(alone), "to the bit");
    assert!(!missing());
    // A replacement measured only for leveling must not mask the original when it returns.
    register(ms * 2);
    put_loudness(&core.db.lock(), &id.id, ms * 2, -40.0).unwrap();
    assert_ne!(core.session.loudness(&id).unwrap(), alone);
    assert_ne!(gain(), fallback);
    register(ms);
    assert!(!missing());
    assert_eq!(core.session.loudness(&id), Some(alone));
    core.analysis_store(TrackAnalysis { analysis_version: 38, ..whole.track }).unwrap();
    assert!(missing(), "an analysis from before an update");
    assert_eq!(core.session.loudness(&id), None);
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
    use crate::settings::AutoMixMode::{Dj, Off};
    let dir = nori_testdir::TempDir::new("analysis-offer");
    let settings = std::sync::Arc::new(crate::settings_store::Settings::default());
    settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
    let core = Core::new(String::new(), "t".into(), std::sync::Arc::new(crate::queue::Session::new(settings.clone()))).unwrap();
    core.download_queue(vec![crate::Song { id: "a".into(), ..Default::default() }]).unwrap();
    core.download_settle(vec![ItemKey::own("a")], vec![true]).unwrap();
    assert_eq!(core.analysis_offer_on_switch(Dj, Dj), None, "already enabled");
    assert_eq!(core.analysis_offer_on_switch(Dj, Off), None);
    assert_eq!(core.analysis_offer_on_switch(Off, Dj).map(|o| (o.songs, o.reason, o.heavy)), Some((1, AnalysisReason::TurnedOn, false)));
    assert_eq!(core.analysis_offer_at_start(), None, "AutoMix off: nothing to offer");
    let mut p = settings.current().unwrap();
    p.auto_mix = Dj;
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

/// The DJ's order of a shuffled queue, asked for as the clients ask (`Session::arrange`), and the songs the user placed.
mod order {
    use std::sync::Arc;
    use std::time::Duration;

    use nori_player::playlist::Hand;

    use super::*;
    use crate::queue::Session;
    use crate::settings::AutoMixMode;

    /// How many songs after the current one a saved or handed queue keeps for sure (nori-queue `flow::AHEAD`, less one).
    const KEPT: usize = 9;

    /// The app started over the database at `path`, with AutoMix `mode`.
    fn app(dir: &nori_testdir::TempDir, path: String, mode: AutoMixMode) -> Arc<Core> {
        let settings = Arc::new(crate::settings_store::Settings::default());
        settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        settings.put(crate::settings::StoredPrefs { auto_mix: mode, ..settings.current().unwrap() });
        Core::new(path, "t".into(), Arc::new(Session::new(settings))).unwrap()
    }

    /// `core` knows `count` songs of each of two tempos, which never mix with each other.
    fn know(core: &Core, count: usize) {
        for i in 0..count {
            for (kind, bpm) in [("f", 120.0), ("s", 90.0)] {
                let id = format!("{kind}{i}");
                core.session.register(vec![crate::Song { id: id.clone(), duration: 200, ..Default::default() }]);
                core.analysis_store(TrackAnalysis {
                    song_id: id, analysis_version: ANALYSIS_VERSION, duration_ms: 200_000, silence_end_ms: 200_000,
                    bpm, bpm_confidence: 0.9, stability: 0.95, beats_per_bar: 4, lufs: -10.0, ..Default::default()
                }).unwrap();
            }
        }
    }

    /// A session with AutoMix `mode` that knows ten songs of each tempo.
    fn session(mode: AutoMixMode) -> (nori_testdir::TempDir, Arc<Core>) {
        let dir = nori_testdir::TempDir::new("dj-order");
        let core = app(&dir, String::new(), mode);
        know(&core, 10);
        (dir, core)
    }

    /// Forty entries, the tempos in turn and each song twice.
    fn songs() -> Vec<ItemKey> {
        (0..20).flat_map(|i| ["f", "s"].map(|kind| ItemKey::own(format!("{kind}{}", i % 10)))).collect()
    }

    fn shuffle(s: &Session) {
        s.set_shuffled(songs(), (0..40).collect(), None, None);
    }

    /// The entries from the one playing on, in play order.
    fn entries(s: &Session) -> Vec<u64> {
        s.playlist(|p| p.upcoming().map(|i| p.seqs()[i]).collect())
    }

    /// The list index of the entry `turn` places after the one playing.
    fn at(s: &Session, turn: usize) -> u32 {
        s.playlist(|p| p.upcoming().nth(turn).unwrap() as u32)
    }

    fn drag(s: &Session, from: usize, to: usize) {
        let (from, to) = (at(s, from), at(s, to));
        s.move_range(from, from + 1, to);
    }

    /// Plays on `count` songs, each arranging what it may.
    fn play_on(s: &Session, count: usize) {
        for _ in 0..count {
            s.moved_to(at(s, 1) as i32);
            s.arrange();
        }
    }

    /// Runs `edit` once an arrangement asked for before it is being planned, and lets that one end. Whether it moved songs.
    fn while_arranging(core: &Core, edit: impl FnOnce(&Session)) -> bool {
        let held = core.db.lock();
        std::thread::scope(|threads| {
            // Planning waits for the database.
            let held = held;
            let (tell, told) = std::sync::mpsc::channel();
            for _ in 0..2 {
                let tell = tell.clone();
                threads.spawn(move || tell.send(core.session.arrange()));
            }
            // One of two plans. The other returns once that has its snapshot of the queue.
            assert_eq!(told.recv_timeout(Duration::from_secs(10)), Ok(false));
            edit(&core.session);
            drop(held);
            told.recv_timeout(Duration::from_secs(60)).unwrap()
        })
    }

    /// An edit during the planning, how far the user's order reaches after it, and whether songs after that are arranged.
    type Edit = (&'static str, fn(&Session), usize, bool);

    #[test]
    fn an_arrangement_asked_for_before_an_edit_leaves_the_edit() {
        let edits: [Edit; 6] = [
            ("dragged nearer", |s| drag(s, 25, 3), 3, true),
            ("dragged far ahead", |s| drag(s, 1, 25), 25, false),
            // Another copy of the song playing.
            ("added to play next", |s| _ = s.take(at(s, 1), vec![ItemKey::own("f0")], vec![Hand::Next]), 1, true),
            ("removed and put back", |s| {
                drag(s, 1, 13);
                let gone = at(s, 13);
                s.remove(gone, gone + 1);
                s.restore_all();
            }, 13, false),
            ("skipped, then dragged", |s| {
                s.moved_to(at(s, 1) as i32);
                drag(s, 20, 2);
            }, 2, true),
            ("shuffle off", |s| _ = s.shuffle(false), 39, false),
        ];
        for (what, edit, to, arranges) in edits {
            let (_dir, core) = session(AutoMixMode::Dj);
            let s = &core.session;
            shuffle(s);
            let mut put = Vec::new();
            let moved = while_arranging(&core, |s| {
                edit(s);
                put = entries(s);
            });
            assert_eq!(moved, arranges, "{what}");
            let now = entries(s);
            assert_eq!(now[..=to], put[..=to], "{what}");
            let sorted = |mut v: Vec<u64>| { v.sort_unstable(); v };
            assert_eq!(sorted(now), sorted(put.clone()), "{what}: every entry once");
            let played = to.min(5);
            play_on(s, played);
            assert_eq!(entries(s)[..=to - played], put[played..=to], "{what}, played on");
        }
    }

    #[test]
    fn a_long_jump_and_back_keeps_the_songs_the_user_placed() {
        // Back before the songs there are arranged, while they are, and after.
        for back in ["before", "during", "after"] {
            let (_dir, core) = session(AutoMixMode::Dj);
            let s = &core.session;
            shuffle(s);
            s.arrange();
            let first = at(s, 0) as i32;
            drag(s, 1, 13);
            drag(s, 25, 17);
            let put = entries(s);
            s.moved_to(at(s, 22) as i32);
            match back {
                "before" => {}
                "during" => _ = while_arranging(&core, |s| s.moved_to(first)),
                _ => assert!(s.arrange()),
            }
            s.moved_to(first);
            s.arrange();
            assert_eq!(entries(s)[..=17], put[..=17], "back {back}");
            play_on(s, 10);
            assert_eq!(entries(s)[..=7], put[10..=17], "back {back}, played on");
        }
    }

    /// A queue comes from another device in the order the user left it there, whatever was shuffled here before.
    #[test]
    fn a_handed_queue_keeps_its_next_songs() {
        let (_dir, core) = session(AutoMixMode::Off);
        let s = &core.session;
        shuffle(s);
        let settings = &s.settings;
        settings.put(crate::settings::StoredPrefs { auto_mix: AutoMixMode::Dj, ..settings.current().unwrap() });
        s.handed(songs(), 0, Some((0..40).rev().map(|i| (i + 1) % 40).collect()), true, 0, None);
        let put = entries(s);
        assert_eq!(put.len(), 40);
        assert!(s.arrange(), "the songs after those are arranged");
        assert_eq!(entries(s)[..=KEPT], put[..=KEPT]);
    }

    /// A remote or a media controller may turn on what is on already.
    #[test]
    fn shuffle_turned_on_again_leaves_the_order() {
        let (_dir, core) = session(AutoMixMode::Dj);
        let s = &core.session;
        shuffle(s);
        s.arrange();
        drag(s, 11, 3);
        let put = entries(s);
        s.shuffle(true);
        s.arrange();
        assert_eq!(entries(s), put);
    }

    /// Adding a song by hand takes out the queue's own copy of it, which may be the last one the user placed.
    #[test]
    fn a_copy_replaced_by_hand_leaves_the_others() {
        let (_dir, core) = session(AutoMixMode::Dj);
        let s = &core.session;
        shuffle(s);
        s.mark((0..40).map(|i| if i == 1 { Hand::Auto } else { Hand::No }).collect());
        s.arrange();
        let own = s.playlist(|p| p.upcoming().position(|i| i == 1).unwrap());
        drag(s, own, 20);
        drag(s, 2, 16);
        let placed = entries(s)[16];
        let (again, hands) = (vec![ItemKey::own("s0")], vec![Hand::Next]);
        assert_eq!(s.drop_auto(again.clone(), hands.clone()), [1]);
        s.take(at(s, 1), again, hands);
        let put = entries(s);
        assert_eq!(put[17], placed);
        s.arrange();
        play_on(s, 8);
        assert_eq!(entries(s)[..=9], put[8..=17]);
    }

    /// How a queue comes to be played by another session: the app starts again, or another device takes it.
    #[derive(Clone, Copy, Debug)]
    enum Goes {
        Restarted,
        Handed,
    }
    use Goes::{Handed, Restarted};

    /// Devices whose songs are in files, for queues that go from one session to the next.
    struct Devices {
        dir: nori_testdir::TempDir,
        count: usize,
    }

    /// Songs of each tempo in a queue that goes on elsewhere, each in it twice.
    const EACH: usize = 13;

    impl Devices {
        fn new() -> (Devices, Arc<Core>) {
            let mut devices = Devices { dir: nori_testdir::TempDir::new("dj-order-goes"), count: 0 };
            let core = devices.another();
            (devices, core)
        }

        fn path(&self) -> String {
            self.dir.join(format!("nori-{}.db", self.count)).to_string_lossy().into()
        }

        fn another(&mut self) -> Arc<Core> {
            self.count += 1;
            let core = app(&self.dir, self.path(), AutoMixMode::Dj);
            know(&core, EACH);
            core
        }

        /// The queue of `core`, the device used last, as it plays on.
        fn goes(&mut self, core: Arc<Core>, how: Goes) -> Arc<Core> {
            match how {
                Restarted => {
                    core.playlist_save(1_000).unwrap();
                    drop(core);
                    let core = app(&self.dir, self.path(), AutoMixMode::Dj);
                    restore(&core);
                    core
                }
                Handed => {
                    let there = self.another();
                    take_over(&core.session, &there.session, |_| {});
                    there
                }
            }
        }
    }

    /// The saved queue set again, as the clients do at a start.
    fn restore(core: &Core) {
        let (q, s) = (core.load_queue().unwrap(), &core.session);
        let ids = q.songs.iter().map(crate::Keyed::key).collect();
        match q.order {
            Some(order) => s.set_shuffled(ids, order, Some(q.index), q.origin),
            None => s.set(ids, Some(q.index), false, q.origin),
        };
        s.mark(crate::playlist::queue_saved_hands(q.songs.len() as u32, q.queued, q.auto));
    }

    /// `there` takes the queue of `here`, whose marks went over as text and were changed by `change`.
    fn take_over(here: &Session, there: &Session, change: impl FnOnce(&mut serde_json::Value)) {
        let mut sent = serde_json::to_value(here.marks()).unwrap();
        change(&mut sent);
        let (ids, index, order) = here.playlist(|p| (p.ids().to_vec(), p.current().unwrap() as u32, p.shuffle_order().map(|o| o.iter().map(|&i| i as u32).collect())));
        there.handed(ids, index, order, true, 0, Some(serde_json::from_value(sent).unwrap()));
    }

    /// The list indexes from the one playing on, in play order: entries have new sequences in another session.
    fn turns(s: &Session) -> Vec<usize> {
        s.playlist(|p| p.upcoming().collect())
    }

    /// Fifty-two entries, the tempos in turn and each song twice, shuffled and arranged.
    fn long(s: &Session) {
        let songs = (0..2 * EACH).flat_map(|i| ["f", "s"].map(|kind| ItemKey::own(format!("{kind}{}", i % EACH)))).collect();
        s.set_shuffled(songs, (0..4 * EACH as u32).collect(), None, None);
        assert!(s.arrange());
    }

    /// Plays on until the song at `to` is among the next, and says that all up to there stayed as `put` and songs after
    /// that were arranged.
    fn stays_up_to(s: &Session, put: &[usize], to: usize, what: &str) {
        s.arrange();
        assert_eq!(turns(s)[..=to], put[..=to], "{what}");
        let played = to - 3;
        play_on(s, played);
        let now = turns(s);
        assert_eq!(now[..=3], put[played..=to], "{what}, played on");
        // Songs after it that follow well already stay until the others are in reach.
        let arranged = (played..put.len() - 4).any(|at| {
            let moved = turns(s) != put[at..];
            play_on(s, 1);
            moved
        });
        assert!(arranged, "{what}: the songs after are arranged");
    }

    #[test]
    fn a_queue_that_goes_on_elsewhere_keeps_the_songs_dragged_far() {
        for ways in [&[Restarted][..], &[Handed], &[Restarted, Handed, Restarted]] {
            for to in [10, 25, 40] {
                // Put off, and brought nearer.
                for from in [2, 45] {
                    let (mut devices, mut core) = Devices::new();
                    long(&core.session);
                    drag(&core.session, from, to);
                    let put = turns(&core.session);
                    for &way in ways {
                        core = devices.goes(core, way);
                    }
                    assert_eq!(turns(&core.session), put);
                    stays_up_to(&core.session, &put, to, &format!("{ways:?}, {from} to {to}"));
                }
            }
        }
    }

    /// The user goes on editing between one start and the next, up to taking out the song put farthest.
    #[test]
    fn edits_between_restarts_all_stay() {
        let (mut devices, mut core) = Devices::new();
        long(&core.session);
        drag(&core.session, 30, 40);
        core = devices.goes(core, Restarted);
        // Nearer than what is settled already, both ways, the same song twice.
        for (from, to) in [(3, 12), (20, 5), (12, 28), (28, 33)] {
            drag(&core.session, from, to);
        }
        core = devices.goes(core, Restarted);
        let last = at(&core.session, 40);
        core.session.remove(last, last + 1);
        // One added by hand plays next and moves the others back.
        core.session.take(at(&core.session, 0), vec![ItemKey::own("f0")], vec![Hand::Next]);
        let put = turns(&core.session);
        core = devices.goes(core, Handed);
        assert_eq!(turns(&core.session), put);
        stays_up_to(&core.session, &put, 40, "edited");
    }

    /// Going back in a queue started again finds the songs there as they were put.
    #[test]
    fn a_restart_far_on_keeps_the_songs_between_for_going_back() {
        let (mut devices, mut core) = Devices::new();
        long(&core.session);
        let first = at(&core.session, 0) as i32;
        drag(&core.session, 2, 25);
        let put = turns(&core.session);
        core.session.moved_to(at(&core.session, 20) as i32);
        core = devices.goes(core, Restarted);
        core.session.moved_to(first);
        core.session.arrange();
        assert_eq!(turns(&core.session)[..=25], put[..=25]);
    }

    /// A queue saved or sent by an older nori, or damaged, comes whole and keeps its next nine songs, no more.
    #[test]
    fn a_queue_that_does_not_say_how_far_keeps_the_next_songs() {
        use serde_json::json;
        for how in [Restarted, Handed] {
            for arranged in [None, Some(json!(null)), Some(json!("x")), Some(json!(-1)), Some(json!(999))] {
                let (mut devices, core) = Devices::new();
                long(&core.session);
                core.session.mark((0..4 * EACH).map(|i| if i == 51 { Hand::Last } else { Hand::No }).collect());
                drag(&core.session, 2, 25);
                let put = turns(&core.session);
                let change = |v: &mut serde_json::Value| {
                    let v = v.as_object_mut().unwrap();
                    assert!(v.remove("arranged").is_some_and(|a| a.is_u64()));
                    if let Some(a) = &arranged {
                        v.insert("arranged".into(), a.clone());
                    }
                };
                let there = match how {
                    Restarted => {
                        core.playlist_save(0).unwrap();
                        let mut saved = crate::db::kv_read(&core.db.lock(), "queue").unwrap().unwrap();
                        change(&mut saved);
                        crate::db::kv_store(&core.db.lock(), "queue", &saved).unwrap();
                        drop(core);
                        let there = app(&devices.dir, devices.path(), AutoMixMode::Dj);
                        restore(&there);
                        there
                    }
                    Handed => {
                        let there = devices.another();
                        take_over(&core.session, &there.session, change);
                        there
                    }
                };
                let s = &there.session;
                assert_eq!((turns(s), s.marks().queued), (put.clone(), vec![51]), "{how:?} {arranged:?}");
                s.arrange();
                assert_eq!(turns(s)[..=KEPT], put[..=KEPT], "{how:?} {arranged:?}");
                play_on(s, 20);
                assert_ne!(turns(s)[..=5], put[20..=25], "{how:?} {arranged:?}: those after are arranged");
            }
        }
    }

    /// The song farthest on may be one that is not saved.
    #[test]
    fn a_station_put_last_leaves_the_songs_before_it() {
        let (_devices, core) = Devices::new();
        let s = &core.session;
        s.register(vec![crate::Song { id: "radio:1".into(), ..Default::default() }]);
        long(s);
        s.take(0, vec![ItemKey::own("radio:1")], vec![Hand::No]);
        drag(s, 2, 25);
        let station = s.playlist(|p| p.upcoming().position(|i| i == 0).unwrap());
        drag(s, station, 26);
        assert_eq!(s.marks().arranged, Some(0));
        // The station is list index 0.
        let put: Vec<usize> = turns(s).into_iter().filter(|&i| i > 0).map(|i| i - 1).collect();
        core.playlist_save(0).unwrap();
        assert_eq!(core.load_queue().unwrap().arranged, Some(put[25] as u32));
        restore(&core);
        assert_eq!(turns(s), put);
        stays_up_to(s, &put, 25, "without the station");
    }

    /// Only the order it was said of is settled.
    #[test]
    fn another_order_is_not_settled() {
        let (_devices, core) = Devices::new();
        let s = &core.session;
        let order: Vec<u32> = (0..4 * EACH as u32).collect();
        let set = |order: &[u32], start| {
            let ids = (0..2 * EACH).flat_map(|i| ["f", "s"].map(|kind| ItemKey::own(format!("{kind}{}", i % EACH)))).collect();
            s.set_shuffled(ids, order.to_vec(), start, None);
        };
        // As shuffled, with nothing arranged or moved, a queue says nothing and is written as before.
        set(&order, None);
        assert_eq!(s.marks().arranged, None);
        assert_eq!(serde_json::to_string(&s.marks()).unwrap(), "{}");
        core.playlist_save(0).unwrap();
        let saved: serde_json::Value = crate::db::kv_read(&core.db.lock(), "queue").unwrap().unwrap();
        assert!(saved.get("arranged").is_none());

        // Shuffled again.
        drag(s, 2, 25);
        assert!(s.marks().arranged.is_some());
        s.shuffle(false);
        assert_eq!(s.marks().arranged, None);
        s.shuffle(true);
        assert_eq!(s.marks().arranged, None);

        // Read, and then another queue was set, or this one was already.
        drag(s, 2, 25);
        core.playlist_save(0).unwrap();
        let q = core.load_queue().unwrap();
        let (saved, last) = (q.order.unwrap(), q.arranged);
        assert!(last.is_some());
        let mut other = saved.clone();
        other.swap(1, 2);
        set(&other, Some(q.index));
        assert_eq!(s.marks().arranged, None);
        set(&saved, Some(q.index));
        assert_eq!(s.marks().arranged, None);
        core.load_queue().unwrap();
        set(&saved, Some(q.index));
        assert_eq!(s.marks().arranged, last);

        // Handed over with an order that does not fit, with none, or in list order.
        let marks = crate::QueueMarks { arranged: last, ..Default::default() };
        let hand = |order: Option<Vec<u32>>, shuffle| {
            let ids = s.playlist(|p| p.ids().to_vec());
            s.handed(ids, 0, order, shuffle, 0, Some(marks.clone()));
            s.marks().arranged
        };
        assert_eq!(hand(Some(saved.clone()), true), last);
        for (order, shuffle) in [(Some(saved[1..].to_vec()), true), (Some(vec![0; saved.len()]), true), (None, true), (None, false), (Some(saved), false)] {
            assert_eq!(hand(order, shuffle), None);
        }
    }
}
