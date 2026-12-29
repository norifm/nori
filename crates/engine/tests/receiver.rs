//! Server-owned playback on the same virtual clock and recording card as local songs.

use super::*;
use bytes::Bytes;
use nori_engine::receiver::{Control, Input};
use nori_player::focus::Focus;
use std::sync::mpsc::{channel, Receiver};

fn setup() -> (Rig, Input, Receiver<Control>) {
    setup_with(Extra::default())
}

fn setup_with(extra: Extra) -> (Rig, Input, Receiver<Control>) {
    let rig = Rig::build(files(&[("same", &[]), ("same", &[])]), sim::App::new(), Settings::default(), extra);
    let (tx, rx) = channel();
    let input = rig.engine.attach_receiver(move |c| { let _ = tx.send(c); });
    input.state(State::Playing, Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0])), 0, true);
    rig.time.clock.settle();
    (rig, input, rx)
}

fn packet(sample: i16, frames: usize) -> Bytes {
    let mut packet = vec![0; 9];
    packet.extend(sample.to_le_bytes().into_iter().cycle().take(frames * 4));
    packet.into()
}

#[test]
fn timestamps_preserve_gaps_overlaps_and_restart_after_draining() {
    let (rig, input, _) = setup();
    assert!(input.pcm(20_000, packet(3000, 768), 9));
    assert!(input.pcm(52_000, packet(6000, 768), 9));
    assert!(input.pcm(52_000, packet(9000, 768), 9)); // duplicate
    assert!(input.pcm(60_000, packet(8000, 768), 9)); // half overlaps
    rig.run(19);
    assert!(rig.heard.lock().is_empty());
    assert!(rig.engine.status().buffering);
    rig.run(12);
    assert!(rig.engine.status().on_cpu());
    rig.run(60);
    assert_eq!(*rig.heard.lock(), [vec![3000; 1536], vec![0; 1536], vec![6000; 1536], vec![8000; 768]].concat());
    assert!(rig.engine.status().buffering);
    assert!(!rig.card.lock().playing);
    assert!(input.pcm(120_000, packet(4000, 768), 9));
    rig.run(28);
    assert_eq!(rig.heard.lock().len(), 5376);
    rig.run(30);
    assert_eq!(rig.heard.lock()[5376..], [4000; 1536]);
    assert!(rig.server.requests.lock().is_empty());
}

#[test]
fn controls_use_server_entries_and_wait_for_seek_acknowledgment() {
    let (rig, input, controls) = setup();
    input.pcm(0, packet(3000, 4800), 9);
    rig.run(20);
    assert!(!rig.heard.lock().is_empty());
    rig.engine.seek(5_000);
    input.pcm(30_000, packet(6000, 768), 9);
    rig.run(40);
    assert_eq!(controls.try_recv(), Ok(Control::Seek(5_000)));
    assert!(rig.heard.lock().len() < 2400);
    assert!(rig.heard.lock().iter().all(|&s| s == 3000));
    input.clear();
    input.state(State::Playing, Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0])), 5_000, false);
    input.pcm(70_000, packet(5000, 1536), 9);
    rig.run(24);
    let status = rig.engine.status();
    assert_eq!((status.position_ms, status.pace), (5_000, 1.0));
    assert_eq!(rig.heard.lock().last(), Some(&5000));
    assert_eq!(rig.opened.load(Ordering::Relaxed), 1);
    assert_eq!(rig.shut.load(Ordering::Relaxed), 0);
    rig.engine.next();
    rig.engine.previous();
    rig.engine.toggle();
    rig.engine.pause();
    rig.engine.play();
    let jumps = rig.engine.play_at(1, 200);
    let seq = rig.queue.lock().seqs()[1];
    input.state(State::Playing, Some((1, ItemKey::own("same"), seq)), 200, false);
    rig.run(10);
    assert_eq!(controls.try_iter().collect::<Vec<_>>(), [Control::Next, Control::Previous, Control::Toggle, Control::Pause, Control::Play, Control::PlayAt(1, 200)]);
    assert_eq!(rig.engine.status().seq, Some(seq));
    assert!(rig.events.lock().contains(&Event::Song { index: 1, id: ItemKey::own("same"), seq: Some(seq), jumps }));
    assert!(rig.server.requests.lock().is_empty());
}

#[test]
fn focus_and_cast_do_not_replay_stale_packets_or_open_local_songs() {
    let (rig, input, controls) = setup();
    input.pcm(0, packet(1000, 4800), 9);
    rig.run(15);
    rig.engine.focus(Focus::LostTransient);
    input.end();
    input.state(State::Paused, None, 0, false);
    input.clear();
    input.pcm(20_000, packet(2000, 768), 9);
    rig.run(25);
    rig.engine.focus(Focus::Gained);
    rig.time.clock.settle();
    input.state(State::Playing, Some((0, ItemKey::own("same"), 1)), 40, false);
    input.pcm(50_000, packet(3000, 768), 9);
    rig.run(30);
    assert_eq!(controls.try_iter().collect::<Vec<_>>(), [Control::Pause, Control::Play]);
    assert_eq!(rig.heard.lock().last(), Some(&3000));
    rig.engine.play_elsewhere(Some(true), Some(910));
    input.pcm(80_000, packet(4000, 768), 9);
    rig.engine.pause();
    rig.run(25);
    assert_eq!(rig.engine.status().state, State::Paused);
    assert!(controls.try_recv().is_err());
    rig.engine.come_back();
    rig.time.clock.settle();
    input.pcm(110_000, packet(5000, 768), 9);
    rig.run(40);
    assert_eq!(rig.heard.lock().last(), Some(&5000));
    assert!(!rig.heard.lock().iter().any(|&s| matches!(s, 2000 | 4000)));
    assert!(rig.server.requests.lock().is_empty());
}

#[test]
fn replacement_and_output_switch_discard_old_audio() {
    let (rig, old, _) = setup();
    old.pcm(25_000, packet(1000, 768), 9);
    let input = rig.engine.attach_receiver(|_| {});
    input.state(State::Playing, Some((1, ItemKey::own("same"), 2)), 100, true);
    old.end();
    old.state(State::Paused, None, 0, false);
    drop(old);
    input.pcm(50_000, packet(2000, 768), 9);
    rig.run(15);
    rig.engine.select_output(Some("speakers".into()));
    rig.run(60);
    assert!(rig.heard.lock().is_empty());
    input.pcm(80_000, packet(3000, 768), 9);
    rig.run(25);
    assert_eq!(rig.card.lock().device.as_deref(), Some("speakers"));
    assert_eq!(*rig.heard.lock(), vec![3000; 1536]);
    input.end();
    input.pcm(105_000, packet(4000, 768), 9);
    rig.run(25);
    assert_eq!(rig.heard.lock().len(), 1536);
    drop(input);
    rig.time.clock.settle();
    assert_eq!(rig.engine.status().state, State::Idle);
    assert!(rig.card.lock().feed.is_none());
}

#[test]
fn refused_focus_or_a_failed_device_stops_the_stream_until_cleared() {
    let (rig, input, controls) = setup();
    let door = FocusDoor::default();
    rig.engine.ask_focus_of(Box::new(door.clone()));
    input.pcm(0, packet(3000, 1536), 9);
    rig.run(20);
    assert_eq!(controls.try_recv(), Ok(Control::Pause));
    assert!(rig.heard.lock().is_empty());
    assert!(rig.card.lock().feed.is_none());
    door.0.lock().0 = true;
    input.clear();
    input.pcm(25_000, packet(5000, 4800), 9);
    rig.run(20);
    rig.die.store(true, Ordering::Release);
    rig.run(10);
    assert_eq!(controls.try_recv(), Ok(Control::Stop));
    assert!(rig.events.lock().iter().any(|e| matches!(e, Event::Error { kind: nori_player::queue::PlaybackError::Output, .. })));
    assert_eq!(*door.0.lock(), (true, 2, 1));
    let heard = rig.heard.lock().len();
    input.pcm(55_000, packet(6000, 768), 9);
    rig.run(40);
    assert_eq!(rig.heard.lock().len(), heard);
}

#[test]
fn attaching_releases_local_playback_and_detaching_hands_it_back() {
    let samples = music(2.0, 31);
    let rig = Rig::new(&[("song", &samples)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    rig.run(100);
    assert!(!rig.heard.lock().is_empty());
    let input = rig.engine.attach_receiver(|_| {});
    input.state(State::Playing, Some((5, ItemKey::own("server"), 100)), 100, true);
    input.pcm(110_000, packet(4321, 1536), 9);
    rig.run(30);
    assert_eq!(rig.heard.lock().last(), Some(&4321));
    let before = rig.heard.lock().len();
    // A profile change can precede the end of the old socket task.
    input.detach();
    rig.engine.play();
    rig.run(150);
    assert!(!input.pcm(300_000, packet(1234, 768), 9));
    drop(input);
    assert!(rig.heard.lock().len() > before);
    assert_eq!(rig.engine.status().id, Some(ItemKey::own("song")));
}

#[test]
fn a_deep_ring_coalesces_wakes_and_clock_jitter_keeps_contiguous_samples() {
    let (rig, input, _) = setup();
    // Start with 256 ms, then let 16 small packets arrive while the card drains.
    input.pcm(0, packet(2000, 12_288), 9);
    rig.run(50);
    let sleeps = rig.time.clock.sleeps();
    for i in 0..16 {
        let jitter = if i % 2 == 0 { 350 } else { -350 };
        input.pcm(256_000 + i * 16_000 + jitter, packet(3000, 768), 9);
        rig.run(5);
    }
    assert_eq!(rig.time.clock.sleeps(), sleeps, "packets woke the worker with a deep ring");
    rig.run(400);
    assert_eq!(*rig.heard.lock(), [vec![2000; 24_576], vec![3000; 24_576]].concat());
    assert!(rig.engine.status().buffering);
}

#[test]
fn paused_updates_do_not_toggle_awake_or_publish_hidden_positions() {
    let (rig, input, _) = setup();
    let entry = Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0]));
    input.state(State::Paused, entry.clone(), 0, true);
    rig.time.clock.settle();
    rig.events.lock().clear();
    for _ in 0..5 {
        input.state(State::Paused, entry.clone(), 0, false);
        rig.engine.look();
        rig.time.clock.settle();
    }
    assert!(rig.events.lock().is_empty());
    assert!(rig.time.clock.deadline_ns().is_none());
}

#[test]
fn an_unacknowledged_seek_releases_the_idle_device_and_waits_for_a_new_timeline() {
    let (rig, input, controls) = setup_with(Extra { idle_release_ms: Some(100), ..Extra::default() });
    let entry = Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0]));
    input.pcm(0, packet(1000, 12_288), 9);
    rig.run(20);
    assert!(input.pcm(256_000, packet(2000, 768), 9));
    rig.engine.seek(5_000);
    rig.time.clock.settle();
    assert_eq!(controls.try_recv(), Ok(Control::Seek(5_000)));
    let before = rig.heard.lock().len();
    rig.events.lock().clear();
    input.state(State::Playing, entry.clone(), 50, false);
    rig.run(50);
    assert!(rig.card.lock().feed.is_some());
    assert!(!rig.engine.status().awake);
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Position { .. })));
    assert!(!input.pcm(275_000, packet(2000, 768), 9));
    rig.run(55);
    assert_eq!(rig.shut.load(Ordering::Relaxed), 1);
    assert_eq!(rig.engine.status().releases, 1);
    assert!(rig.card.lock().feed.is_none());
    assert!(rig.time.clock.deadline_ns().is_none());
    input.clear();
    input.state(State::Playing, entry, 5_000, false);
    assert!(input.pcm(140_000, packet(3000, 768), 9));
    rig.run(180);
    assert_eq!(rig.heard.lock()[before..], [3000; 1536]);
    assert!(rig.events.lock().iter().any(|e| matches!(e, Event::Position { ms: 5_000, .. })));
}

#[test]
fn a_delayed_output_does_not_wake_on_every_pull_before_audio_is_heard_or_during_the_tail() {
    let (rig, input, _) = setup_with(Extra { periods: Some((480, 150_000)), ..Extra::default() });
    input.pcm(0, packet(3000, 14_400), 9);
    rig.run(30);
    assert!(rig.engine.status().buffering);
    let sleeps = rig.time.clock.sleeps();
    rig.run(100);
    assert_eq!(rig.time.clock.sleeps(), sleeps);
    rig.run(190);
    assert!(rig.engine.status().on_cpu());
    let sleeps = rig.time.clock.sleeps();
    rig.run(100);
    assert_eq!(rig.time.clock.sleeps(), sleeps);
    rig.run(70);
    assert!(rig.engine.status().buffering);
    assert!(!rig.card.lock().playing);
    assert_eq!(*rig.heard.lock(), vec![3000; 28_800]);
}

#[test]
fn reconnect_and_successive_clears_keep_only_the_latest_pcm() {
    let (rig, input, _) = setup();
    input.pcm(0, packet(1000, 12_288), 9);
    rig.run(20);
    input.pcm(256_000, packet(2000, 768), 9);
    input.end();
    assert!(!input.pcm(40_000, packet(3000, 768), 9));
    input.clear();
    assert!(input.pcm(50_000, packet(4000, 768), 9));
    input.clear();
    assert!(input.pcm(60_000, packet(5000, 768), 9));
    let before = rig.heard.lock().len();
    rig.run(300);
    assert_eq!(rig.heard.lock()[before..], [5000; 1536]);
    assert!(!rig.engine.status().awake);
}

#[test]
fn a_server_pause_discards_staged_pcm_and_resume_keeps_the_first_new_packet() {
    let (rig, input, _) = setup();
    let entry = Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0]));
    input.pcm(0, packet(1000, 12_288), 9);
    rig.run(20);
    assert!(input.pcm(256_000, packet(2000, 768), 9));
    let before = rig.heard.lock().len();
    input.state(State::Paused, entry.clone(), 20, false);
    input.state(State::Playing, entry, 20, false);
    assert!(input.pcm(40_000, packet(3000, 768), 9));
    rig.run(300);
    assert_eq!(rig.heard.lock()[before..], [3000; 1536]);
}

#[test]
fn positions_only_tick_while_visible_and_playing() {
    let (rig, input, _) = setup();
    let entry = Some((0, ItemKey::own("same"), rig.queue.lock().seqs()[0]));
    input.pcm(0, packet(1000, 12_288), 9);
    rig.run(20);
    rig.events.lock().clear();
    let positions = || rig.events.lock().iter().filter(|e| matches!(e, Event::Position { .. })).count();
    rig.engine.position_updates(Some(Duration::from_millis(20)));
    rig.run(50);
    assert_eq!(positions(), 3);
    rig.engine.position_updates(None);
    rig.time.clock.settle();
    assert!(rig.time.clock.deadline_ns().is_none());
    input.state(State::Playing, entry, 70, false);
    rig.run(50);
    assert_eq!(positions(), 3);
}

#[test]
fn returning_to_local_output_accepts_pcm_in_stream_order() {
    let (rig, input, _) = setup();
    input.local(false);
    rig.time.clock.settle();
    assert!(!input.pcm(20_000, packet(1000, 768), 9));
    input.local(true);
    assert!(input.pcm(40_000, packet(2000, 768), 9));
    rig.run(80);
    assert_eq!(*rig.heard.lock(), vec![2000; 1536]);
}

#[test]
fn continuous_small_packets_do_not_overflow_while_a_deep_ring_drains() {
    let (rig, input, _) = setup();
    for second in 0..5 {
        assert!(input.pcm(second * 1_000_000, packet(2000, 48_000), 9));
    }
    rig.run(50);
    let sleeps = rig.time.clock.sleeps();
    for i in 0..260 {
        assert!(input.pcm(5_000_000 + i * 16_000, packet(3000, 768), 9), "lost packet {i}");
        rig.run(16);
    }
    assert!(rig.time.clock.sleeps() - sleeps <= 3);
    rig.run(5100);
    assert_eq!(*rig.heard.lock(), [vec![2000; 480_000], vec![3000; 260 * 1536]].concat());
}

#[test]
fn a_receiver_detached_during_cast_never_reopens_a_server_song_locally() {
    let (rig, input, _) = setup();
    rig.engine.play_elsewhere(Some(true), Some(910));
    rig.time.clock.settle();
    input.detach();
    rig.time.clock.settle();
    rig.engine.come_back();
    rig.run(150);
    assert!(rig.server.requests.lock().is_empty());
    assert_eq!(rig.engine.status().state, State::Idle);
}
