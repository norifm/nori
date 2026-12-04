//! The songs the tests make once and keep on disk (`common::ffmpeg_cached`).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::common;

/// Two tests making the same song at once, in one process, never show a third a part of it.
#[test]
fn a_song_published_by_threads_at_once_reads_whole() {
    let dir = nori_testdir::TempDir::new("publish");
    let path = dir.join("song.ogg");
    let bytes: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let reader = s.spawn(|| {
            let mut torn = 0;
            while !stop.load(Ordering::Relaxed) {
                if std::fs::read(&path).is_ok_and(|read| read != bytes) {
                    torn += 1;
                }
            }
            torn
        });
        let writers: Vec<_> = (0..4).map(|_| s.spawn(|| (0..20).for_each(|_| common::publish(&path, &bytes)))).collect();
        writers.into_iter().for_each(|w| w.join().unwrap());
        stop.store(true, Ordering::Relaxed);
        assert_eq!(reader.join().unwrap(), 0, "reads that found part of the song");
    });
}
