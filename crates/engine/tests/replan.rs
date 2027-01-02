//! Transition settings changed while playing apply at the next boundary, and a play right after a
//! change uses it: the engine over a core's queue, settings and planner of the test's own.
use nori_core::ItemKey;
use crate::common;

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::card::{Card, Pull};
use common::{Stepper, Virtual};
use nori_core::settings_store::{APPLY_AUDIO, REPLAN};
use nori_core::{Core, Song};
use nori_engine::core::{settings, Analyses, CoreApp, CoreLibrary, CoreQueue};
use nori_engine::{Body, ByteSource, Config, Engine, Event, MixSpan, Store};

/// `secs` of a quiet tone, a different pitch per seed.
fn tone(secs: usize, seed: u32) -> Vec<i16> {
    common::sine(44_100, 220.0 + seed as f64 * 30.0, secs as f64, 0.2 * 32767.0)
}

struct Net(HashMap<String, Arc<Vec<u8>>>);

impl ByteSource for Net {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        let id = url.split("&id=").nth(1).unwrap_or("").split('&').next().unwrap_or("");
        let file = self.0.get(id).cloned().ok_or("no such song")?;
        let len = file.len() as u64;
        let mut c = Cursor::new(file.as_ref().clone());
        c.set_position(from);
        Ok(Body { start: from, len: Some(len), reader: Box::new(c) })
    }
}

const SECS: usize = 40;

struct Rig {
    engine: common::Running,
    core: Arc<Core>,
    time: Stepper<Pull>,
    card: Card,
    /// The mixes out said by [`Event::Mixes`], in order.
    mix_outs: Arc<Mutex<Vec<Option<MixSpan>>>>,
    /// Each queued song's length in seconds.
    secs: Vec<usize>,
    _dir: nori_testdir::TempDir,
}

impl Rig {
    /// `ids` queued in order, [`SECS`] long each, AutoMix on, all from one album if `one_album`, else each
    /// from its own; not playing.
    fn new(name: &str, ids: &[&str], one_album: bool) -> Rig {
        let songs: Vec<(&str, usize)> = ids.iter().map(|id| (*id, SECS)).collect();
        Rig::of(name, &songs, one_album)
    }

    /// [`Rig::new`] of `songs`, each id with its length in seconds.
    fn of(name: &str, songs: &[(&str, usize)], one_album: bool) -> Rig {
        let ids: Vec<&str> = songs.iter().map(|s| s.0).collect();
        let secs: Vec<usize> = songs.iter().map(|s| s.1).collect();
        let dir = nori_testdir::TempDir::new(name);
        let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Dj);
        let prefs = core.session.settings.current().unwrap();
        let store = Store::open(dir.join("music"), 256 << 20).unwrap();
        let songs: Vec<Song> = ids
            .iter()
            .enumerate()
            .map(|(k, id)| Song {
                id: id.to_string(),
                title: id.to_string(),
                album_id: Some(if one_album { "al".into() } else { format!("al-{id}") }),
                track: k as u32 + 1,
                disc_number: 1,
                duration: secs[k] as u32,
                suffix: "wav".into(),
                ..Default::default()
            })
            .collect();
        let net = Arc::new(Net(ids.iter().enumerate().map(|(k, id)| (id.to_string(), Arc::new(common::wav(44_100, &tone(secs[k], k as u32))))).collect()));
        core.session.register(songs);
        // Played from the album's page.
        core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(0), false, Some(nori_core::PageOrigin::new(nori_core::OriginKind::Album, "al")));
        let analyses = Analyses::of(client.clone());
        let library = CoreLibrary { client, bytes: net, store: Some(store), analyses: analyses.clone() };
        let card = Card::new();
        let clock = Virtual::default();
        let mix_outs = Arc::new(Mutex::new(Vec::new()));
        let said = mix_outs.clone();
        let tell = move |e: Event| {
            if let Event::Mixes { out: m, .. } = e {
                said.lock().unwrap().push(m);
            }
        };
        let engine = common::Running(Engine::start_on(library, CoreApp::new(core.session.clone(), analyses), CoreQueue(core.session.clone()), Box::new(card.clone()), None, Config { memory_mb: 128, settings: settings(&prefs, Default::default()), ..Config::default() }, clock.clone(), tell));
        engine.queue_changed();
        Rig { engine, core, time: Stepper::new(clock, card.pull.clone()), card, mix_outs, secs, _dir: dir }
    }

    /// Stores the analysis of each of `ids`, queued in that order, as if measured before.
    fn measured(self, ids: &[&str]) -> Rig {
        for (k, id) in ids.iter().enumerate() {
            let mut a = nori_player::automix::analysis::Analyzer::new(44_100, self.secs[k] as u64 * 1000);
            a.feed_interleaved(&tone(self.secs[k], k as u32), 2, |v: i16| v as f32 / 32768.0);
            let id = ItemKey::own(*id);
            let measured = self.core.analysis_measure(&id, a).unwrap().expect("measured");
            // With the rhythm model in the build a plan waits for its word on both ends.
            self.core.analysis_read(&id, measured, &Default::default(), &Default::default()).unwrap().expect("stored");
        }
        self
    }

    fn until(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs(secs), || done(self))
    }

    /// Sets a setting by name and relays its effects to the engine, as the clients do.
    fn set(&self, name: &str, value: &str) {
        let effect = self.set_only(name, value);
        self.relay(effect);
    }

    /// Sets a setting by name without telling the engine; returns its effects.
    fn set_only(&self, name: &str, value: &str) -> u32 {
        let effect = self.core.session.settings.edit_by_name(name, value).unwrap_or_else(|| panic!("{name} is a setting")).effect;
        assert_ne!(effect & REPLAN, 0, "{name} asks for the transition to be planned again");
        effect
    }

    /// Relays a change's effects to the engine, as PlaybackService does.
    fn relay(&self, effect: u32) {
        if effect & APPLY_AUDIO != 0 {
            self.engine.set_settings(settings(&self.core.session.settings.current().unwrap(), Default::default()));
        }
        if effect & REPLAN != 0 {
            self.engine.replan();
        }
    }

    /// Whether a mix is heard before playback is 10 s into `index`.
    fn mixes_into(&self, index: usize) -> bool {
        let mut mixed = false;
        let came = self.until(SECS as u64 * 2, |r| {
            let s = r.engine.status();
            mixed |= s.mixing;
            s.index == Some(index) && s.position_ms > 10_000
        });
        assert!(came, "song {index} is heard: {:?}", self.engine.status());
        mixed
    }
}

#[test]
fn keep_albums_off() {
    let rig = Rig::new("replan-keep", &["a1", "a2", "a3"], true);
    rig.engine.play_at(0, 0);
    assert!(!rig.mixes_into(1), "kept gapless while the setting says so");
    // Early in the second song, before its ending is made.
    rig.set("crossfadeKeepAlbums", "false");
    assert!(rig.mixes_into(2), "mixed into the third song once the album is no longer kept gapless");
    let note = rig.core.session.planner.transition_note(&ItemKey::own("a2")).expect("a2's ending was planned");
    assert_ne!(note.kind, nori_player::types::TransitionKind::Gapless, "{note:?}");

    // Keep albums off remakes gapless ending.
    let rig = Rig::new("replan-late", &["d1", "d2"], true);
    rig.engine.play_at(0, 0);
    assert!(rig.until(20, |r| r.engine.status().index == Some(0) && r.engine.status().position_ms > 1_000));
    rig.engine.seek(SECS as i64 * 1000 - 15_000);
    // The ending is already made gapless.
    // Looked at: the status is otherwise as old as the last burst.
    assert!(rig.until(20, |r| {
        r.engine.look();
        r.engine.status().position_ms > SECS as i64 * 1000 - 13_000
    }), "{:?}", rig.engine.status());
    rig.set("crossfadeKeepAlbums", "false");
    assert!(rig.mixes_into(1), "the ending is made again as a mix");
}

#[test]
fn each_setting_change_is_planned_with() {
    let rig = Rig::new("replan-each", &["b1", "b2", "b3", "b4", "b5"], false);
    rig.set("autoMix", "OFF");
    rig.set("crossfadeSec", "6");
    rig.engine.play_at(0, 0);
    assert!(rig.until(20, |r| r.engine.status().index == Some(0) && r.engine.status().position_ms > 2_000));
    // Each early in a song: the plan out of it uses the new value.
    type Case = (&'static str, &'static str, fn(&nori_core::automix::planner::TransitionNote) -> bool);
    let cases: [Case; 3] = [
        ("crossfadeSec", "3", |n| n.duration_ms > 0 && n.duration_ms <= 3_000),
        ("crossfadeSec", "5", |n| n.duration_ms > 3_000 && n.duration_ms <= 5_000),
        ("autoMix", "DJ", |n| n.kind != nori_player::types::TransitionKind::Gapless),
    ];
    for (k, (name, value, ok)) in cases.into_iter().enumerate() {
        rig.set(name, value);
        let id = format!("b{}", k + 1);
        let _ = rig.mixes_into(k + 1);
        let note = rig.core.session.planner.transition_note(&ItemKey::own(id.as_str())).unwrap_or_else(|| panic!("{id}'s ending was planned"));
        assert!(ok(&note), "{name}={value}: {note:?}");
    }
}

#[test]
fn play_after_change_uses_it() {
    let rig = Rig::new("replan-play", &["c1", "c2"], false);
    rig.set("autoMix", "OFF");
    rig.set("crossfadeSec", "4");
    rig.engine.play_at(0, 0);
    assert!(rig.mixes_into(1), "the play right after the change mixes");
}

/// smoke.sh's AutoMix check: AutoMix switched on right before songs are played; the engine hears of
/// the setting only after the play.
#[test]
fn automix_on_before_play_mixes() {
    let rig = Rig::new("replan-smoke", &["e1", "e2", "e3"], false);
    let mut prefs = rig.core.session.settings.current().unwrap();
    prefs.auto_mix = nori_core::settings::AutoMixMode::Off;
    rig.core.session.settings.put(prefs.clone());
    rig.engine.set_settings(settings(&prefs, Default::default()));
    rig.engine.play_at(2, 0);
    assert!(rig.until(20, |r| r.engine.status().index == Some(2) && r.engine.status().position_ms > 2_000));
    let effect = rig.set_only("autoMix", "DJ");
    rig.engine.play_at(0, 0);
    rig.relay(effect);
    assert!(rig.until(20, |r| r.engine.status().index == Some(0) && r.engine.status().position_ms > 1_000));
    rig.engine.seek(SECS as i64 * 1000 - 15_000);
    assert!(rig.mixes_into(1), "the first song mixes into the second");
}

/// The status shows the mix planned out of the audible song through to its end, as the planner made it,
/// and says it as it comes, then under the next song where that mix ends; none for a gapless ending.
#[test]
fn the_status_shows_the_mixes() {
    for (one_album, mixes) in [(false, true), (true, false)] {
        let rig = Rig::new("replan-span", &["h1", "h2"], one_album).measured(&["h1", "h2"]);
        let solo = rig.core.session.mix_screen(0, Some(ItemKey::own("h1")), false, None).unwrap();
        assert!(solo.mix.is_none());
        assert_eq!(solo.waveform.len(), nori_player::types::TrackAnalysis::OVERVIEW_BINS);
        assert!(solo.waveform.contains(&255));
        rig.engine.play_at(0, SECS as i64 * 1000 - 20_000);
        let mut spans = Vec::new();
        let mut seen = [false; 2];
        let (mut into, mut mixed_in) = (Vec::new(), 0);
        assert!(rig.until(SECS as u64, |r| {
            let s = r.engine.status();
            if let Some((from, at)) = s.mix_clock() {
                let current = s.index.unwrap();
                if !seen[current] {
                    let song = ItemKey::own(["h1", "h2"][current]);
                    let screen = r.core.session.mix_screen(current as u32, Some(song.clone()), false, Some(from as u32)).unwrap();
                    assert_eq!(screen.song.id, song.id);
                    assert_eq!(Some(screen.seq), s.seq);
                    let view = screen.mix.unwrap();
                    assert_eq!((view.outgoing.song.id.as_str(), view.incoming.song.id.as_str()), ("h1", "h2"));
                    assert!(at >= view.start_ms && at <= view.start_ms + view.duration_ms as i64, "{at} during {s:?}");
                    for lane in [&view.outgoing, &view.incoming] {
                        assert!(lane.wave.iter().any(|&v| v > 0), "the measured sound reaches the view");
                        assert_eq!(lane.wave.len(), lane.volume.len());
                    }
                    seen[current] = true;
                }
            }
            if s.index == Some(0) {
                spans.push(s.mix_out);
                assert_eq!(s.mix_in_ms, None, "{s:?}");
            } else {
                assert_eq!(s.mix_in_ms.is_some(), mixes, "{s:?}");
                into.extend(s.mix_in_ms);
                mixed_in = s.position_ms;
            }
            s.index == Some(1) && !s.mixing
        }), "the second song comes: {:?}", rig.engine.status());
        let planned = rig.core.session.planner.transition_note(&ItemKey::own("h1")).expect("h1's ending was planned");
        let last = spans.last().copied().flatten();
        if mixes {
            assert_eq!(seen, [true, true], "the same pair through takeover");
            let measured = rig.core.session.planner.analysis(&ItemKey::own("h1")).unwrap();
            let tail = measured.tail.unwrap();
            assert_eq!(tail.waveform.len(), tail.levels.len() * nori_player::types::Edge::WAVE_PER_LEVEL);
            assert!(tail.waveform.iter().any(|&v| v != 0));
            let span = last.expect("the mix out shows until the song is gone");
            assert_eq!((span.start_ms, span.length_ms), (planned.start_ms, planned.duration_ms), "{spans:?}");
            assert_eq!(rig.mix_outs.lock().unwrap().first(), Some(&Some(span)), "said as it came");
            into.dedup();
            assert!(matches!(into[..], [end] if (end - mixed_in).abs() < 100), "one place, where the mix ends: {into:?}, over at {mixed_in}");
        } else {
            assert!(spans.iter().all(Option::is_none), "{spans:?}");
            assert!(rig.mix_outs.lock().unwrap().is_empty() && into.is_empty(), "nothing said");
        }
    }
}

/// A plugin that sits on every plan while `hangs`, on the test's clock.
struct Slow {
    clock: Virtual,
    hangs: Arc<std::sync::atomic::AtomicBool>,
    asked: Arc<std::sync::atomic::AtomicBool>,
}

impl nori_core::automix::mixing::Mixing for Slow {
    fn mixes(&self, _: &ItemKey, _: &ItemKey, _: bool) -> Option<bool> {
        self.asked.store(true, std::sync::atomic::Ordering::Relaxed);
        let hangs = self.hangs.clone();
        self.clock.hang_while(move || hangs.load(std::sync::atomic::Ordering::Relaxed), Duration::from_secs(60));
        None
    }

    fn plan(&self, _: &ItemKey, _: &ItemKey, _: Option<&nori_player::types::TrackAnalysis>, _: Option<&nori_player::types::TrackAnalysis>, _: &nori_player::types::TransitionPlan) -> Option<nori_core::automix::mixing::Proposal> {
        None
    }

    fn refine(&self, _: &ItemKey, _: &nori_player::types::TrackAnalysis) -> Option<nori_core::automix::mixing::Refined> {
        None
    }
}

/// A planner that never answers holds up no music: the next song follows gaplessly and the card never runs dry. One
/// that answers late still gets its mix.
#[test]
fn a_slow_planner_never_holds_up_the_music() {
    use std::sync::atomic::Ordering::Relaxed;
    for answers in [false, true] {
        let ids = ["s1", "s2"];
        let rig = Rig::new("replan-slow", &ids, false);
        let (hangs, asked) = (Arc::new(std::sync::atomic::AtomicBool::new(true)), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        rig.core.session.planner.set_mixing(Some(Arc::new(Slow { clock: rig.time.clock.clone(), hangs: hangs.clone(), asked: asked.clone() })));
        rig.set("autoMix", "OFF");
        rig.set("crossfadeSec", "6");
        rig.engine.play_at(0, 0);
        assert!(rig.until(20, |r| r.engine.status().position_ms > 10_000), "{:?}", rig.engine.status());
        assert!(asked.load(Relaxed) && rig.engine.status().mix_out.is_none(), "still at it");
        let release = |on: bool| if on { hangs.store(false, Relaxed) };
        release(answers);
        let mut mixed = false;
        assert!(rig.until(2 * SECS as u64, |r| {
            let s = r.engine.status();
            mixed |= s.mixing;
            s.index == Some(1) && s.position_ms > 20_000
        }), "{:?}", rig.engine.status());
        assert_eq!(mixed, answers, "a mix only where there was a plan");
        assert_eq!(rig.time.device.lock().dry, 0, "the card ran dry");
        release(true);
    }
}

#[test]
fn see_mix_follows_the_next_preview_between_two_live_pairs() {
    use nori_core::mix_view::MixPage;
    let songs = ["first", "middle", "last"];
    let rig = Rig::new("replan-follow", &songs, false).measured(&songs);
    rig.engine.play_at(0, 0);
    let screen = |selected| {
        let s = rig.engine.status();
        let from = s.mix_clock().map(|(i, _)| i as u32);
        let view = rig.core.session.mix_screen(s.index.unwrap() as u32, selected, s.mix_out.is_some(), from).unwrap();
        assert_eq!(Some(view.seq), s.seq);
        view
    };
    for (i, id) in songs[..2].iter().enumerate() {
        assert!(rig.until(SECS as u64, |r| {
            let s = r.engine.status();
            s.index == Some(i) && !s.mixing && s.mix_out.is_some()
        }));
        let preview = screen(Some(ItemKey::own(*id)));
        assert_eq!(preview.page, MixPage::Preview);
        let planned = preview.mix.unwrap();
        let waiting = screen(None);
        assert_eq!(waiting.page, MixPage::Preview);
        assert_eq!(waiting.mix.unwrap().to_seq, planned.to_seq, "the preview remains available");
        assert!(rig.until(SECS as u64, |r| r.engine.status().mixing));
        let live = screen(None);
        assert_eq!(live.page, MixPage::Live);
        let pair = live.mix.unwrap();
        assert_eq!((pair.from_seq, pair.to_seq), (planned.from_seq, planned.to_seq));
        assert!(rig.until(SECS as u64, |r| {
            let s = r.engine.status();
            s.index == Some(i + 1) && !s.mixing
        }));
        let after = screen(None);
        assert_eq!(after.page, if after.mix.is_some() { MixPage::Preview } else { MixPage::Analysis });
        assert_eq!(after.seq, pair.to_seq);
        assert!(after.analysis.is_some() && !after.waveform.is_empty());
    }
    assert!(screen(None).mix.is_none());
}

/// Planned again early in the song (a setting, an analysis landing, the queue changing) to the same
/// ending: the mix out stays shown.
#[test]
fn a_replan_keeps_the_mix_out() {
    let rig = Rig::new("replan-kept", &["k1", "k2"], false).measured(&["k1", "k2"]);
    rig.engine.play_at(0, 0);
    assert!(rig.until(SECS as u64, |r| r.engine.status().index == Some(0) && r.engine.status().mix_out.is_some()), "the mix out of k1 shows: {:?}", rig.engine.status());
    let shown = rig.engine.status().mix_out;
    rig.mix_outs.lock().unwrap().clear();
    rig.engine.replan();
    let mut spans = Vec::new();
    rig.until(8, |r| {
        r.engine.look();
        spans.push(r.engine.status().mix_out);
        false
    });
    let blank = spans.iter().filter(|s| **s != shown).count();
    assert_eq!(blank, 0, "{blank} of {} looks did not show {shown:?}", spans.len());
    assert!(rig.mix_outs.lock().unwrap().iter().all(|s| *s == shown), "{:?}", rig.mix_outs.lock().unwrap());
}

/// News of a measured song in the last second before a mix leaves it as it was made; earlier it is made again.
#[test]
fn a_mix_about_to_begin_is_not_made_again() {
    for (before_ms, again) in [(700, false), (4_000, true)] {
        let ids = ["n1", "n2"];
        let rig = Rig::new("replan-news", &ids, false);
        rig.set("autoMix", "OFF");
        rig.set("crossfadeSec", "6");
        rig.engine.play_at(0, SECS as i64 * 1000 - 25_000);
        assert!(rig.until(5, |r| r.engine.status().mix_out.is_some()), "{:?}", rig.engine.status());
        let made = rig.engine.status().mix_out.unwrap();
        assert!(rig.until(SECS as u64, |r| r.engine.status().position_ms >= made.start_ms - before_ms));
        // Planned again it would be a shorter one.
        rig.set_only("crossfadeSec", "3");
        rig.engine.measured();
        assert!(rig.until(SECS as u64, |r| r.engine.status().mixing), "{:?}", rig.engine.status());
        let heard = rig.engine.status().mix_out;
        assert_eq!(heard != Some(made), again, "{before_ms} ms before {made:?}: {heard:?}");
    }
}

/// Paused with a mix planned out of the song, another song chosen while paused shows no mix out: the
/// mark was the first song's.
#[test]
fn a_song_chosen_while_paused_shows_no_mix_out() {
    let rig = Rig::new("replan-parked", &["p1", "p2", "p3"], false).measured(&["p1", "p2", "p3"]);
    rig.engine.play_at(0, SECS as i64 * 1000 - 20_000);
    assert!(rig.until(SECS as u64, |r| r.engine.status().index == Some(0) && r.engine.status().mix_out.is_some()), "the mix out of p1 shows: {:?}", rig.engine.status());
    rig.engine.pause_now();
    assert!(rig.until(10, |r| r.engine.status().state == nori_engine::State::Paused), "{:?}", rig.engine.status());
    rig.engine.go_to(1, 0);
    assert!(rig.until(10, |r| r.engine.status().id == Some(ItemKey::own("p2"))), "p2 is chosen: {:?}", rig.engine.status());
    rig.time.run(Duration::from_millis(500));
    let s = rig.engine.status();
    assert_eq!((s.index, s.mix_out), (Some(1), None), "{s:?}");
    let mix_outs = rig.mix_outs.lock().unwrap().clone();
    assert_eq!(mix_outs.last(), Some(&None), "said as it went: {mix_outs:?}");
}

/// A queue handed over in the middle of a mix: the song mixed out of starts where its ending was, and the
/// rest of the transition plays by the plan it came with, although nothing here would mix.
#[test]
fn a_handed_mix_plays_on() {
    let rig = Rig::new("replan-handed", &["g1", "g2"], false);
    rig.set("autoMix", "OFF");
    let t = nori_player::automix::plan::plan(None, None, SECS as i64 * 1000, SECS as i64 * 1000, &Default::default());
    assert!(t.duration_ms >= 2_000, "a crossfade to hand over: {t:?}");
    rig.core.session.planner.handed(&ItemKey::own("g1"), &ItemKey::own("g2"), &t);
    rig.engine.play_at(0, t.out_start_ms + t.duration_ms / 2);
    let mut from_the_ending = false;
    assert!(rig.until(10, |r| {
        let s = r.engine.status();
        from_the_ending |= s.mixing && s.mix_from == Some(0);
        s.index == Some(1)
    }), "the second song comes: {:?}", rig.engine.status());
    assert!(from_the_ending, "the first song's ending mixed into it");
}


/// The mix out of a song as planned for it, as the status shows it.
fn planned_span(rig: &Rig, id: &str) -> Option<MixSpan> {
    let note = rig.core.session.planner.transition_note(&ItemKey::own(id))?;
    Some(MixSpan { start_ms: note.start_ms, length_ms: note.duration_ms })
}

/// A mix planned before its songs are analysed waits unshown (a fallback would play meanwhile) and shows
/// once they are, as planned with them, then stays until the song is gone; one planned with their analyses
/// shows at once.
#[test]
fn a_mix_out_shows_once_its_songs_are_analysed() {
    for analysed in [true, false] {
        let ids = ["w1", "w2"];
        let rig = Rig::new("replan-waits", &ids, false);
        let rig = if analysed { rig.measured(&ids) } else { rig };
        rig.engine.play_at(0, 0);
        let rig = if analysed {
            rig
        } else {
            let mut blank = true;
            rig.until(3, |r| {
                r.engine.look();
                blank &= r.engine.status().mix_out.is_none();
                false
            });
            assert!(blank, "nothing shows while the songs wait to be analysed");
            let rig = rig.measured(&ids);
            // As the measurer's news of a stored analysis asks.
            rig.engine.measured();
            rig
        };
        let (mut shown, mut first_at, mut went) = (Vec::new(), None, false);
        assert!(rig.until(SECS as u64 * 2, |r| {
            let s = r.engine.status();
            if s.index == Some(0) {
                match s.mix_out {
                    Some(m) if shown.last() != Some(&m) => {
                        shown.push(m);
                        first_at.get_or_insert(s.position_ms);
                    }
                    None if !shown.is_empty() => went = true,
                    _ => {}
                }
            }
            s.index == Some(1)
        }), "the second song comes: {:?}", rig.engine.status());
        assert_eq!(shown, [planned_span(&rig, "w1").expect("w1's ending was planned")], "one mix out, the one made");
        assert!(!went, "it stays while the song plays");
        assert!(first_at.unwrap() < 5_000, "shown {first_at:?} ms in");
    }
}

/// A fallback waits for analysis while it is a proposal. Once mixed into the output it shows
/// before the first mixed sample, even if neither analysis arrives.
#[test]
fn a_mix_heard_shows_even_when_made_without_the_analyses() {
    let rig = Rig::new("replan-fallback", &["f1", "f2"], false);
    rig.engine.play_at(0, SECS as i64 * 1000 - 20_000);
    let (mut shown, mut ahead, mut mixed) = (Vec::new(), false, false);
    assert!(rig.until(SECS as u64, |r| {
        let s = r.engine.status();
        if s.index == Some(0) {
            ahead |= s.mix_out.is_some_and(|m| s.position_ms < m.start_ms);
            if ahead || s.mixing {
                assert!(s.mix_out.is_some(), "{s:?}");
            }
            if s.mix_out.is_some() && !s.mixing {
                let view = r.core.session.mix_screen(0, None, true, None).unwrap().mix;
                assert!(view.is_some(), "See mix shows the ending the seek bar marks");
            }
            shown.extend(s.mix_out);
            mixed |= s.mixing;
        }
        s.index == Some(1) && s.position_ms > 2_000
    }), "the second song comes: {:?}", rig.engine.status());
    assert!(mixed, "the fallback mixes");
    assert!(ahead, "the fallback shows before it plays");
    shown.dedup();
    assert_eq!(shown, [planned_span(&rig, "f1").expect("f1's ending was planned")], "one mix out, the one heard");
}

/// The mark stays after the overlap. Seeking during or after the mix starts a fresh play without it.
#[test]
fn going_back_in_a_song_shows_no_mix_into_it() {
    for during in [true, false] {
        let rig = Rig::new("replan-back", &["n1", "n2"], false).measured(&["n1", "n2"]);
        rig.engine.play_at(0, SECS as i64 * 1000 - 20_000);
        assert!(rig.until(SECS as u64, |r| {
            let s = r.engine.status();
            s.index == Some(1) && s.mixing == during && (during || s.position_ms > 15_000)
        }), "into the second song: {:?}", rig.engine.status());
        assert!(rig.engine.status().mix_in_ms.is_some(), "during: {during}");
        rig.engine.seek(0);
        assert!(rig.until(5, |r| {
            let s = r.engine.status();
            s.pace > 0.0 && !s.mixing
        }), "it plays from its start: {:?}", rig.engine.status());
        rig.until(3, |r| {
            let s = r.engine.status();
            assert_eq!((s.index, s.mixing, s.mix_in_ms), (Some(1), false, None), "during: {during}");
            false
        });
        assert!(rig.engine.status().position_ms < 10_000, "{:?}", rig.engine.status());
    }
}

#[test]
fn the_mix_graph_seeks_into_the_overlap_then_the_next_song() {
    let ids = ["outgoing", "incoming"];
    let rig = Rig::new("replan-scrub", &ids, false).measured(&ids);
    rig.engine.play_at(0, 0);
    assert!(rig.until(10, |r| r.engine.status().mix_out.is_some()));
    let session = &rig.core.session;
    let view = session.mix_screen(0, None, true, None).unwrap().mix.unwrap();
    let scrub = |fraction| {
        let target = session.mix_seek(view.from_seq, view.to_seq, fraction).unwrap();
        rig.engine.go_to(target.index as usize, target.ms);
        target
    };
    let mid = scrub(0.375);
    assert_eq!(mid.index, 0);
    assert!(rig.until(5, |r| r.engine.status().mix_clock().is_some()), "{:?}", rig.engine.status());
    let (from, ms) = rig.engine.status().mix_clock().unwrap();
    assert_eq!(from, 0);
    assert!((ms - view.start_ms - i64::from(view.duration_ms) / 4).abs() < 500, "{ms} at {mid:?}");
    let after = scrub(0.875);
    assert_eq!(after.index, 1);
    rig.card.heard.lock().clear();
    assert!(rig.until(5, |r| r.card.secs() >= 2.0));
    assert_eq!(rig.engine.status().index, Some(1));
    assert!(!rig.engine.status().mixing);
    assert!((rig.card.last_second_hz() - 250.).abs() < 2.);
}

/// See mix opened before its song was measured gets the waveform without a seek or a change of song.
#[test]
fn see_mix_hears_of_a_waveform_that_comes_late() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Waker};
    struct Told(AtomicUsize);
    impl std::task::Wake for Told {
        fn wake(self: std::sync::Arc<Self>) { self.0.fetch_add(1, Ordering::Relaxed); }
    }
    let ids = ["late1", "late2"];
    let rig = Rig::new("replan-late", &ids, false);
    rig.engine.play_at(0, 0);
    assert!(rig.until(5, |r| r.engine.status().index == Some(0)));
    let screen = rig.core.session.mix_screen(0, None, false, None).unwrap();
    assert!(screen.waveform.is_empty());
    let told = std::sync::Arc::new(Told(AtomicUsize::new(0)));
    let waker = Waker::from(told.clone());
    // The desktop polls once and lets the wait go: the news still reaches it.
    let poll = |rig: &Rig, seq| std::future::Future::poll(std::pin::pin!(rig.core.session.mix_measured(seq)), &mut Context::from_waker(&waker));
    assert_eq!(poll(&rig, u64::MAX), Poll::Ready(false), "an entry no longer queued is not waited for");
    assert!(poll(&rig, screen.seq).is_pending());
    let rig = rig.measured(&ids);
    assert!(told.0.load(Ordering::Relaxed) > 0);
    assert_eq!(poll(&rig, screen.seq), Poll::Ready(true));
    assert!(!rig.core.session.mix_screen(0, None, false, None).unwrap().waveform.is_empty());
}

#[test]
fn seeking_a_paused_mix_leaves_the_live_view_and_plays_the_shown_entry() {
    use nori_core::mix_view::MixPage;
    let ids = ["outgoing", "incoming"];
    for index in [0, 1] {
        let rig = Rig::new("replan-paused-mix", &ids, false).measured(&ids);
        rig.engine.play_at(0, 20_000);
        assert!(rig.until(SECS as u64, |r| {
            let s = r.engine.status();
            s.index == Some(index) && s.mix_clock().is_some()
        }));
        rig.engine.release_now();
        assert!(rig.until(5, |r| r.engine.status().releases > 0));
        let paused = rig.engine.status();
        assert_eq!(paused.index, Some(index));
        assert!(paused.mix_clock().is_some());
        rig.engine.seek(3_000);
        assert!(rig.until(5, |r| r.engine.status().mix_clock().is_none()), "{:?}", rig.engine.status());
        let s = rig.engine.status();
        assert_eq!((s.index, s.seq, s.position_ms), (Some(index), paused.seq, 3_000));
        assert_eq!((s.mixing, s.mix_from, s.mix_position_ms, s.mix_in_ms), (false, None, 0, None));
        assert_eq!(s.mix_out, paused.mix_out);
        let from = s.mix_clock().map(|(i, _)| i as u32);
        let screen = rig.core.session.mix_screen(index as u32, None, s.mix_out.is_some(), from).unwrap();
        assert_eq!((Some(screen.seq), screen.page), (paused.seq, if index == 0 { MixPage::Preview } else { MixPage::Analysis }));

        rig.card.heard.lock().clear();
        rig.engine.play();
        assert!(rig.until(5, |r| r.card.secs() >= 2.0));
        assert_eq!(rig.engine.status().seq, paused.seq);
        let hz = rig.card.last_second_hz();
        assert!((hz - (220.0 + index as f64 * 30.0)).abs() < 2.0, "entry {index} played {hz} Hz");
    }
}

#[test]
fn the_entrance_survives_reopening_but_not_a_paused_seek() {
    let ids = ["m1", "m2", "m3"];
    let rig = Rig::new("replan-entrance", &ids, false).measured(&ids);
    rig.engine.play_at(0, 20_000);
    assert!(rig.until(SECS as u64, |r| {
        let s = r.engine.status();
        s.index == Some(1) && s.position_ms > 10_000 && !s.mixing && s.mix_out.is_some()
    }));
    let song = rig.engine.status();
    assert!(song.mix_in_ms.is_some());
    rig.engine.release_now();
    assert!(rig.until(5, |r| r.engine.status().releases > 0));
    rig.engine.play();
    assert!(rig.until(5, |r| r.engine.status().position_ms > song.position_ms + 500));
    assert_eq!(rig.engine.status().mix_in_ms, song.mix_in_ms);
    rig.engine.pause_now();
    assert!(rig.until(5, |r| r.engine.status().state == nori_engine::State::Paused));
    rig.engine.seek(0);
    assert!(rig.until(5, |r| r.engine.status().position_ms == 0 && r.engine.status().mix_in_ms.is_none()));
    assert_eq!(rig.engine.status().mix_out, song.mix_out);
}

/// A pending skip clears the old mix out. During the fade the status can describe the old song again.
/// Once the status shows the new song, any mix out belongs to that song.
#[test]
fn a_skip_shows_only_the_new_songs_mix_out() {
    let songs = [("j1", SECS), ("j2", SECS + 15), ("j3", SECS)];
    let ids = songs.map(|s| s.0);
    let rig = Rig::of("replan-skip", &songs, false).measured(&ids);
    rig.engine.play_at(0, 0);
    assert!(rig.until(SECS as u64, |r| r.engine.status().index == Some(0) && r.engine.status().mix_out.is_some()), "the mix out of j1 shows: {:?}", rig.engine.status());
    let old_span = rig.engine.status().mix_out;
    rig.engine.skip_to(1, 0);
    let pressed = rig.engine.status();
    if pressed.switching {
        assert_eq!((pressed.index, pressed.mix_out), (Some(0), old_span), "the fade still shows j1");
    } else {
        assert_eq!((pressed.index, pressed.mix_out), (Some(1), None), "the pending press clears the old mix");
    }
    rig.time.clock.settle();
    let fading = rig.engine.status();
    assert!(fading.switching, "the worker starts the fade before the clock moves");
    assert_eq!((fading.index, fading.mix_out), (Some(0), old_span), "j1's span stays with j1");
    let mut spans = Vec::new();
    assert!(rig.until(SECS as u64, |r| {
        r.engine.look();
        let s = r.engine.status();
        if s.index == Some(1) {
            spans.push(s.mix_out);
        }
        s.mix_out.is_some() && s.index == Some(1)
    }), "the mix out of j2 shows: {:?}", rig.engine.status());
    let own = planned_span(&rig, "j2");
    assert_ne!(own, planned_span(&rig, "j1"), "the songs' mixes differ, so a wrong one shows");
    assert_eq!(spans, [own], "the preanalyzed mix is ready with j2");
    assert_eq!(rig.mix_outs.lock().unwrap().last(), Some(&own), "said as it came");
}
