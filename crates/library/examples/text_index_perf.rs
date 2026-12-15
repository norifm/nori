//! cargo run --release -p nori-library --example text_index_perf
//! Keep one text index for the duration of a page and simulate successive edits.
use nori_library::pages::TextIndex;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn main() {
    let tracks = [
        ("Old Photographs", "Blue Skies"),
        ("Headlights", "Freight Train"),
        ("Zielony peron", "Łódź"),
        ("Słoneczny dzień", "Północ"),
        ("Neon Lights", "City Nights"),
        ("新宿の夜", "東京"),
        ("Interlude", "Studio Orchestra"),
        ("Sujeto", "Sol"),
        ("Night Train", "Southbound"),
        ("Quiet", "Underwater"),
    ];
    let rows = (0..10000).map(|i| {
        let (title, artist) = tracks[i % tracks.len()];
        vec![format!("{title} - Take {i}"), artist.to_owned()]
    }).collect();
    let index = TextIndex::new(rows);
    let mut digest = DefaultHasher::new();
    let mut elapsed = Duration::ZERO;
    let queries = ["n", "ni", "nigh", "night", "train", "Lodz", "PÓŁ", "東京", "sujeto", "unmatched"];
    for round in 0..=5 {
        for query in queries {
            let input = query.to_string();
            let start = Instant::now();
            let view = black_box(index.view(black_box(input)));
            let duration = start.elapsed();
            if round == 0 {
                format!("{view:?}").hash(&mut digest);
            } else {
                elapsed += duration;
            }
        }
    }
    let count = 5 * queries.len();
    println!("filter_10000 queries={count} ns_per_query={} digest={:016x}", elapsed.as_nanos() / count as u128, digest.finish());
}
