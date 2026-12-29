//! Reorder YouTube's candidates before cutting the page to size. Scores are offsets
//! from Up Next positions, so distant results cannot jump the entire queue.

use std::collections::{HashMap, HashSet};

use nori_library::{history, mixes::radio::name_key};
use nori_model::letters::words;
use rusqlite::{Connection, OptionalExtension};

use super::{Keyed, Said, Song};

/// Take turns between the queue's chosen seeds without reordering any one mix.
fn interleave(mut queues: Vec<std::vec::IntoIter<Song>>, count: usize) -> Vec<Song> {
    let mut ranked = Vec::new();
    let mut seen = HashSet::new();
    while ranked.len() < count && !queues.is_empty() {
        let before = ranked.len();
        for queue in &mut queues {
            if let Some(song) = queue.find(|s| seen.insert(s.key())) {
                ranked.push(song);
                if ranked.len() == count { break }
            }
        }
        if ranked.len() == before { break }
    }
    ranked
}

pub(super) fn base_title(title: &str) -> Option<&str> {
    let (main, suffix) = title.strip_suffix(')')?.rsplit_once(" (")?;
    let credit = suffix.strip_prefix("feat. ").is_some_and(|s| !s.is_empty() && !s.contains(['(', ')']));
    let remaster = suffix.strip_suffix(" Remaster").is_some_and(|s| s.len() == 4 && s.bytes().all(|c| c.is_ascii_digit()));
    (!main.trim().is_empty() && (credit || remaster)).then_some(main)
}

fn title_key(title: &str) -> String {
    words(base_title(title).unwrap_or(title)).join(" ")
}

#[derive(Default)]
struct Matches {
    artists: HashMap<String, f64>,
    recordings: HashMap<(String, String), f64>,
    ids: HashMap<String, f64>,
}

fn strongest<K: Eq + std::hash::Hash>(map: &mut HashMap<K, f64>, key: K, score: f64) {
    let entry = map.entry(key).or_default();
    *entry = entry.max(score);
}

impl Matches {
    fn from_seeds(seeds: &[Said]) -> Self {
        let mut matches = Self::default();
        for seed in seeds {
            // Scores are relative to one seed. Don't count a match repeatedly for related seeds.
            let best = seed.heard_artists.iter().map(|(_, score)| *score).filter(|s| s.is_finite()).fold(0.0, f64::max);
            for (name, score) in &seed.heard_artists {
                let key = name_key(name);
                if !key.is_empty() && *score > 0.0 && score.is_finite() {
                    strongest(&mut matches.artists, key, 3.0 * (score / best));
                }
            }
            // Relative scores preserve near ties. Older cached answers may only have order.
            let best = seed.heard_songs.iter().filter_map(|r| r.score).fold(0.0, f64::max);
            for (rank, r) in seed.heard_songs.iter().enumerate() {
                let score = match r.score {
                    Some(value) if best > 0.0 => 8.0 * (value / best),
                    _ => 8.0 / (1.0 + rank as f64 / 8.0),
                };
                if !r.recording_mbid.is_empty() {
                    strongest(&mut matches.ids, r.recording_mbid.clone(), score);
                }
                let key = (name_key(&r.artist_credit_name), title_key(&r.recording_name));
                if !key.0.is_empty() && !key.1.is_empty() {
                    strongest(&mut matches.recordings, key, score);
                }
            }
        }
        matches
    }

    fn score(&self, song: &Song, artist: &str) -> f64 {
        let recording = match song.music_brainz_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => self.ids.get(id),
            None if !self.recordings.is_empty() => self.recordings.get(&(artist.to_owned(), title_key(&song.title))),
            None => None,
        };
        let mut credit = self.artists.get(artist).copied().unwrap_or_default();
        if !self.artists.is_empty() {
            for a in &song.artists {
                if let Some(score) = self.artists.get(&name_key(&a.name)) {
                    credit = credit.max(*score);
                }
            }
        }
        credit.max(recording.copied().unwrap_or_default())
    }
}

struct Candidate {
    song: Song,
    artist: String,
    position: f64,
}

pub(super) fn rank(c: &Connection, seeds: &mut [Said], count: usize, tail: &[Song], taste: bool, now: i64) -> rusqlite::Result<Vec<Song>> {
    let matches = Matches::from_seeds(seeds);
    let queues = seeds.iter_mut().map(|s| std::mem::take(&mut s.songs).into_iter()).collect();
    // At most ten places up, twelve down, plus up to four places for repetition.
    let rows = interleave(queues, count.saturating_add(26));
    let mut stats = if taste {
        Some(c.prepare_cached("SELECT taste, last_played_ms FROM song_stats WHERE server=coalesce(?1, sid()) AND song_id=?2")?)
    } else {
        None
    };
    let mut candidates = Vec::with_capacity(rows.len());
    let mut adjusted = false;
    for (i, song) in rows.into_iter().enumerate() {
        let artist = name_key(&song.artist);
        let mut boost = matches.score(&song, &artist);
        if let Some(st) = &mut stats {
            let (stored, last): (f64, i64) = st.query_row(rusqlite::params![song.source, song.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?.unwrap_or_default();
            // The existing taste model already decays plays and skips. Negative taste
            // weighs more heavily, and a just-played favorite gets a chance to rest.
            let affinity = history::taste(&song, stored, now);
            boost += if affinity < 0.0 { 6.0 * affinity } else { (2.0 * affinity).min(3.0) };
            if last > 0 {
                let age = now.saturating_sub(last).max(0) as f64;
                boost -= 14.0 * (1.0 - age / (3.0 * 3_600_000.0)).max(0.0);
            }
        }
        let boost = boost.clamp(-12.0, 10.0);
        adjusted |= boost.abs() >= 1.0;
        let artist = song.artists.first().map(|a| name_key(&a.name)).unwrap_or(artist);
        candidates.push(Candidate { song, artist, position: i as f64 - boost });
    }
    if !adjusted {
        return Ok(candidates.into_iter().take(count).map(|c| c.song).collect());
    }

    // Let a nearby alternative break up runs and frequent returns to one artist.
    // A small bounded penalty keeps a strong match eligible even on a narrow station.
    let mut last = tail.last().map(|s| name_key(s.artists.first().map_or(&s.artist, |a| &a.name))).unwrap_or_default();
    let mut ranked = Vec::new();
    let mut appearances = HashMap::<String, usize>::new();
    while ranked.len() < count && !candidates.is_empty() {
        let cost = |v: &Candidate| {
            if v.artist.is_empty() { return v.position; }
            let prior = appearances.get(&v.artist).copied().unwrap_or_default();
            let repeats = prior.saturating_sub(1) + usize::from(v.artist == last);
            v.position + 2.0 * repeats.min(2) as f64
        };
        let Some((best, _)) = candidates.iter().enumerate().min_by(|(_, a), (_, b)| cost(a).total_cmp(&cost(b))) else { break };
        let candidate = candidates.remove(best);
        *appearances.entry(candidate.artist.clone()).or_default() += 1;
        last = candidate.artist;
        ranked.push(candidate.song);
    }
    Ok(ranked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use super::super::HeardRecording;

    #[test]
    fn up_next_alternates_seeds_and_skips_shared_songs() {
        let queue = |ids: &[&str]| ids.iter().map(|id| Song { id: id.to_string(), ..Default::default() }).collect::<Vec<_>>().into_iter();
        let rows = interleave(vec![queue(&["a", "b", "c"]), queue(&["a", "d", "b", "e"])], 5);
        assert_eq!(rows.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "d", "b", "e", "c"]);
    }

    const NOW: i64 = 1_800_000_000_000;

    fn track(id: &str, artist: &str) -> Song {
        Song { id: id.into(), artist: artist.into(), title: id.into(), duration: 180, ..Default::default() }
    }

    fn ids(songs: Vec<Song>) -> Vec<String> {
        songs.into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn title_matching_keeps_versions_and_only_removes_known_suffixes() {
        assert_eq!(base_title("So What (feat. John Coltrane)"), Some("So What"));
        assert_eq!(base_title("Dreams (2004 Remaster)"), Some("Dreams"));
        for title in ["Dreams (Live)", "Dreams (Remix)", "Song (feat. A) (Live)", "Song (2019 Mix)"] {
            assert_eq!(base_title(title), None);
        }
    }

    #[test]
    fn original_order_survives_weak_unrelated_or_ambiguous_evidence() {
        let c = db::open("", "yt").unwrap();
        let seed = Said {
            heard_artists: vec![("Unrelated".into(), 300.0), ("Band".into(), 1.0)],
            heard_songs: vec![HeardRecording { artist_credit_name: "Band".into(), recording_name: "Original".into(), recording_mbid: "one".into(), score: None }],
            songs: vec![track("A", "Band"), track("B", "Band"), track("Original", "Other"), track("Original (Live)", "Band"),
                Song { title: "Original".into(), music_brainz_id: Some("two".into()), ..track("Different", "Band") }],
            ..Default::default()
        };
        let before = ids(seed.songs.clone());
        assert_eq!(ids(rank(&c, &mut [seed], 5, &[], true, NOW).unwrap()), before);
    }

    #[test]
    fn matches_outside_the_cut_can_enter_without_bunching_artists() {
        let c = db::open("", "yt").unwrap();
        let seed = Said {
            heard_artists: vec![("Band".into(), 15.0)],
            heard_songs: vec![HeardRecording { artist_credit_name: "Band".into(), recording_name: "D".into(), recording_mbid: "id".into(), score: Some(200.0) }],
            songs: vec![track("A", "A"), track("B", "B"), track("C", "Band"), track("D", "Band")],
            ..Default::default()
        };
        assert_eq!(ids(rank(&c, &mut [seed], 3, &[], false, NOW).unwrap()), ["D", "A", "C"]);
    }

    #[test]
    fn frequent_artists_yield_to_a_close_alternative_without_a_hard_cap() {
        let c = db::open("", "yt").unwrap();
        let seed = Said {
            heard_artists: vec![("Band".into(), 5.0), ("Other".into(), 5.0)],
            songs: vec![track("A", "Band"), track("B", "Band"), track("C", "Band"), track("D", "Other")],
            ..Default::default()
        };
        assert_eq!(ids(rank(&c, &mut [seed], 4, &[], false, NOW).unwrap()), ["A", "B", "D", "C"]);
    }

    #[test]
    fn history_rewards_listens_and_stars_but_rests_recent_tracks_and_demotes_skips() {
        let mut c = db::open("", "yt").unwrap();
        let mut songs = vec![track("skipped", ""), track("recent", ""), track("neutral", ""), track("favorite", ""), track("played", "")];
        songs[3].starred = true;
        for i in 0..3 {
            for (index, age, heard) in [(0, 0, 5_000), (1, 0, 180_000), (4, 86_400_000, 180_000)] {
                history::record(&mut c, &songs[index], NOW - age - i * 200_000, heard, 0, NOW).unwrap();
            }
        }
        let order = |taste, now| ids(rank(&c, &mut [Said { songs: songs.clone(), ..Default::default() }], 5, &[], taste, now).unwrap());
        assert_eq!(order(false, NOW), ids(songs.clone()));
        let current = order(true, NOW);
        assert_eq!(&current[..3], ["favorite", "played", "neutral"]);
        assert_eq!(order(true, NOW + 4 * 3_600_000)[0], "recent");
    }

    #[test]
    fn history_does_not_cross_profiles_for_identical_video_ids() {
        let mut c = db::open("", "yt").unwrap();
        let song = track("same", "Band");
        history::record(&mut c, &song, NOW, 180_000, 0, NOW).unwrap();
        let other = Song { source: Some("other".into()), ..song.clone() };
        let seed = Said { songs: vec![song, other], ..Default::default() };
        let rows = rank(&c, &mut [seed], 2, &[], true, NOW).unwrap();
        assert_eq!(rows[0].source.as_deref(), Some("other"));
        assert_eq!(rows[1].source, None);
    }
}
