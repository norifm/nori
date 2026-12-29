//! A listen is written on the background thread: a profile opened over the same queue session meanwhile
//! does not take it.

use nori_core::ItemKey;
use std::sync::mpsc::channel;
use std::sync::Arc;

use nori_core::queue::Session;
use nori_core::scrobble::TrackChange;
use nori_core::{Core, Song};

#[test]
fn listen_kept_by_its_profile() {
    let session = Arc::new(Session::default());
    let first = Core::new(String::new(), "first".into(), session.clone()).unwrap();
    let song = Song { id: "s".into(), title: "Dogs".into(), duration: 600, ..Default::default() };
    session.register(vec![song]);
    session.scrobble_track(Some(ItemKey::own("s")), TrackChange::Moved, true, 0, 1_000, 0);
    let (go, wait) = channel::<()>();
    session.settings.writer.run(move || {
        let _ = wait.recv();
    });
    session.scrobble_track(None, TrackChange::Ended, false, 120_000, 121_000, 0);
    let second = Core::new(String::new(), "second".into(), session.clone()).unwrap();
    go.send(()).unwrap();
    session.settings.writer.flush();
    assert!(second.history_recent(10, None, true).unwrap().0.is_empty());
    let history = first.history_recent(10, None, true).unwrap().0;
    assert_eq!(history.len(), 1);
    assert_eq!((history[0].song.id.as_str(), history[0].heard_ms), ("s", 120_000));
}

#[test]
fn a_handed_listen_preserves_other_queue_entries() {
    use nori_core::Listen;

    let session = Arc::new(Session::default());
    let core = Core::new(String::new(), "listens".into(), session.clone()).unwrap();
    let song = Song { id: "same".into(), duration: 200, ..Default::default() };
    session.register(vec![song.clone()]);
    session.scrobble_track(Some(ItemKey::own("same")), TrackChange::Moved, true, 0, 1_000, 0);
    session.receive_listen(Some(Listen { song_id: "same".into(), started_ms: 500, heard_ms: 50_000 }), Some(&song));
    let old = session.scrobble_track(Some(ItemKey::own("same")), TrackChange::Moved, true, 120_000, 121_000, 0);
    assert_eq!((old.counted.map(|s| s.id).as_deref(), old.counted_at), (Some("same"), 1_000), "the receiving device's old queue entry still counts");
    assert!(session.scrobble_playing(false, 140_000, 141_000).is_none());
    assert!(session.scrobble_playing(true, 200_000, 201_000).is_none());
    let handed = session.scrobble_track(Some(ItemKey::own("same")), TrackChange::Looped, true, 240_000, 241_000, 0);
    assert_eq!((handed.counted.map(|s| s.id).as_deref(), handed.counted_at), (Some("same"), 500));
    let repeated = session.scrobble_track(None, TrackChange::Ended, false, 300_000, 301_000, 0);
    assert_eq!(repeated.counted, None, "a repeated queue entry does not inherit handed time");
    session.settings.writer.flush();
    let history = core.history_recent(10, None, true).unwrap().0;
    let mut heard = history.iter().map(|entry| entry.heard_ms).collect::<Vec<_>>();
    heard.sort_unstable();
    assert_eq!(heard, [60_000, 110_000, 120_000], "the handed listen adds 20 and 40 seconds to the original 50, excluding the pause");
}

#[test]
fn a_handed_listen_cannot_cross_sources_or_survive_a_new_entry() {
    let session = Session::default();
    let own = Song { id: "same".into(), duration: 200, ..Default::default() };
    let other = Song { source: Some("other".into()), ..own.clone() };
    let key = ItemKey::own("same");
    session.register(vec![own, other.clone()]);
    session.receive_listen(Some(nori_core::Listen { song_id: "same".into(), started_ms: 500, heard_ms: 120_000 }), Some(&other));
    session.scrobble_track(Some(key.clone()), TrackChange::Moved, true, 0, 1_000, 0);
    let listen = session.hand_listen(7, &key, 60_000).unwrap();
    assert_eq!((listen.started_ms, listen.heard_ms), (1_000, 60_000));
    session.scrobble_track(Some(key), TrackChange::Moved, true, 70_000, 71_000, 0);
    session.reclaim_listen(7);
    let left = session.scrobble_track(None, TrackChange::Ended, false, 120_000, 121_000, 0);
    assert_eq!(left.counted, None, "a late refusal cannot credit a new entry");
}

#[test]
fn a_listen_left_after_a_profile_switch_stays_with_its_profile() {
    let session = Arc::new(Session::default());
    let first = Core::new(String::new(), "first".into(), session.clone()).unwrap();
    let song = Song { id: "yt-a".into(), title: "Last Resort".into(), duration: 200, ..Default::default() };
    let other = Song { id: "b".into(), title: "Session".into(), duration: 200, ..Default::default() };
    session.register(vec![song, other]);
    session.scrobble_track(Some(ItemKey::own("yt-a")), TrackChange::Moved, true, 0, 1_000, 0);
    let second = Core::new(String::new(), "second".into(), session.clone()).unwrap();
    let left = session.scrobble_track(Some(ItemKey::own("b")), TrackChange::Moved, true, 150_000, 151_000, 0);
    session.settings.writer.flush();
    assert_eq!(left.counted, None, "not scrobbled to the second profile's server");
    assert!(second.history_recent(10, None, true).unwrap().0.is_empty());
    let history = first.history_recent(10, None, true).unwrap().0;
    assert_eq!(history.len(), 1);
    assert_eq!((history[0].song.id.as_str(), history[0].heard_ms), ("yt-a", 150_000));
}
