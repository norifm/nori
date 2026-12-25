//! A radio's songs, and autofill's: the artists near the seeds, each weighed by how near the sources say
//! it is and how lately it was heard, one song of each while there are artists enough, spread so that no
//! artist plays twice in a row. The core asks the sources; this weighs their answers against the index and
//! the history.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use nori_db as db;
use nori_model::model::Song;
use nori_model::{ItemKey, Keyed};
use rusqlite::{types::Value, Connection};

use super::{affinity, artist_key, instant, pool, spread, text, Among, Order, Rng};
use crate::browse::DAY_MS;

/// A seed's own artist weighs as much as the artist most similar to it.
const SEED: f64 = 1.0;
/// What a song named as similar adds to its artist's weight, at the top of its list.
const NAMED: f64 = 0.5;
/// An artist heard within this long is not wanted again so soon (mpd-sima's eight hours).
const ARTIST_LATELY_MS: i64 = 8 * 3_600_000;
/// The share of its weight an artist keeps when heard lately, skipped lately, or among the queue's last songs.
const HEARD: f64 = 0.4;
const SKIPPED: f64 = 0.15;
const QUEUED: f64 = 0.25;
/// A song heard within this long comes after its artist's others.
const SONG_LATELY_MS: i64 = 3 * DAY_MS;
/// The share of its weight a song heard lately keeps.
const STALE: f64 = 0.1;
/// Songs of one artist in one draw: the second only once every artist has one.
const PER_ARTIST: usize = 2;
/// An artist's songs read from the index to choose from.
const ARTIST_POOL: usize = 60;
/// An artist's radio plays its own artist once in this many songs.
const OWN_EVERY: usize = 3;

/// What the sources said is near the seeds.
#[derive(Debug, Default)]
pub struct Neighborhood {
    /// Artist (by [`artist_key`]) to how near it is.
    artists: HashMap<String, f64>,
    /// Whether a source named similar artists: songs named by other artists are then left out, as a
    /// source that knows no better names songs only alike in genre.
    knows_artists: bool,
    /// Lists of songs named as similar, each best first.
    named: Vec<Vec<Song>>,
    /// Songs whose surroundings in the index fill up a short draw.
    fill: Vec<String>,
    /// The artist an artist's radio is of: every [`OWN_EVERY`]th song is its own, outside the draw.
    own: Option<String>,
    /// The artist of the song a radio is of: what was heard or queued lately doesn't hold it back.
    chosen: Option<String>,
}

/// What a draw leaves out and follows on from.
pub struct Draw<'a> {
    pub count: usize,
    /// Never drawn: songs queued already or excluded by the caller.
    pub left_out: &'a HashSet<ItemKey>,
    /// Whether a song may be drawn at all, asked of each one considered.
    pub allowed: &'a dyn Fn(&Song) -> bool,
    /// The queue's last songs, the last playing just before: their artists are not wanted again so soon.
    pub tail: &'a [Song],
    pub seed: u64,
    pub now_ms: i64,
}

impl Neighborhood {
    /// Song `song` of the queue seeds autofill: its artist is near, and its surroundings fill up a short
    /// draw.
    pub fn seed(&mut self, song: &Song) {
        if let Some(k) = artist_key(song) {
            *self.artists.entry(k).or_default() += SEED;
        }
        self.fill_from(&song.id);
    }

    /// The radio is song `song`'s: seeded by it, its artist chosen.
    pub fn seed_song(&mut self, song: &Song) {
        self.seed(song);
        self.chosen = artist_key(song);
    }

    /// A short draw fills up from what surrounds song `id` in the index: its genre, artist and decade.
    pub fn fill_from(&mut self, id: &str) {
        self.fill.push(id.to_string());
    }

    /// The radio is artist `id`'s: every [`OWN_EVERY`]th song is its own, the songs between near it.
    pub fn seed_artist(&mut self, id: &str) {
        *self.artists.entry(id.to_string()).or_default() += SEED;
        self.own = Some(id.to_string());
    }

    /// A source's artists similar to a seed, by their library ids, best first, each with the source's
    /// score in any positive scale.
    pub fn similar_artists(&mut self, ranked: Vec<(String, f64)>) {
        let top = ranked.iter().map(|(_, s)| *s).fold(0.0, f64::max);
        if top <= 0.0 {
            return;
        }
        self.knows_artists = true;
        for (id, score) in ranked {
            *self.artists.entry(id).or_default() += score.max(0.0) / top;
        }
    }

    /// A source's songs similar to a seed, best first.
    pub fn similar_songs(&mut self, ranked: Vec<Song>) {
        self.named.push(ranked);
    }

    /// Up to `d.count` songs, from the index and the named songs.
    pub fn draw(mut self, c: &Connection, d: Draw) -> rusqlite::Result<Vec<Song>> {
        let mut rng = Rng::new(d.seed);
        let may = |s: &Song| !d.left_out.contains(&s.key()) && (d.allowed)(s);
        let songs_lately = songs_heard_since(c, d.now_ms - SONG_LATELY_MS)?;
        let mut named = self.named_by_artist(&may, &songs_lately);
        let mut artists = self.weighed(c, d.tail, d.now_ms)?;
        let mut own_songs = Vec::new();
        if let Some(own) = &self.own {
            artists.retain(|(k, _)| k != own);
            own_songs = named.remove(own).unwrap_or_default();
            own_songs.extend(artist_songs(c, own, &may, &mut rng, d.now_ms)?);
            let mut seen = HashSet::new();
            own_songs.retain(|s| seen.insert(s.key()));
            own_songs.truncate(d.count / OWN_EVERY);
        }
        let count = d.count - own_songs.len();
        let is_own = |s: &Song| self.own.is_some() && artist_key(s) == self.own;

        // Each round of artists in a weighted order without replacement (Efraimidis-Spirakis: the
        // largest `ln(u)/w` first).
        let mut slots: Vec<(usize, f64, usize)> = Vec::new();
        for round in 0..PER_ARTIST {
            slots.extend(artists.iter().enumerate().map(|(i, (_, w))| (round, rng.unit().ln() / w, i)));
        }
        slots.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));

        let mut taken: HashSet<ItemKey> = own_songs.iter().map(Keyed::key).collect();
        // Each artist's songs in the index, read when first wanted.
        let mut indexed: HashMap<usize, Vec<Song>> = HashMap::new();
        let mut out = Vec::with_capacity(count);
        for (_, _, i) in slots {
            if out.len() == count {
                break;
            }
            let key = &artists[i].0;
            let fresh = |s: &Song| may(s) && !taken.contains(&s.key());
            let mut pick = named.get_mut(key).and_then(|list| take_first(list, fresh));
            if pick.is_none() {
                let list = match indexed.entry(i) {
                    Entry::Occupied(e) => e.into_mut(),
                    Entry::Vacant(e) => e.insert(artist_songs(c, key, &may, &mut rng, d.now_ms)?),
                };
                pick = take_first(list, fresh);
            }
            if let Some(s) = pick {
                taken.insert(s.key());
                out.push(s);
            }
        }

        // Too few artists: what surrounds the seeds in the index (genre, artist, decade).
        for seed in &self.fill {
            if out.len() >= count {
                break;
            }
            for s in instant(c, seed, count * 2, rng.next_u64(), d.now_ms)?.into_iter().skip(1) {
                if out.len() == count {
                    break;
                }
                if may(&s) && !is_own(&s) && taken.insert(s.key()) {
                    out.push(s);
                }
            }
        }
        Ok(every_nth(spread(out, &mut rng, d.tail.last()), own_songs, OWN_EVERY))
    }

    /// The named songs by artist, best first and those heard lately last; their artists gain weight, and
    /// with similar artists known, songs of others are dropped.
    fn named_by_artist(&mut self, may: &dyn Fn(&Song) -> bool, lately: &HashSet<String>) -> HashMap<String, Vec<Song>> {
        let mut by_artist: HashMap<String, Vec<Song>> = HashMap::new();
        let mut seen = HashSet::new();
        for list in std::mem::take(&mut self.named) {
            let n = list.len() as f64;
            for (i, s) in list.into_iter().enumerate() {
                // A song of no artist is its own.
                let k = artist_key(&s).unwrap_or_else(|| format!("\0{}", s.id));
                if self.knows_artists && !self.artists.contains_key(&k) {
                    continue;
                }
                *self.artists.entry(k.clone()).or_default() += NAMED * (n - i as f64) / n;
                if may(&s) && seen.insert(s.key()) {
                    by_artist.entry(k).or_default().push(s);
                }
            }
        }
        for list in by_artist.values_mut() {
            // Stable: the source's order otherwise.
            list.sort_by_key(|s| lately.contains(&s.id));
        }
        by_artist
    }

    /// The artists and their weights after what was heard and queued lately, in a fixed order.
    fn weighed(&self, c: &Connection, tail: &[Song], now_ms: i64) -> rusqlite::Result<Vec<(String, f64)>> {
        let lately = artists_heard_since(c, now_ms - ARTIST_LATELY_MS)?;
        let queued: HashSet<String> = tail.iter().filter_map(artist_key).collect();
        let mut artists: Vec<(String, f64)> = self
            .artists
            .iter()
            .map(|(k, &w)| {
                if self.chosen.as_ref() == Some(k) {
                    return (k.clone(), w);
                }
                let heard = match lately.get(k) {
                    Some(true) => SKIPPED,
                    Some(false) => HEARD,
                    None => 1.0,
                };
                (k.clone(), w * heard * if queued.contains(k) { QUEUED } else { 1.0 })
            })
            .filter(|(_, w)| *w > 0.0)
            .collect();
        artists.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(artists)
    }
}

/// `name` as names are matched across sources: lower case, Latin letters without accents, "&" read as
/// "and", a leading "The" and all punctuation dropped.
pub fn name_key(name: &str) -> String {
    let spaced = crate::search::folded(name).replace('&', " and ");
    let words: Vec<&str> = spaced.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    match words.split_first() {
        Some((&"the", rest)) if !rest.is_empty() => rest.join(" "),
        _ => words.join(" "),
    }
}

/// The library's artists by name ([`name_key`]), to find those another source names.
pub struct LibraryArtists(HashMap<String, String>);

impl LibraryArtists {
    pub fn read(c: &Connection) -> rusqlite::Result<LibraryArtists> {
        let songs = super::songs(c)?;
        let sql = format!("SELECT DISTINCT i.artist, i.artist_id FROM items i WHERE {songs} AND i.artist_id IS NOT NULL");
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut by_name: HashMap<String, String> = HashMap::new();
        for (name, id) in db::decoded(rows, "artists")? {
            by_name.entry(name_key(&name)).or_insert(id);
        }
        Ok(LibraryArtists(by_name))
    }

    /// The id of the artist named `name`, if the library has one.
    pub fn named(&self, name: &str) -> Option<&str> {
        self.0.get(&name_key(name)).map(String::as_str)
    }
}

/// A recording a source named, to find in the library.
pub struct Recording {
    pub music_brainz_id: String,
    pub artist: String,
    pub title: String,
}

/// The library's songs of each of `lists`, in their order, each found by its MusicBrainz id or else by
/// its artist and title ([`name_key`]); those the library lacks left out. All lists at once: no index
/// has the MusicBrainz ids, so finding them reads every song.
pub fn songs_of(c: &Connection, lists: &[&[Recording]]) -> rusqlite::Result<Vec<Vec<Song>>> {
    let recordings = || lists.iter().copied().flatten();
    let by_id = |index: &str, cond: &str, args: Vec<Value>, order: &str| -> rusqlite::Result<Vec<Song>> {
        if args.is_empty() {
            return Ok(Vec::new());
        }
        let marks = (1..=args.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let songs = super::songs(c)?;
        let sql = format!("SELECT {} FROM items i {index} WHERE {songs} AND {cond} IN ({marks}) {order}", db::items::SONG);
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| db::items::song(r, 0))?;
        db::decoded(rows, "recordings")
    };
    let mbids = recordings().map(|r| Value::Text(r.music_brainz_id.clone())).collect();
    let found_by_id: HashMap<String, Song> = by_id("", "i.music_brainz_id", mbids, "")?.into_iter().filter_map(|s| Some((s.music_brainz_id.clone()?, s))).collect();
    let titles = recordings().map(|r| Value::Blob(db::natural_key(&r.title))).collect();
    let mut by_name: HashMap<(String, String), Song> = HashMap::new();
    // The planner, without ANALYZE data, would read every song. `kind=2` as the index has it, so it can always
    // be used; in the order of the ids, so of an artist's songs of one title the same is always taken.
    for s in by_id("INDEXED BY items_title_key", "i.kind=2 AND i.title_key", titles, "ORDER BY i.server, i.id")? {
        by_name.entry((name_key(&s.artist), name_key(&s.title))).or_insert(s);
    }
    let found = |r: &Recording| found_by_id.get(&r.music_brainz_id).or_else(|| by_name.get(&(name_key(&r.artist), name_key(&r.title)))).cloned();
    Ok(lists.iter().map(|list| list.iter().filter_map(found).collect()).collect())
}

/// `others` with one of `own` after each `n - 1` of them; the rest of `own` last.
fn every_nth(others: Vec<Song>, own: Vec<Song>, n: usize) -> Vec<Song> {
    let mut own = own.into_iter();
    let mut out = Vec::with_capacity(others.len() + own.len());
    for (i, s) in others.into_iter().enumerate() {
        out.push(s);
        if (i + 1) % (n - 1) == 0 {
            out.extend(own.next());
        }
    }
    out.extend(own);
    out
}

/// The first of `list` that `fits`, taken out of it.
fn take_first(list: &mut Vec<Song>, fits: impl Fn(&Song) -> bool) -> Option<Song> {
    let at = list.iter().position(fits)?;
    Some(list.remove(at))
}

/// Artist `id`'s songs in the index in the order a draw takes them: the better liked and the longer
/// unheard the sooner, never one excluded from mixes, only those that `may`.
fn artist_songs(c: &Connection, id: &str, may: &dyn Fn(&Song) -> bool, rng: &mut Rng, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let cands = pool(c, Among::Found, "i.artist_id=?1", vec![text(id)], Order::Shuffled(rng.next_u64()), ARTIST_POOL, now_ms)?;
    let mut keyed: Vec<(f64, Song)> = cands
        .into_iter()
        .filter(|c| may(&c.song))
        .map(|c| {
            let stale = if c.last_played_ms > now_ms - SONG_LATELY_MS { STALE } else { 1.0 };
            (rng.unit().ln() / (affinity(c.taste, c.skips) * stale), c.song)
        })
        .collect();
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(keyed.into_iter().map(|(_, s)| s).collect())
}

/// Artists of songs heard since `since_ms`, by id, and whether one of their songs was skipped then.
fn artists_heard_since(c: &Connection, since_ms: i64) -> rusqlite::Result<HashMap<String, bool>> {
    let sql = concat!(
        "SELECT i.artist_id, max(p.skipped) FROM plays p JOIN items i ON i.server=p.server AND i.kind=2 AND i.id=p.song_id
         WHERE p.server ",
        db::in_mixes!(),
        " AND p.started_ms>=?1 AND i.artist_id IS NOT NULL GROUP BY 1"
    );
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map([since_ms], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))?;
    db::decoded(rows, "artists heard").map(|v| v.into_iter().collect())
}

/// Ids of the songs heard since `since_ms`.
fn songs_heard_since(c: &Connection, since_ms: i64) -> rusqlite::Result<HashSet<String>> {
    let sql = concat!("SELECT DISTINCT song_id FROM plays WHERE server ", db::in_mixes!(), " AND started_ms>=?1");
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map([since_ms], |r| r.get::<_, String>(0))?;
    db::decoded(rows, "songs heard").map(|v| v.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::{song, DAY, NOW};
    use crate::history::record;

    /// An index of artists "A" to "H" (ids `ar-a` ...), five songs each (`a0` ... `a4`), Jazz of the 60s.
    fn library() -> Connection {
        let mut c = db::open("", "t").unwrap();
        let songs: Vec<Song> = ('a'..='h').flat_map(|a| (0..5).map(move |i| song(&format!("{a}{i}"), "t", &a.to_uppercase().to_string(), &format!("{a}-album"), "Jazz", 1962))).collect();
        db::index(&mut c, &[], &[], &songs).unwrap();
        c
    }

    fn draw(n: Neighborhood, c: &Connection, count: usize, left_out: &[&str], tail: &[Song], seed: u64) -> Vec<Song> {
        let left_out: HashSet<ItemKey> = left_out.iter().map(|id| ItemKey::own(*id)).collect();
        n.draw(c, Draw { count, left_out: &left_out, allowed: &|_| true, tail, seed, now_ms: NOW }).unwrap()
    }

    fn artists(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|s| s.artist.as_str()).collect()
    }

    /// Seeded by "a0", with artists B to G similar to it, best first.
    fn near_a() -> Neighborhood {
        let mut n = Neighborhood::default();
        n.seed(&song("a0", "t", "A", "a-album", "Jazz", 1962));
        n.similar_artists(["b", "c", "d", "e", "f", "g"].iter().enumerate().map(|(i, a)| (format!("ar-{a}"), 6.0 - i as f64)).collect());
        n
    }

    #[test]
    fn one_song_per_artist_while_there_are_artists_enough() {
        let c = library();
        for seed in 0..30 {
            let got = draw(near_a(), &c, 5, &["a0"], &[], seed);
            let mut by = artists(&got);
            assert_eq!(by.len(), 5, "seed {seed}");
            by.sort();
            by.dedup();
            assert_eq!(by.len(), 5, "seed {seed}: {:?}", artists(&got));
            assert!(!got.iter().any(|s| s.artist == "H"), "H is not near A");
        }
        // More songs than near artists: a second of each, never a far artist, and no artist twice in a row.
        let got = draw(near_a(), &c, 12, &["a0"], &[], 3);
        assert_eq!(got.len(), 12);
        assert!(got.windows(2).all(|w| w[0].artist != w[1].artist), "{:?}", artists(&got));
        assert!(!got.iter().any(|s| s.artist == "H"));
        assert_eq!(draw(near_a(), &c, 12, &["a0"], &[], 3).iter().map(|s| &s.id).collect::<Vec<_>>(), got.iter().map(|s| &s.id).collect::<Vec<_>>(), "the same draw for the same seed");
    }

    /// How often each artist is among the first two drawn near A, over many draws.
    fn firsts(c: &Connection, tail: &[Song], now_ms: i64) -> HashMap<String, usize> {
        let mut count: HashMap<String, usize> = HashMap::new();
        let left_out = HashSet::from([ItemKey::own("a0")]);
        for seed in 0..400 {
            for s in near_a().draw(c, Draw { count: 2, left_out: &left_out, allowed: &|_| true, tail, seed, now_ms }).unwrap() {
                *count.entry(s.artist).or_default() += 1;
            }
        }
        count
    }

    #[test]
    fn the_nearest_artists_and_those_not_heard_lately_come_first() {
        let base = firsts(&library(), &[], NOW);
        assert!(base["B"] > base["G"] * 2, "{base:?}");

        let b1 = song("b1", "t", "B", "b-album", "Jazz", 1962);
        let mut heard = library();
        record(&mut heard, &b1, NOW - 3_600_000, 200_000, 0, NOW).unwrap();
        let after_heard = firsts(&heard, &[], NOW);
        assert!(after_heard["B"] * 4 < base["B"] * 3, "{after_heard:?} {base:?}");
        let mut skipped = library();
        record(&mut skipped, &b1, NOW - 3_600_000, 5_000, 0, NOW).unwrap();
        let after_skip = firsts(&skipped, &[], NOW);
        assert!(after_skip.get("B").copied().unwrap_or(0) * 2 < after_heard["B"], "{after_skip:?} {after_heard:?}");
        let queued = firsts(&library(), std::slice::from_ref(&b1), NOW);
        assert!(queued["B"] * 4 < base["B"] * 3, "{queued:?} {base:?}");

        let day_later = firsts(&heard, &[], NOW + DAY);
        assert!(day_later["B"] * 10 > base["B"] * 9, "forgotten a day later: {day_later:?} {base:?}");
    }

    #[test]
    fn a_songs_radio_plays_its_artist_whatever_was_heard_lately() {
        let a0 = song("a0", "t", "A", "a-album", "Jazz", 1962);
        let mut heard = library();
        record(&mut heard, &song("a1", "t", "A", "a-album", "Jazz", 1962), NOW - 3_600_000, 5_000, 0, NOW).unwrap();
        let near = || {
            let mut n = Neighborhood::default();
            n.seed_song(&a0);
            n.similar_artists(["b", "c", "d", "e", "f", "g"].iter().enumerate().map(|(i, a)| (format!("ar-{a}"), 6.0 - i as f64)).collect());
            n
        };
        for seed in 0..20 {
            let sorted = |got: Vec<Song>| {
                let mut a: Vec<String> = got.into_iter().map(|s| s.artist).collect();
                a.sort();
                a
            };
            let after_heard = sorted(draw(near(), &heard, 4, &["a0"], std::slice::from_ref(&a0), seed));
            let unheard = sorted(draw(near(), &library(), 4, &["a0"], &[], seed));
            assert_eq!(after_heard, unheard, "A weighs as if neither heard nor queued, seed {seed}");
        }
    }

    #[test]
    fn an_artists_radio_plays_the_artist_every_third_song() {
        // A was heard just now, which holds an artist back anywhere else.
        let mut c = library();
        record(&mut c, &song("a1", "t", "A", "a-album", "Jazz", 1962), NOW - 60_000, 200_000, 0, NOW).unwrap();
        let first = song("a0", "t", "A", "a-album", "Jazz", 1962);
        for seed in 0..20 {
            let mut n = Neighborhood::default();
            n.seed_artist("ar-a");
            n.similar_artists(["b", "c", "d", "e", "f", "g"].iter().enumerate().map(|(i, a)| (format!("ar-{a}"), 6.0 - i as f64)).collect());
            let got = draw(n, &c, 12, &["a0"], std::slice::from_ref(&first), seed);
            let own: Vec<usize> = got.iter().enumerate().filter(|(_, s)| s.artist == "A").map(|(i, _)| i).collect();
            assert_eq!(own, [2, 5, 8, 11], "seed {seed}: {:?}", artists(&got));
            assert!(got.windows(2).all(|w| w[0].artist != w[1].artist), "seed {seed}: {:?}", artists(&got));
        }
    }

    #[test]
    fn named_songs_are_their_artists_choice_within_the_neighborhood() {
        let c = library();
        let named = vec![song("x1", "t", "Stranger", "x-album", "Jazz", 1962), song("b3", "t", "B", "b-album", "Jazz", 1962), song("h2", "t", "H", "h-album", "Jazz", 1962)];
        let mut n = near_a();
        n.similar_songs(named.clone());
        let got = draw(n, &c, 6, &["a0"], &[], 1);
        assert!(got.iter().any(|s| s.id == "b3"), "B's named song is B's pick: {:?}", got.iter().map(|s| &s.id).collect::<Vec<_>>());
        assert!(!got.iter().any(|s| s.artist == "Stranger" || s.artist == "H"), "not near A by the artists' source");

        // Without similar artists the named songs make the neighborhood.
        let mut n = Neighborhood::default();
        n.seed(&song("a0", "t", "A", "a-album", "Jazz", 1962));
        n.similar_songs(named);
        let got = draw(n, &c, 4, &["a0"], &[], 1);
        let ids: Vec<&str> = got.iter().map(|s| s.id.as_str()).collect();
        assert!(["b3", "h2", "x1"].iter().all(|id| ids.contains(id)), "{ids:?}");
    }

    #[test]
    fn names_match_across_sources() {
        assert_eq!(name_key("The Beatles"), name_key("beatles"));
        assert_eq!(name_key("Simon & Garfunkel"), name_key("Simon and Garfunkel"));
        assert_eq!(name_key("Björk"), name_key("Bjork"));
        assert_eq!(name_key("AC/DC"), name_key("AC DC"));
        assert_eq!(name_key("The The"), "the", "a name that is only \"The\" keeps it");
        assert_ne!(name_key("Air"), name_key("Aire"));

        let mut c = library();
        let mut sigur = song("sr1", "Svefn-g-englar", "Sigur Rós", "s-album", "Post-rock", 1999);
        sigur.music_brainz_id = Some("mb-svefn".into());
        db::index(&mut c, &[], &[], &[sigur, song("tb1", "Dogs", "The Band", "tb-album", "Rock", 1970)]).unwrap();
        let artists = LibraryArtists::read(&c).unwrap();
        assert_eq!(["sigur ros", "Band", "Nobody"].map(|n| artists.named(n)), [Some("ar-sigur rós"), Some("ar-the band"), None]);

        let recording = |mbid: &str, artist: &str, title: &str| Recording { music_brainz_id: mbid.into(), artist: artist.into(), title: title.into() };
        let wanted = [recording("mb-other", "Band", "dogs"), recording("mb-svefn", "Elsewhere", "Renamed"), recording("mb-none", "Nobody", "Dogs")];
        let found = |c: &Connection, lists: &[&[Recording]]| songs_of(c, lists).unwrap().into_iter().map(|l| l.into_iter().map(|s| s.id).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(found(&c, &[&wanted]), [["tb1", "sr1"]], "by artist and title, by MusicBrainz id, and not the same title by another artist");
        assert_eq!(found(&c, &[&wanted[1..], &[], &wanted[..1]]), [vec!["sr1"], vec![], vec!["tb1"]], "each list its own");

        // Two of one title, indexed last first: the first by id. With another source's songs in the mixes too.
        db::index(&mut c, &[], &[], &[song("tb0", "Dogs", "The Band", "live", "Rock", 1971)]).unwrap();
        assert_eq!(found(&c, &[&wanted[..1]]), [["tb0"]]);
        c.execute("INSERT INTO temp.sources(server, mixes) SELECT 'm', 1", []).unwrap();
        assert_eq!(found(&c, &[&wanted[..1]]), [["tb0"]]);
    }

    #[test]
    fn a_small_neighborhood_fills_up_from_the_seeds_surroundings() {
        let c = library();
        let mut n = Neighborhood::default();
        n.seed(&song("a0", "t", "A", "a-album", "Jazz", 1962));
        let got = draw(n, &c, 10, &["a0", "a1"], &[], 5);
        assert_eq!(got.len(), 10);
        assert!(got.iter().all(|s| s.id != "a0" && s.id != "a1"), "left out");
        assert!(got.iter().filter(|s| s.artist == "A").count() <= 4, "A's own songs, then its genre's: {:?}", artists(&got));
    }
}
