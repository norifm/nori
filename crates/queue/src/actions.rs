//! Play actions beyond handing a list to the player: taps, shuffles, radio, test refs and M3U import.

use nori_library::mixes;
use nori_model::{ItemKey, Keyed, Song};
use nori_settings::settings::TapAction;

use crate::autofill::seed_now;
use crate::Session;

/// Songs in a radio, and how many each of its sources is asked for.
pub const RADIO: i32 = 50;
/// Songs "shuffle all" plays.
pub const SHUFFLE_ALL: i32 = 200;
/// The most songs drawn from a songs list to shuffle: enough that a few hundred rows in a row of a huge
/// library don't stand out, few enough to queue.
pub const SHUFFLE_LIST: usize = 2_000;
/// Random albums requested by "shuffle albums"; the first library album plays.
pub const SHUFFLE_ALBUMS: i32 = 10;

/// What a tap on a song row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TapPlan {
    /// Toggle selection (a selection is active).
    Select,
    /// The whole list from the tapped song.
    PlayList,
    PlayOne,
    Queue,
    PlayNext,
}

fn tap(selecting: bool, tap_action: TapAction) -> TapPlan {
    match tap_action {
        _ if selecting => TapPlan::Select,
        TapAction::PlayOne => TapPlan::PlayOne,
        TapAction::Queue => TapPlan::Queue,
        TapAction::PlayNext => TapPlan::PlayNext,
        TapAction::PlayList => TapPlan::PlayList,
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// The tap action per settings; selecting while a selection is active.
    pub fn tap_plan(&self, selecting: bool) -> TapPlan {
        tap(selecting, self.settings.in_effect(|p| p.tap_action))
    }
}

/// How to shuffle a list.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShufflePlan {
    Empty,
    /// The player's own random order.
    PlayerShuffle,
    /// Play in this order (positions in the list), artists and albums spread apart.
    Order { order: Vec<u32> },
}

/// Shuffles `songs` with artists and albums spread apart (`mixes::weighted_shuffle_order`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn shuffle_plan(songs: Vec<Song>) -> ShufflePlan {
    plan_shuffle(&songs, seed_now())
}

/// Two songs or fewer cannot be spread: the player's shuffle.
fn plan_shuffle(songs: &[Song], seed: u64) -> ShufflePlan {
    match songs.len() {
        0 => ShufflePlan::Empty,
        1 | 2 => ShufflePlan::PlayerShuffle,
        _ => ShufflePlan::Order { order: mixes::weighted_shuffle_order(songs, seed).into_iter().map(|i| i as u32).collect() },
    }
}

impl Session {
    /// Start a list at the picked index, or shuffle the whole list when no index was picked.
    pub fn start_songs(&self, songs: Vec<Song>, start: Option<u32>, origin: Option<nori_model::PageOrigin>) -> crate::playlist::QueueChange {
        let plan = start.is_none().then(|| plan_shuffle(&songs, seed_now()));
        let ids = self.register_keys(songs);
        match plan {
            Some(ShufflePlan::Order { order }) => self.set_shuffled(ids, order, None, origin),
            _ => self.set(ids, start, start.is_none(), origin),
        }
    }
}

/// A radio: `seed`, then `songs` in their order, each song once, without provider songs or `excluded`
/// ones, up to [`RADIO`] songs. None when nothing follows the seed.
pub fn radio_queue(seed: Song, songs: impl IntoIterator<Item = Song>, excluded: &[ItemKey]) -> Option<Vec<Song>> {
    let mut seen = std::collections::HashSet::from([seed.key()]);
    let rest = songs.into_iter().filter(|s| !s.is_provider() && !excluded.iter().any(|id| s.is(id)) && seen.insert(s.key()));
    let queue: Vec<_> = std::iter::once(seed).chain(rest).take(RADIO as usize).collect();
    (queue.len() > 1).then_some(queue)
}

/// A debug test-bridge reference: `album:<id>`, `song:<id>`, `search:<text>`, `downloaded:<n>` (n-th newest
/// finished download) or `downloaded:<song id>`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TestRef {
    Album { id: String },
    Song { id: String },
    Search { text: String },
    Downloaded { index: u32 },
    DownloadedSong { id: String },
    Nothing,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn test_ref(text: String) -> TestRef {
    let Some((kind, arg)) = text.split_once(':') else { return TestRef::Nothing };
    let arg = arg.to_string();
    match kind {
        "album" => TestRef::Album { id: arg },
        "song" => TestRef::Song { id: arg },
        "search" => TestRef::Search { text: arg },
        "downloaded" => match arg.parse() {
            Ok(index) => TestRef::Downloaded { index },
            Err(_) if arg.is_empty() => TestRef::Downloaded { index: 0 },
            Err(_) => TestRef::DownloadedSong { id: arg },
        },
        _ => TestRef::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_radio_tells_songs_apart_by_source() {
        let s = |id: &str| Song { id: id.into(), ..Default::default() };
        // The seed's id in another source is another song, kept; one left out of the mixes is the profile's own.
        let theirs = |id: &str| Song { source: Some("nd2".into()), ..s(id) };
        let got = radio_queue(s("seed"), [theirs("seed"), theirs("out"), s("out"), theirs("seed")], &[ItemKey::own("out")]).unwrap();
        assert_eq!(got.iter().map(Keyed::key).collect::<Vec<_>>(), [s("seed").key(), theirs("seed").key(), theirs("out").key()]);
    }

    fn song(id: &str, title: &str, artist: &str, album: &str, genre: &str, year: u32) -> Song {
        Song {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            artist_id: (!artist.is_empty()).then(|| format!("ar-{}", artist.to_lowercase())),
            album_id: (!album.is_empty()).then(|| format!("al-{}", album.to_lowercase())),
            cover_art: Some(format!("cv-{id}")),
            genre: (!genre.is_empty()).then(|| genre.to_string()),
            year,
            duration: 200,
            suffix: "flac".into(),
            ..Default::default()
        }
        .dressed()
    }

    #[test]
    fn taps_and_test_refs() {
        let all = [TapAction::PlayList, TapAction::PlayOne, TapAction::Queue, TapAction::PlayNext];
        assert_eq!(all.map(|a| tap(false, a)), [TapPlan::PlayList, TapPlan::PlayOne, TapPlan::Queue, TapPlan::PlayNext]);
        assert_eq!(tap(true, TapAction::Queue), TapPlan::Select);

        // Test ref parses.
        assert_eq!(test_ref("album:a:1".into()), TestRef::Album { id: "a:1".into() });
        assert_eq!(test_ref("search:dogs".into()), TestRef::Search { text: "dogs".into() });
        assert_eq!(test_ref("downloaded:x".into()), TestRef::DownloadedSong { id: "x".into() });
        assert_eq!(test_ref("downloaded:".into()), TestRef::Downloaded { index: 0 });
        assert_eq!(test_ref("downloaded:2".into()), TestRef::Downloaded { index: 2 });
        assert_eq!(test_ref("song".into()), TestRef::Nothing);
    }

    #[test]
    fn shuffle_spreads_artists_and_keeps_each_entry() {
        let songs = [("a", "A"), ("a", "A"), ("b", "B"), ("c", "B")].map(|(id, artist)| song(id, "t", artist, "b", "", 0));
        assert_eq!(plan_shuffle(&[], 1), ShufflePlan::Empty);
        assert_eq!(plan_shuffle(&songs[..1], 1), ShufflePlan::PlayerShuffle);
        assert_eq!(plan_shuffle(&songs[..2], 1), ShufflePlan::PlayerShuffle);
        let ShufflePlan::Order { mut order } = plan_shuffle(&songs, 9) else { panic!("expected a play order") };
        let artists: Vec<_> = order.iter().map(|&i| songs[i as usize].artist.as_str()).collect();
        assert!(artists.windows(2).all(|pair| pair[0] != pair[1]), "{artists:?}");
        order.sort_unstable();
        assert_eq!(order, [0, 1, 2, 3], "both entries of song a play once");

        let distinct: Vec<_> = (0..6).map(|i| song(&i.to_string(), "t", &format!("A{}", i % 2), "b", "", 0)).collect();
        assert_ne!(plan_shuffle(&distinct, 0), plan_shuffle(&distinct, 9), "the seed changes the order");
    }

    #[test]
    fn radio_starts_with_seed_once() {
        let (a, b, c) = (song("a", "t", "x", "y", "", 0), song("b", "t", "x", "y", "", 0), song("c", "t", "x", "y", "", 0));
        let provider = song("ext-deezer-song-1", "t", "x", "y", "", 0);
        assert_eq!(radio_queue(a.clone(), [a.clone(), provider.clone()], &[]), None);
        assert_eq!(radio_queue(a.clone(), [b.clone(), a.clone(), provider, c.clone()], &[]).unwrap(), [a, b, c]);
    }

}
