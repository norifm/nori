//! Run with cargo run --release -p nori-library --example search_perf.
//! Elapsed time per query on a synthetic server page and a large local collection.
//! Cloning the fixture and dropping the answer are outside the timed interval.

use std::collections::hash_map::DefaultHasher;
use std::fmt::Debug;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::time::{Duration, Instant};

use nori_library::search::{matching_playlists, search_layout, search_ranked};
use nori_model::{Album, Artist, Playlist, SearchResult, Song};

const QUERIES: [&str; 10] = ["m", "mi", "mix", "night mix", "art", "bial", "ŁÓDŹ", "東京", "summer n", "unmatched"];
const NAMES: [&str; 10] = ["Summer Nights", "Night Mix", "Artistmixes", "Mix", "Białas", "Łódź 2025", "東京", "Winter", "Evening Mix", "Rock ’n’ Roll"];

fn playlists(count: usize) -> Vec<Playlist> {
    (0..count)
        .map(|i| Playlist {
            id: format!("p{i}"),
            name: if i < NAMES.len() { NAMES[i].into() } else { format!("{} #{}", NAMES[i % NAMES.len()], i) },
            ..Playlist::default()
        })
        .collect()
}

fn page() -> SearchResult {
    let name = |i: usize| NAMES[i % NAMES.len()].to_owned();
    SearchResult {
        songs: (0..40)
            .map(|i| Song {
                id: format!("s{}", i % 36),
                title: format!("{} (Live {})", name(i), i),
                album: name(i / 2),
                album_id: Some(format!("b{}", i / 2)),
                artist: name(i / 4),
                artist_id: Some(format!("a{}", i / 4)),
                play_count: (i * 17 % 11) as u32,
                ..Song::default()
            })
            .collect(),
        albums: (0..20).map(|i| Album { id: format!("b{i}"), name: name(i), artist_id: Some(format!("a{}", i / 2)), ..Album::default() }).collect(),
        artists: (0..10).map(|i| Artist { id: format!("a{i}"), name: name(i), ..Artist::default() }).collect(),
        playlists: playlists(10),
    }
}

fn measure<T: Clone, R: Debug>(label: &str, input: T, queries: usize, work: impl Fn(T, &str) -> R) {
    // Warm up every query and fingerprint all fields, including result order.
    let mut digest = DefaultHasher::new();
    for query in QUERIES {
        format!("{:?}", work(input.clone(), query)).hash(&mut digest);
    }
    let mut elapsed = Duration::ZERO;
    for query in QUERIES.iter().cycle().take(queries) {
        let copy = input.clone();
        let start = Instant::now();
        let answer = black_box(work(copy, black_box(query)));
        elapsed += start.elapsed();
        drop(answer);
    }
    println!("{label} queries={queries} ns_per_query={} digest={:016x}", elapsed.as_nanos() / queries as u128, digest.finish());
}

fn main() {
    measure("server_page", page(), 2000, |answer, query| {
        let ranked = search_ranked(answer, query);
        let layout = search_layout(&ranked, query);
        (ranked, layout)
    });
    measure("playlists_1000", playlists(1000), 500, matching_playlists);
}
