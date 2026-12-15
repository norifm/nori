//! Run with cargo run --release -p nori-library --example merge_bench.
use nori_library::merged::{merged, SourceKind, Sourced};
use nori_model::Song;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::time::Instant;

// Two equally sized sources. Half the device tracks are also on the server.
// Some copies have different tags and match only by recording or file.
fn tracks(kind: SourceKind, start: usize, n: usize) -> Sourced<Vec<Song>> {
    let source = if kind == SourceKind::Device { "local" } else { "server" };
    let items = (start..start + n)
        .map(|i| Song {
            id: format!("{source}-{i}"),
            source: Some(source.into()),
            title: if kind == SourceKind::Device && i % 4 < 2 { format!("Track {i}") } else { format!("Światło {i}") },
            artist: format!("Artist {}", i / 30),
            album: format!("Album {}", i / 10),
            duration: 180 + (i % 90) as u32,
            music_brainz_id: (i % 4 == 0).then(|| format!("recording-{i}")),
            size: 3_000_000 + i as u64,
            suffix: "mp3".into(),
            path: (i % 4 != 0).then(|| format!("{source}/track-{i}.mp3")),
            ..Default::default()
        })
        .collect();
    Sourced { kind, items }
}

fn main() {
    for (n, repetitions) in [(32, 64), (512, 2)] {
        let mut elapsed = std::time::Duration::ZERO;
        let mut digest = DefaultHasher::new();
        for run in 0..=repetitions {
            let input = vec![tracks(SourceKind::Device, 0, n), tracks(SourceKind::Library, n / 2, n)];
            let start = Instant::now();
            let result = black_box(merged(black_box(input)));
            if run == 0 {
                format!("{result:?}").hash(&mut digest);
            } else {
                elapsed += start.elapsed();
            }
            assert_eq!(result.len(), n + n / 2);
            for (i, song) in result.iter().enumerate() {
                let source = if i < n / 2 { "local" } else { "server" };
                assert_eq!(song.id, format!("{source}-{i}"));
            }
        }
        println!("merge_{} queries={repetitions} ns_per_query={} digest={:016x}", n * 2, elapsed.as_nanos() / repetitions, digest.finish());
    }
}
