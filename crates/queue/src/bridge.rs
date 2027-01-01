//! The offline bridge: while the server is unreachable and the next song is not downloaded, play
//! downloads, then resume the queue where it was parked. This picks the songs.

use nori_model::{ItemKey, Keyed, Song};
use nori_player::queue::shuffle;

/// Downloads added per bridge batch.
pub const BATCH: u32 = 12;

/// Up to `n` of `pool`, most similar first (shuffled among equals), excluding `exclude` and provider songs.
pub fn pick(seed: Option<&Song>, pool: &[Song], exclude: &[ItemKey], n: usize, rng_seed: u64) -> Vec<Song> {
    let artist = seed.filter(|s| !s.artist.trim().is_empty()).map(|s| s.artist.to_lowercase());
    let genre = seed.and_then(|s| s.genre.as_ref()).filter(|g| !g.trim().is_empty());
    let score = |song: &Song| {
        let same = seed.filter(|s| s.source == song.source);
        let artist_name = artist.as_ref().is_some_and(|a| song.artist.to_lowercase() == *a);
        let album = same.is_some_and(|s| s.album_id.is_some() && s.album_id == song.album_id);
        let same_genre = genre.is_some() && genre == song.genre.as_ref();
        let artist_id = same.is_some_and(|s| s.artist_id.is_some() && s.artist_id == song.artist_id);
        4 * u8::from(artist_name) + 3 * u8::from(album) + 2 * u8::from(same_genre)
            + 2 * u8::from(artist_id) + u8::from(song.starred)
    };
    let mut scored: Vec<_> = pool.iter().filter(|s| !s.is_provider() && !exclude.iter().any(|id| s.is(id))).map(|s| (score(s), s)).collect();
    // Shuffle, then stable sort: equal scores stay shuffled.
    shuffle(&mut scored, rng_seed);
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().take(n).map(|(_, s)| s.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, artist: &str, album: &str, starred: bool) -> Song {
        Song { id: id.into(), artist: artist.into(), album_id: Some(album.into()), starred, ..Default::default() }
    }

    #[test]
    fn pick_by_similarity() {
        let seed = song("s", "Radiohead", "ok", false);
        let pool = [song("a", "Muse", "x", false), song("b", "radiohead", "kid", false), song("c", "Radiohead", "ok", false), song("d", "Muse", "y", true), song("q", "Radiohead", "ok", false)];
        let p = pick(Some(&seed), &pool, &[ItemKey::own("q")], 3, 7);
        let ids: Vec<&str> = p.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(&ids[..2], &["c", "b"], "artist and album, then artist");
        assert_eq!(ids[2], "d", "then starred");
        assert!(!ids.contains(&"q"));

        // A queued id is left out only from its own source; another source's album is not the seed's.
        let theirs = |id: &str, album: &str| Song { source: Some("nd2".into()), ..song(id, "Muse", album, false) };
        let p = pick(Some(&song("s", "Muse", "ok", false)), &[theirs("q", "ok"), song("q", "Muse", "ok", false), song("o", "Muse", "ok", false)], &[ItemKey::own("q")], 3, 7);
        assert_eq!(p.iter().map(Keyed::key).collect::<Vec<_>>(), [ItemKey::own("o"), theirs("q", "ok").key()], "the own album first");
    }
}
