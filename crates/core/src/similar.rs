//! What a radio and autofill play: the sources' artists and songs like the seeds, drawn from the index
//! around them (nori-library's `mixes::radio`).

use std::collections::HashSet;

use futures_util::future::join_all;
use nori_library::mixes::radio::{Draw, Neighborhood};

use crate::autofill::seed_now;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::{db, ItemKey, Keyed, Song};

/// Songs a source is asked for as like one seed.
const ASKED: i32 = 50;

/// What a radio follows on from.
pub(crate) enum Seed {
    Song(Box<Song>),
    /// An artist of this client's source, by its id.
    Artist(String),
}

/// What a source said is like one seed: its artists by library id with a score, and its songs.
struct Said {
    artists: Vec<(String, f64)>,
    songs: Vec<Song>,
    /// The first failure asking, if any.
    failed: Option<crate::transport::NetError>,
}

impl Client {
    /// Up to `count` songs near `seeds`, none of `left_out`, the artists of `tail` (the queue's last
    /// songs, the latest last) not so soon again; provider songs only with `remote`. A source's failure
    /// only when nothing could be drawn.
    pub(crate) async fn near(&self, seeds: &[Seed], count: usize, left_out: &HashSet<ItemKey>, tail: &[Song], remote: bool) -> NetResult<Vec<Song>> {
        let said = join_all(seeds.iter().map(|s| self.like(s))).await;
        let mut n = Neighborhood::default();
        let mut failed = None;
        for (seed, said) in seeds.iter().zip(said) {
            match seed {
                Seed::Song(s) => n.seed(s),
                Seed::Artist(id) => {
                    n.seed_artist(id);
                    if let Some(s) = self.core.most_played_of_artist(id) {
                        n.fill_from(&s.id);
                    }
                }
            }
            n.similar_artists(said.artists);
            n.similar_songs(said.songs.into_iter().filter(|s| remote || !s.is_provider()).collect());
            failed = failed.or(said.failed);
        }
        let draw = Draw { count, left_out, tail, seed: seed_now(), now_ms: db::now_ms() };
        let drawn = n.draw(&self.core.db.lock(), draw)?;
        match failed {
            Some(e) if drawn.is_empty() => Err(e),
            _ => Ok(drawn),
        }
    }

    /// What the seed's source says is like it.
    async fn like(&self, seed: &Seed) -> Said {
        let (key, artist, songs) = match seed {
            Seed::Song(s) => (s.key(), s.artist_id.clone().filter(|a| !a.is_empty()), Read::SimilarSongs { id: s.id.clone(), count: ASKED }),
            Seed::Artist(id) => (ItemKey::own(id), Some(id.clone()), Read::SimilarToArtist { id: id.clone(), count: ASKED }),
        };
        let source = self.other_source(&key).ok().flatten();
        let client: &Client = source.as_deref().unwrap_or(self);
        let artists = async {
            match artist {
                Some(id) => client.cached_or_fetched(Read::SimilarArtists { id }).await,
                None => Ok(None),
            }
        };
        let (artists, songs) = futures_util::future::join(artists, self.first_in_source(&key, songs)).await;
        let mut failed = None;
        let artists = match artists {
            Ok(Some(Page::About { v })) => {
                let library: Vec<String> = v.similar.into_iter().filter(|a| !a.is_provider()).map(|a| a.id).collect();
                let n = library.len();
                library.into_iter().enumerate().map(|(i, id)| (id, (n - i) as f64)).collect()
            }
            Ok(_) => Vec::new(),
            Err(e) => {
                crate::alog::info(&format!("similar artists: {e}"));
                failed = Some(e);
                Vec::new()
            }
        };
        let songs = match songs {
            Ok(p) => p.songs(),
            Err(e) => {
                crate::alog::info(&format!("similar songs: {e}"));
                failed = failed.or(Some(e));
                Vec::new()
            }
        };
        Said { artists, songs, failed }
    }
}
