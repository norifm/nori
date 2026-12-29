//! The songs the tests make once and keep on disk (`common::ffmpeg_cached`).

use crate::common;

/// Two tests making the same song at once, in one process, never show a third a part of it.
#[test]
fn a_song_published_by_threads_at_once_reads_whole() {
    let dir = nori_testdir::TempDir::new("publish");
    let path = dir.join("song.ogg");
    let bytes: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
    // Seed a different complete file so a reader can always open it, even before the first rename.
    let previous = b"previous song";
    std::fs::write(&path, previous).unwrap();
    // An open descriptor must keep reading the old song across the replacement.
    #[cfg(unix)]
    let mut reading = std::fs::File::open(&path).unwrap();
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..4).map(|_| s.spawn(|| (0..20).for_each(|_| common::publish(&path, &bytes)))).collect();
        while writers.iter().any(|w| !w.is_finished()) {
            let read = std::fs::read(&path).unwrap();
            assert!(read.as_slice() == previous || read == bytes, "read a partial song of {} bytes", read.len());
        }
    });
    assert!(std::fs::read(&path).unwrap() == bytes, "the writers published the whole song");
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut old = Vec::new();
        reading.read_to_end(&mut old).unwrap();
        assert_eq!(old, previous);
    }
}

/// Two ffmpeg builds of one release, configured with other encoders, make other songs.
#[test]
fn a_song_is_kept_per_ffmpeg_build() {
    let opus = "ffmpeg version 8.0 Copyright (c) 2000-2025 the FFmpeg developers\nconfiguration: --enable-libopus\nlibavcodec 62.11.100\n";
    let plain = "ffmpeg version 8.0 Copyright (c) 2000-2025 the FFmpeg developers\nconfiguration: --disable-libopus\nlibavcodec 62.11.100\n";
    let args = ["-f", "lavfi", "-i", "sine", "-c:a", "libopus"];
    assert_ne!(common::fixture_key(opus, "opus", &[], None, &args), common::fixture_key(plain, "opus", &[], None, &args));
}
