//! Mixes from the local index and the taste model. SQL narrows the index to a pool of a few times
//! `limit`, which alone is parsed, scored and sampled. Everything random derives from `seed`; SQLite's
//! `random()` cannot be seeded, so pools are ordered by a seeded permutation of `rowid`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Deref;

use nori_db as db;
use nori_model::model::Song;
use nori_model::{ItemKey, Keyed};
use rusqlite::{types::Value, Connection, OptionalExtension};

use crate::browse::DAY_MS;
use crate::history;

/// The "For you" row built on these draws.
pub mod board;
/// What a radio and autofill play: artists near the seeds.
pub mod radio;


/// splitmix64: tiny, no state to warm up, good enough to shuffle music.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// In (0, 1], so its logarithm is finite.
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) + 1) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

const LCG_P: i64 = 2_147_483_647;

/// An `ORDER BY` term that is a seeded permutation of `rowid` (a bijection modulo a prime), and its two parameters.
/// `a` and `b` are the 1-based numbers of those parameters in the statement.
pub fn shuffled_order(rowid: &str, a: usize, b: usize) -> String {
    format!("(({rowid} % {LCG_P}) * ?{a} + ?{b}) % {LCG_P}")
}

pub fn shuffled_params(seed: u64) -> [Value; 2] {
    let mut r = Rng::new(seed);
    [Value::Integer(1 + (r.next_u64() % (LCG_P as u64 - 1)) as i64), Value::Integer((r.next_u64() % LCG_P as u64) as i64)]
}

/// The songs of the profile's sources that have mixes ([`db::IN_MIXES`]); `likelihood` keeps the planner
/// (without ANALYZE data) on the expression indexes.
pub const SONGS: &str = concat!("i.server ", db::in_mixes!(), " AND likelihood(i.kind=2, 0.9)");

/// Keep the same server IDs in mixes, radio and smart playlists as in Songs.
/// Ignore an old selection while its sources are being opened or reindexed.
pub(crate) fn songs(c: &Connection) -> rusqlite::Result<std::borrow::Cow<'static, str>> {
    use db::items::{copy_revisions, CopyView};
    let Some(view) = CopyView::saved(c)?.filter(|v| v.matched > 0) else { return Ok(SONGS.into()) };
    let mut members = view.members.clone();
    let read = db::Undecodable::new(db::SONG_REVISION).kept(copy_revisions(c, &mut members))?;
    if read.is_none() || members != view.members {
        return Ok(SONGS.into());
    }
    let mut local = Vec::new();
    let mut active = c.prepare_cached("SELECT EXISTS(SELECT 1 FROM temp.sources WHERE server=?1 AND mixes)")?;
    for member in &members {
        let Some(id) = &member.source else { return Ok(SONGS.into()) };
        if !active.query_row([id], |r| r.get::<_, bool>(0))? {
            return Ok(SONGS.into());
        }
        if member.device {
            local.push(format!("'{}'", id.replace('\'', "''")));
        }
    }
    let devices = local.join(", ");
    match view.local_rows() {
        Some(rows) => Ok(format!("{SONGS} AND (i.server NOT IN ({devices}) OR {rows})").into()),
        // Omit fully mirrored members from the source lookup itself.
        None => Ok(format!("i.server IN (SELECT sid() UNION ALL SELECT server FROM temp.sources WHERE mixes AND server NOT IN ({devices})) AND likelihood(i.kind=2, 0.9)").into()),
    }
}

struct Cand {
    song: Song,
    plays: u32,
    skips: u32,
    taste: f64,
    /// 0 for never.
    last_played_ms: i64,
    /// [`tier`], under [`Order::Tiers`].
    tier: u8,
}

enum Order {
    Shuffled(u64),
    /// By [`tier`], each shuffled.
    Tiers(u64),
    Taste,
    /// The least liked first.
    Disliked,
    Plays,
    /// By the server's count of plays.
    Counted,
}

/// Where [`pool`] looks for its songs.
#[derive(Clone, Copy)]
enum Among {
    /// Among those played: `song_stats`, which is small.
    Played,
    /// By an index that has what is asked for (an artist, a decade, the starred).
    Found,
    /// By checking each song of the profile, in the order [`Among::each`] found best.
    Each(&'static str),
}

impl Among {
    /// For the songs of the profile that match `cond`.
    fn each(c: &Connection, cond: &str) -> rusqlite::Result<Among> {
        Ok(Among::Each(db::items::read_through(c, &format!("{} AND {cond}", songs(c)?))?))
    }
}

/// [`Among::Played`]'s tables. CROSS JOIN pins the order: without ANALYZE data the planner starts from the
/// library, and reads all of it for the few songs played.
pub const PLAYED: &str = concat!("song_stats s CROSS JOIN items i ON s.server ", db::in_mixes!(), " AND i.server=s.server AND i.kind=2 AND i.id=s.song_id");

/// Up to `n` songs matching `cond` (which numbers its own parameters from ?1), never an excluded one.
fn pool(c: &Connection, among: Among, cond: &str, mut args: Vec<Value>, order: Order, n: usize, now_ms: i64) -> rusqlite::Result<Vec<Cand>> {
    let items = match among {
        Among::Played => PLAYED,
        Among::Found => "items i",
        Among::Each(items) => items,
    };
    let stats = if matches!(among, Among::Played) { "" } else { "LEFT JOIN song_stats s ON s.server=i.server AND s.song_id=i.id" };
    let tier = if matches!(order, Order::Tiers(_)) { tier() } else { "0".into() };
    let order = match order {
        Order::Shuffled(seed) | Order::Tiers(seed) => {
            args.extend(shuffled_params(seed));
            // A column's number, not the expression again.
            let first = if matches!(order, Order::Tiers(_)) { "5, " } else { "" };
            format!("{first}{}", shuffled_order("i.rowid", args.len() - 1, args.len()))
        }
        Order::Taste => "s.taste DESC, i.rowid".to_string(),
        Order::Disliked => "s.taste, i.rowid".to_string(),
        Order::Counted => "i.play_count DESC, i.rowid".to_string(),
        Order::Plays => "s.plays DESC, s.heard_ms_total DESC, i.rowid".to_string(),
    };
    args.push(Value::Integer(n as i64));
    let songs = songs(c)?;
    let sql = format!(
        "SELECT coalesce(s.plays,0), coalesce(s.skips,0), coalesce(s.taste,0), coalesce(s.last_played_ms,0), {tier}, {} FROM {items} {stats}
         WHERE {songs} AND {cond} AND NOT EXISTS(SELECT 1 FROM mix_excluded e WHERE e.server=i.server AND e.song_id=i.id) ORDER BY {order} LIMIT ?{}",
        db::items::SONG,
        args.len()
    );
    let mut st = c.prepare_cached(&sql)?;
    let mut rows = st.query(rusqlite::params_from_iter(args))?;
    let mut out = Vec::new();
    let mut left = db::Undecodable::new("mix candidates");
    while let Some(r) = rows.next()? {
        let read = || -> rusqlite::Result<Cand> {
            let song = db::items::song(r, 5)?;
            let taste = history::taste(&song, r.get(2)?, now_ms);
            Ok(Cand { song, plays: r.get(0)?, skips: r.get(1)?, taste, last_played_ms: r.get(3)?, tier: r.get(4)? })
        };
        out.extend(left.kept(read())?);
    }
    Ok(out)
}

fn artist_key(s: &Song) -> Option<String> {
    match s.artist_id.as_deref() {
        Some(id) if !id.is_empty() => Some(id.to_string()),
        _ => (!s.artist.is_empty()).then(|| s.artist.to_lowercase()),
    }
}

fn album_key(s: &Song) -> Option<String> {
    match s.album_id.as_deref() {
        Some(id) if !id.is_empty() => Some(id.to_string()),
        _ => (!s.album.is_empty()).then(|| format!("{}\0{}", s.artist, s.album).to_lowercase()),
    }
}

/// `cands`, each once, in a weighted random order (Efraimidis-Spirakis: the largest `ln(u)/w` first).
fn weighted_order(cands: Vec<(Song, f64)>, rng: &mut Rng) -> impl Iterator<Item = Song> {
    let mut seen = HashSet::new();
    let mut keyed: Vec<(f64, Song)> = cands.into_iter().filter(|(s, _)| seen.insert(s.key())).map(|(s, w)| (rng.unit().ln() / w.max(1e-6), s)).collect();
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
    keyed.into_iter().map(|(_, s)| s)
}

/// Weighted sampling without replacement ([`weighted_order`]), at most
/// `per_artist` songs of one artist so that one discography cannot fill a mix.
fn sample(cands: Vec<(Song, f64)>, limit: usize, per_artist: usize, rng: &mut Rng) -> Vec<Song> {
    let mut by_artist: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(limit.min(cands.len()));
    for s in weighted_order(cands, rng) {
        if out.len() == limit {
            break;
        }
        if let Some(k) = artist_key(&s) {
            let n = by_artist.entry(k).or_default();
            if *n >= per_artist {
                continue;
            }
            *n += 1;
        }
        out.push(s);
    }
    out
}

/// A seeded shuffle keeping one artist's songs apart, and when it can one album's and the artist of two
/// songs back; `after` plays just before. The artist with most songs left is forced once postponing it
/// would make a collision certain; otherwise the next fitting song of a plain shuffle is taken.
pub(crate) fn spread(songs: Vec<Song>, rng: &mut Rng, after: Option<&Song>) -> Vec<Song> {
    let order = spread_order(&songs, rng, after);
    let mut slots: Vec<Option<Song>> = songs.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

#[cfg(test)]
thread_local! {
    /// Songs [`spread_order`] looked at on this thread: its work, counted for a test.
    static LOOKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts `n` songs looked at ([`LOOKED`]); nothing outside tests.
fn counted(_n: usize) {
    #[cfg(test)]
    LOOKED.with(|l| l.set(l.get() + _n));
}

/// [`spread`] as positions in `songs`, for a caller that holds the songs already.
pub(crate) fn spread_order(songs: &[Song], rng: &mut Rng, after: Option<&Song>) -> Vec<usize> {
    let n = songs.len();
    let mut shuffled: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        shuffled.swap(i, rng.below(i + 1));
    }
    let songs: Vec<&Song> = shuffled.iter().map(|&i| &songs[i]).collect();
    let (mut artists, mut albums): (HashMap<String, usize>, HashMap<String, usize>) = (HashMap::new(), HashMap::new());
    let number = |map: &mut HashMap<String, usize>, key: Option<String>, i: usize| {
        // No name: not the same as anything.
        let key = key.unwrap_or_else(|| format!("\0{i}"));
        let next = map.len();
        *map.entry(key).or_insert(next)
    };
    let artist_of: Vec<usize> = songs.iter().enumerate().map(|(i, s)| number(&mut artists, artist_key(s), i)).collect();
    let album_of: Vec<usize> = songs.iter().enumerate().map(|(i, s)| number(&mut albums, album_key(s), i)).collect();
    let mut queues: Vec<VecDeque<usize>> = vec![VecDeque::new(); artists.len()];
    for (i, &a) in artist_of.iter().enumerate() {
        queues[a].push_back(i);
    }
    let mut last_artist = after.and_then(artist_key).and_then(|k| artists.get(&k).copied());
    let mut last_album = after.and_then(album_key).and_then(|k| albums.get(&k).copied());
    let mut prev_artist = None;

    // How many artists have each number of songs left, and the largest such number.
    let mut have = vec![0usize; n + 1];
    for q in &queues {
        have[q.len()] += 1;
    }
    let mut most = queues.iter().map(VecDeque::len).max().unwrap_or(0);

    let mut slots: Vec<Option<usize>> = shuffled.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(n);
    let mut start = 0;
    for left in (1..=n).rev() {
        // More than half of what is left makes the dominant artist unique, so the scan runs only then.
        let dominant = if most * 2 > left {
            counted(queues.len());
            (0..queues.len()).max_by_key(|&a| queues[a].len())
        } else {
            None
        };
        let pick = if let Some(d) = dominant.filter(|&d| Some(d) != last_artist) {
            queues[d][0]
        } else {
            let (mut fits, mut looked) = (None, 0);
            for i in start..n {
                counted(1);
                if slots[i].is_none() {
                    continue;
                }
                let a = Some(artist_of[i]);
                if a != last_artist {
                    if a != prev_artist && Some(album_of[i]) != last_album {
                        fits = Some(i);
                        break;
                    }
                    fits = fits.or(Some(i));
                }
                looked += 1;
                // The nice-to-haves are not worth a quadratic scan of a long queue.
                if looked >= 24 && fits.is_some() {
                    break;
                }
            }
            fits.unwrap_or(start)
        };
        let a = artist_of[pick];
        if let Some(p) = queues[a].iter().position(|&i| i == pick) {
            counted(p + 1);
            let c = queues[a].len();
            queues[a].remove(p);
            have[c] -= 1;
            have[c - 1] += 1;
            while most > 0 && have[most] == 0 {
                most -= 1;
            }
        }
        out.extend(slots[pick].take());
        (prev_artist, last_artist, last_album) = (last_artist, Some(a), Some(album_of[pick]));
        while start < n && slots[start].is_none() {
            start += 1;
        }
    }
    out
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

/// Songs the user likes and has not heard in the last three days. Empty until there is some history, a star or a rating.
pub fn quick_picks(c: &Connection, limit: usize, seed: u64, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let mut rng = Rng::new(seed);
    let rested = || vec![Value::Integer(now_ms - 3 * DAY_MS)];
    let mut cands = pool(c, Among::Played, "s.last_played_ms<?1 AND s.taste>0", rested(), Order::Taste, (limit * 4).max(100), now_ms)?;
    // Two statements because each can only use its own partial index.
    cands.extend(pool(c, Among::Found, "i.starred=1 AND coalesce(s.last_played_ms,0)<?1", rested(), Order::Shuffled(rng.next_u64()), limit * 2, now_ms)?);
    cands.extend(pool(c, Among::Found, "i.user_rating>=4 AND coalesce(s.last_played_ms,0)<?1", rested(), Order::Shuffled(rng.next_u64()), limit * 2, now_ms)?);
    let picked = sample(cands.into_iter().filter(|c| c.taste > 0.0).map(|c| (c.song, c.taste)).collect(), limit, (limit / 5).max(2), &mut rng);
    Ok(spread(picked, &mut rng, None))
}

/// Recent favourites: played in the last 45 days, the better liked the more likely.
pub fn listen_again(c: &Connection, limit: usize, seed: u64, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let mut rng = Rng::new(seed);
    let cands = pool(c, Among::Played, "s.plays>0 AND s.last_played_ms>=?1", vec![Value::Integer(now_ms - 45 * DAY_MS)], Order::Taste, (limit * 4).max(100), now_ms)?;
    let picked = sample(cands.into_iter().filter(|c| c.taste > 0.0).map(|c| (c.song, c.taste * (1.0 + c.plays as f64).ln())).collect(), limit, (limit / 4).max(2), &mut rng);
    Ok(spread(picked, &mut rng, None))
}

/// Old favourites: played at least three times, more often heard through than skipped, and not for over
/// three months; the more played the more likely. A song since disliked stays out.
pub fn rewind(c: &Connection, limit: usize, seed: u64, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let mut rng = Rng::new(seed);
    let cands = pool(c, Among::Played, "s.plays>=3 AND s.skips<s.plays AND s.last_played_ms<?1", vec![Value::Integer(now_ms - 90 * DAY_MS)], Order::Plays, (limit * 4).max(100), now_ms)?;
    let picked = sample(cands.into_iter().filter(|c| c.taste >= 0.0).map(|c| (c.song, (1.0 + c.plays as f64).ln())).collect(), limit, (limit / 5).max(2), &mut rng);
    Ok(spread(picked, &mut rng, None))
}

/// Most played, in order; the one mix that is a ranking and not a draw.
pub fn top(c: &Connection, limit: usize, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    Ok(pool(c, Among::Played, "s.plays>0", vec![], Order::Plays, limit, now_ms)?.into_iter().map(|c| c.song).collect())
}

/// What a Discover draw knows beside the index.
#[derive(Debug, Default)]
pub struct Known {
    /// Songs of the user's own playlists: found already.
    pub playlisted: HashSet<ItemKey>,
    /// Songs of the last draws, not to be offered again so soon.
    pub shown: HashSet<ItemKey>,
    /// Artists the sources say are like the user's favorites, by library id, the nearest 1.
    pub near: HashMap<String, f64>,
}

/// The tiers a Discover draw takes songs from, the most wanted first: a later one only fills up what the
/// earlier ones leave short. As SQL over [`pool`]'s rows and `temp.discover_known`, so one read brings them all.
///
/// 0: never heard, on any device the server knows of, and in no playlist. 1: the same, offered by a draw not
/// long ago. 2: heard once, in no playlist. 3: never heard, but in a playlist. 4: heard more.
fn tier() -> String {
    const KNOWN: &str = "EXISTS(SELECT 1 FROM temp.discover_known k WHERE k.server=i.server AND k.id=i.id AND k.playlisted=";
    format!(
        "CASE WHEN coalesce(s.plays,0)=0 AND coalesce(i.play_count,0)=0 AND i.played IS NULL
                THEN CASE WHEN {KNOWN}1) THEN 3 WHEN {KNOWN}0) THEN 1 ELSE 0 END
              WHEN coalesce(s.plays,0)<=1 AND coalesce(i.play_count,0)<=1 AND NOT {KNOWN}1) THEN 2
              ELSE 4 END"
    )
}
const TIERS: u8 = 5;

/// What no Discover draw brings: a favorite, a song rated or one skipped.
const UNFOUND: &str = "coalesce(i.starred,0)=0 AND coalesce(i.user_rating,0)=0 AND coalesce(s.skips,0)=0";

/// What the user likes, from what they play here, what the server counted, stars and ratings.
struct Liking {
    artists: HashMap<String, f64>,
    genres: HashMap<String, f64>,
    decades: HashMap<u32, f64>,
}

/// The largest of `m`'s values, or 1 where none is above 0: what an affinity is relative to, so weights
/// mean the same for a light and a heavy listener.
fn peak<K>(m: &HashMap<K, f64>) -> f64 {
    let top = m.values().copied().fold(0.0, f64::max);
    if top > 0.0 { top } else { 1.0 }
}

/// The `n` best liked of `m`, best first.
fn best(m: &HashMap<String, f64>, n: usize) -> Vec<String> {
    let mut l: Vec<(&String, f64)> = m.iter().filter(|(_, &v)| v > 0.0).map(|(k, &v)| (k, v)).collect();
    l.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    l.into_iter().take(n).map(|(k, _)| k.clone()).collect()
}

fn genres_of(s: &Song) -> Vec<String> {
    let all: Vec<String> = if s.genres.is_empty() { s.genre.iter().cloned().collect() } else { s.genres.clone() };
    all.into_iter().filter(|g| !g.is_empty()).map(|g| g.to_lowercase()).collect()
}

impl Liking {
    fn read<C: Deref<Target = Connection>>(db: impl Fn() -> C, rng: &mut Rng, now_ms: i64) -> rusqlite::Result<Liking> {
        let mut told = pool(&db(), Among::Played, "s.taste>0", vec![], Order::Taste, 500, now_ms)?;
        told.extend(pool(&db(), Among::Played, "s.taste<0", vec![], Order::Disliked, 200, now_ms)?);
        told.extend(pool(&db(), Among::Found, "(i.starred=1 OR i.user_rating>=4)", vec![], Order::Shuffled(rng.next_u64()), 300, now_ms)?);
        // Years of plays the server counted say what a new device can't.
        let counted = Among::each(&db(), "i.play_count>0")?;
        told.extend(pool(&db(), counted, "i.play_count>0", vec![], Order::Counted, 300, now_ms)?);
        let mut l = Liking { artists: HashMap::new(), genres: HashMap::new(), decades: HashMap::new() };
        let mut seen = HashSet::new();
        for t in told.into_iter().filter(|t| seen.insert(t.song.key())) {
            let s = &t.song;
            let liked = t.taste + 0.5 * (s.play_count as f64).ln_1p();
            if let Some(id) = s.artist_id.as_ref().filter(|id| !id.is_empty()) {
                *l.artists.entry(id.clone()).or_default() += liked;
            }
            // A song of many genres says as much as a song of one.
            let genres = genres_of(s);
            for g in &genres {
                *l.genres.entry(g.clone()).or_default() += liked / genres.len() as f64;
            }
            if s.year > 0 {
                *l.decades.entry(s.year / 10).or_default() += liked;
            }
        }
        Ok(l)
    }

    /// How likely a draw takes `c`: near what is liked, and seldom of an artist or genre that is not.
    fn weight(&self, c: &Cand, near: &HashMap<String, f64>) -> f64 {
        let s = &c.song;
        let artist = s.artist_id.as_ref().and_then(|a| self.artists.get(a)).map_or(0.0, |v| v / peak(&self.artists));
        let genre = genres_of(s).iter().filter_map(|g| self.genres.get(g)).map(|v| v / peak(&self.genres)).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v)))).unwrap_or(0.0);
        let decade = self.decades.get(&(s.year / 10)).map_or(0.0, |v| v / peak(&self.decades));
        let near = s.artist_id.as_ref().and_then(|a| near.get(a)).copied().unwrap_or(0.0);
        let w = 0.3 + 2.5 * artist.clamp(0.0, 1.0) + 2.0 * genre.clamp(0.0, 1.0) + 0.5 * decade.clamp(0.0, 1.0) + 2.5 * near.clamp(0.0, 1.0);
        if artist < 0.0 || genre < 0.0 { w * 0.2 } else { w }
    }
}

/// The `n` artists liked best, each by a song of theirs: whom to ask the sources for others like.
pub fn favorite_artists(c: &Connection, n: usize, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let liking = Liking::read(|| c, &mut Rng::new(0), now_ms)?;
    let mut out = Vec::new();
    for id in best(&liking.artists, n) {
        out.extend(pool(c, Among::Found, "i.artist_id=?1", vec![text(&id)], Order::Counted, 1, now_ms)?.into_iter().map(|c| c.song));
    }
    Ok(out)
}

/// Fills `temp.discover_known`, which [`Tier::condition`] asks: joined to the pools, as leaving songs out
/// of a drawn pool afterwards could leave nothing of it.
fn know(c: &Connection, known: &Known) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS discover_known(server TEXT NOT NULL, id TEXT NOT NULL, playlisted INTEGER NOT NULL, PRIMARY KEY(server, id, playlisted)) WITHOUT ROWID;
         DELETE FROM temp.discover_known;",
    )?;
    let tx = c.unchecked_transaction()?;
    {
        let mut add = tx.prepare_cached("INSERT OR IGNORE INTO temp.discover_known(server, id, playlisted) VALUES(coalesce(?1, sid()), ?2, ?3)")?;
        for (keys, playlisted) in [(&known.playlisted, 1), (&known.shown, 0)] {
            for k in keys {
                add.execute(rusqlite::params![k.source, k.id, playlisted])?;
            }
        }
    }
    tx.commit()
}

/// Songs new to the user ([`tier`]), near what they like: their artists and genres, and artists `known`
/// to be like those; few of one artist or album, so that a draw crosses the library. With no history it
/// is a random walk through the library.
pub fn discover(c: &Connection, limit: usize, seed: u64, now_ms: i64, known: &Known) -> rusqlite::Result<Vec<Song>> {
    discover_in_turns(|| c, limit, seed, now_ms, known)
}

/// [`discover`] taking the connection from `db` for one read at a time. It goes through the whole library
/// several times, so behind a lock other readers get their turn in between. One draw at a time on a
/// connection: what it knows is in a table there ([`know`]).
pub fn discover_in_turns<C: Deref<Target = Connection>>(db: impl Fn() -> C, limit: usize, seed: u64, now_ms: i64, known: &Known) -> rusqlite::Result<Vec<Song>> {
    let mut rng = Rng::new(seed);
    let liking = Liking::read(&db, &mut rng, now_ms)?;
    let (artists, genres) = (best(&liking.artists, 8), best(&liking.genres, 4));
    let near: Vec<String> = best(&known.near, 24).into_iter().filter(|a| !artists.contains(a)).take(16).collect();
    know(&db(), known)?;
    let (few, many) = ((limit / 12).max(3), (limit / 5).max(3));
    let mut cands = Vec::new();
    for id in artists.iter().chain(&near) {
        cands.extend(pool(&db(), Among::Found, &format!("i.artist_id=?1 AND {UNFOUND}"), vec![text(id)], Order::Tiers(rng.next_u64()), many * 2, now_ms)?);
    }
    let each = Among::each(&db(), "true")?;
    for g in &genres {
        cands.extend(pool(&db(), each, &format!("{} AND {UNFOUND}", db::items::has_genre("?1")), vec![text(g)], Order::Tiers(rng.next_u64()), limit * 2, now_ms)?);
    }
    cands.extend(pool(&db(), each, UNFOUND, vec![], Order::Tiers(rng.next_u64()), limit * 4, now_ms)?);
    let mut tiers: Vec<Vec<(Song, f64)>> = (0..TIERS).map(|_| Vec::new()).collect();
    for c in cands {
        // Of songs heard more, sooner those heard least.
        let heard = if c.tier == TIERS - 1 { f64::from(c.plays.max(c.song.play_count)) } else { 0.0 };
        let weight = liking.weight(&c, &known.near) / (1.0 + heard);
        tiers[c.tier as usize].push((c.song, weight));
    }
    let tiers: Vec<Vec<Song>> = tiers.into_iter().map(|t| weighted_order(t, &mut rng).collect()).collect();

    let mut out: Vec<Song> = Vec::with_capacity(limit);
    let mut taken = HashSet::new();
    let (mut by_artist, mut by_album): (HashMap<String, usize>, HashMap<String, usize>) = (HashMap::new(), HashMap::new());
    // Fewer rules rather than fewer songs, in a small library.
    let rounds = std::iter::once((&tiers[0], few)).chain(tiers.iter().map(|t| (t, many))).chain(tiers.iter().map(|t| (t, usize::MAX)));
    for (s, most) in rounds.flat_map(|(songs, most)| songs.iter().map(move |s| (s, most))) {
        if out.len() == limit {
            break;
        }
        let (artist, album) = (artist_key(s), album_key(s));
        let full = |counts: &HashMap<String, usize>, key: &Option<String>, most: usize| key.as_ref().and_then(|k| counts.get(k)).is_some_and(|n| *n >= most);
        if taken.contains(&s.key()) || full(&by_artist, &artist, most) || full(&by_album, &album, most.div_ceil(2)) {
            continue;
        }
        taken.insert(s.key());
        for (counts, key) in [(&mut by_artist, artist), (&mut by_album, album)] {
            if let Some(k) = key {
                *counts.entry(k).or_default() += 1;
            }
        }
        out.push(s.clone());
    }
    let out = still_here(&db(), out)?;
    Ok(spread(out, &mut rng, None))
}

/// `songs` without those that left the library (a sync, another server) since they were read.
fn still_here(c: &Connection, songs: Vec<Song>) -> rusqlite::Result<Vec<Song>> {
    let mut here = c.prepare_cached(&format!("SELECT 1 FROM items i WHERE {} AND i.server=coalesce(?1, sid()) AND i.id=?2", self::songs(c)?))?;
    let mut out = Vec::with_capacity(songs.len());
    for s in songs {
        if here.exists(db::key_params(&s.key()))? {
            out.push(s);
        }
    }
    Ok(out)
}

fn affinity(taste: f64, skips: u32) -> f64 {
    if taste < 0.0 {
        0.2 / (1.0 + skips as f64)
    } else {
        1.0 + taste.min(4.0)
    }
}

/// The seed song, then its neighbourhood: same genre first, then same artist and same decade.
pub fn instant(c: &Connection, seed_song_id: &str, limit: usize, seed: u64, now_ms: i64) -> rusqlite::Result<Vec<Song>> {
    let first: Option<Song> = c.prepare_cached(&format!("SELECT {} FROM items i WHERE server=sid() AND kind=2 AND id=?1", db::items::SONG))?.query_row([seed_song_id], |r| db::items::song(r, 0)).optional()?;
    let Some(first) = first else { return Ok(Vec::new()) };
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut rng = Rng::new(seed);
    let decade = (first.year / 10 * 10) as i64;
    let mut cands = Vec::new();
    if let Some(g) = first.genre.as_deref().filter(|g| !g.is_empty()) {
        cands.extend(pool(c, Among::each(c, "true")?, &db::items::has_genre("?1"), vec![text(g)], Order::Shuffled(rng.next_u64()), limit * 3, now_ms)?);
    }
    if let Some(a) = first.artist_id.as_deref().filter(|a| !a.is_empty()) {
        cands.extend(pool(c, Among::Found, "i.artist_id=?1", vec![text(a)], Order::Shuffled(rng.next_u64()), limit, now_ms)?);
    }
    if first.year > 0 {
        cands.extend(pool(c, Among::Found, "i.year BETWEEN ?1 AND ?2", vec![Value::Integer(decade), Value::Integer(decade + 9)], Order::Shuffled(rng.next_u64()), limit * 2, now_ms)?);
    }
    let genre = first.genre.as_ref().map(|g| g.to_lowercase());
    let weighted = cands
        .into_iter()
        .filter(|c| c.song.id != first.id && c.taste > -0.5)
        .map(|c| {
            let s = &c.song;
            let mut w = 0.2;
            if genre.is_some() && s.genre.as_ref().map(|g| g.to_lowercase()) == genre {
                w += 3.0;
            }
            if first.artist_id.is_some() && s.artist_id == first.artist_id {
                w += 2.0;
            }
            if first.year > 0 && s.year as i64 / 10 * 10 == decade {
                w += 1.0;
            }
            (c.song, w * affinity(c.taste, c.skips))
        })
        .collect();
    let picked = sample(weighted, limit - 1, (limit / 4).max(3), &mut rng);
    let mut out = Vec::with_capacity(picked.len() + 1);
    let rest = spread(picked, &mut rng, Some(&first));
    out.push(first);
    out.extend(rest);
    Ok(out)
}

/// Shuffle for a play queue: seeded, and songs of one artist (and, when possible, of one album) are kept apart.
pub fn weighted_shuffle(songs: Vec<Song>, seed: u64) -> Vec<Song> {
    spread(songs, &mut Rng::new(seed), None)
}

/// [`weighted_shuffle`] as positions in `songs`.
pub fn weighted_shuffle_order(songs: &[Song], seed: u64) -> Vec<usize> {
    spread_order(songs, &mut Rng::new(seed), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::song;

    fn ids(l: &[Song]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    fn adjacent_artists(l: &[Song]) -> usize {
        l.windows(2).filter(|w| w[0].artist == w[1].artist).count()
    }

    #[test]
    fn rng_is_deterministic_and_uniformish() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert_eq!((0..5).map(|_| a.next_u64()).collect::<Vec<_>>(), (0..5).map(|_| b.next_u64()).collect::<Vec<_>>());
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
        let mut r = Rng::new(0);
        let mean = (0..10_000).map(|_| r.unit()).sum::<f64>() / 10_000.0;
        assert!((mean - 0.5).abs() < 0.02, "{mean}");
        assert!((0..1000).all(|_| r.below(3) < 3));
        assert_eq!(r.below(0), 0);
    }

    #[test]
    fn shuffle_spreads() {
        let mut l = Vec::new();
        for (artist, n) in [("A", 10), ("B", 6), ("C", 3), ("D", 1)] {
            for i in 0..n {
                l.push(song(&format!("{artist}{i}"), "t", artist, &format!("{artist}-album-{}", i % 2), "", 0));
            }
        }
        let mut expected = ids(&l);
        expected.sort();
        for seed in 0..50 {
            let out = weighted_shuffle(l.clone(), seed);
            let mut sorted = ids(&out);
            sorted.sort();
            assert_eq!(sorted, expected, "every song exactly once, seed {seed}");
            assert_eq!(adjacent_artists(&out), 0, "seed {seed}: {:?}", ids(&out));
        }
        assert_ne!(ids(&weighted_shuffle(l.clone(), 3)), ids(&weighted_shuffle(l, 4)));

        // Shuffle at the limit of what is possible.
        // exactly half plus one: only A_A_A_A works
        let mut l: Vec<Song> = (0..4).map(|i| song(&format!("a{i}"), "t", "A", "", "", 0)).collect();
        l.extend((0..3).map(|i| song(&format!("b{i}"), "t", ["B", "C", "B"][i], "", "", 0)));
        for seed in 0..50 {
            assert_eq!(adjacent_artists(&weighted_shuffle(l.clone(), seed)), 0, "seed {seed}");
        }
        // impossible: 5 of 6 by one artist. Still a permutation, and the odd one out splits the run.
        let mut l: Vec<Song> = (0..5).map(|i| song(&format!("a{i}"), "t", "A", "", "", 0)).collect();
        l.push(song("b", "t", "B", "", "", 0));
        for seed in 0..20 {
            let out = weighted_shuffle(l.clone(), seed);
            let mut sorted = ids(&out);
            sorted.sort();
            assert_eq!(sorted, ["a0", "a1", "a2", "a3", "a4", "b"], "seed {seed}");
            assert_eq!(adjacent_artists(&out), 3, "the odd one out splits the run: {:?}", ids(&out));
        }

        // Two different artists on a compilation still share an album.
        let playing = song("a", "t", "A", "Compilation", "", 0);
        let next = vec![song("b", "t", "B", "Compilation", "", 0), song("c", "t", "C", "Other", "", 0)];
        for seed in 0..10 {
            assert_eq!(ids(&spread(next.clone(), &mut Rng::new(seed), Some(&playing))), ["c", "b"], "seed {seed}");
        }

        // Shuffle edge cases.
        assert!(weighted_shuffle(vec![], 1).is_empty());
        let repeated = vec![song("x", "t", "A", "b", "", 0), song("x", "t", "A", "b", "", 0), song("y", "t", "B", "b", "", 0)];
        let order = weighted_shuffle_order(&repeated, 5);
        assert!(order == [0, 2, 1] || order == [1, 2, 0], "both copies with the other artist between them: {order:?}");
        assert_eq!(ids(&weighted_shuffle(repeated, 5)), ["x", "y", "x"]);
        let one = vec![song("x", "t", "A", "", "", 0)];
        assert_eq!(weighted_shuffle(one.clone(), 1), one);
        // no artist at all: nothing is "the same artist"
        let anon: Vec<Song> = (0..5).map(|i| Song { id: i.to_string(), ..Default::default() }).collect();
        assert_eq!(weighted_shuffle(anon, 9).len(), 5);
        // artists that differ only by id stay distinct, same name without id is one artist
        let mut l: Vec<Song> = (0..3).map(|i| Song { id: format!("n{i}"), artist: "Björk".into(), ..Default::default() }).collect();
        l.extend((0..3).map(|i| Song { id: format!("m{i}"), artist: "BJÖRK".into(), ..Default::default() }));
        l.extend((0..6).map(|i| Song { id: format!("o{i}"), artist: "Other".into(), ..Default::default() }));
        let out = weighted_shuffle(l, 5);
        assert_eq!(out.windows(2).filter(|w| w[0].artist.to_lowercase() == w[1].artist.to_lowercase()).count(), 0);
    }

    /// Mixed artists, one artist holding most of the songs, and many small artists.
    fn pinned_cases() -> Vec<Vec<Song>> {
        let mut mixed = Vec::new();
        for (artist, n) in [("A", 7), ("B", 5), ("C", 3), ("D", 1)] {
            for i in 0..n {
                mixed.push(song(&format!("{artist}{i}"), "t", artist, &format!("{artist}-album-{}", i % 2), "", 0));
            }
        }
        // One artist holds more than half of what is left for most of the run.
        let mut dominant: Vec<Song> = (0..12).map(|i| song(&format!("a{i}"), "t", "A", &format!("al{}", i % 3), "", 0)).collect();
        dominant.extend((0..5).map(|i| song(&format!("s{i}"), "t", &format!("S{i}"), "", "", 0)));
        let many: Vec<Song> = (0..30).map(|i| song(&format!("m{i}"), "t", &format!("artist {}", i % 9), "", "", 0)).collect();
        vec![mixed, dominant, many]
    }

    #[test]
    fn shuffle_order_is_pinned() {
        let expected: [[&[usize]; 3]; 3] = [
            [
                &[2, 11, 13, 6, 10, 14, 0, 7, 12, 5, 15, 3, 9, 4, 8, 1],
                &[8, 3, 12, 10, 6, 15, 13, 5, 9, 2, 14, 4, 7, 1, 11, 0],
                &[12, 11, 5, 14, 8, 1, 15, 0, 10, 3, 13, 4, 9, 2, 7, 6],
            ],
            [
                &[11, 13, 9, 12, 2, 16, 4, 14, 1, 15, 6, 3, 8, 5, 0, 7, 10],
                &[9, 14, 10, 13, 1, 15, 0, 12, 11, 16, 5, 7, 3, 4, 8, 6, 2],
                &[10, 16, 6, 14, 3, 12, 11, 13, 2, 15, 5, 0, 1, 8, 7, 9, 4],
            ],
            [
                &[9, 7, 10, 12, 18, 15, 25, 3, 24, 16, 19, 6, 13, 1, 27, 8, 11, 4, 26, 2, 0, 17, 14, 28, 29, 23, 22, 20, 21, 5],
                &[21, 29, 0, 28, 11, 27, 1, 20, 18, 24, 13, 16, 2, 23, 6, 26, 12, 5, 22, 9, 8, 15, 4, 14, 19, 17, 3, 7, 10, 25],
                &[28, 5, 4, 1, 27, 15, 26, 9, 6, 16, 11, 21, 25, 19, 20, 12, 22, 24, 18, 23, 29, 17, 0, 2, 10, 8, 14, 13, 7, 3],
            ],
        ];
        for (case, l) in pinned_cases().iter().enumerate() {
            for (i, seed) in [1, 2, 3].into_iter().enumerate() {
                assert_eq!(weighted_shuffle_order(l, seed), expected[case][i], "case {case} seed {seed}");
                let songs: Vec<_> = expected[case][i].iter().map(|&at| l[at].id.as_str()).collect();
                assert_eq!(ids(&weighted_shuffle(l.clone(), seed)), songs, "case {case} seed {seed}");
            }
        }
    }

    #[test]
    fn long_queue_shuffles_fast() {
        // Twice the songs and artists, about twice the work: a shuffle comparing every song, or every
        // artist, with every other does four times.
        let work = |n: usize| {
            let l: Vec<Song> = (0..n).map(|i| song(&i.to_string(), "t", &format!("artist {}", i % (n / 3)), "", "", 0)).collect();
            LOOKED.set(0);
            let out = weighted_shuffle(l, 1);
            assert_eq!((out.len(), adjacent_artists(&out)), (n, 0));
            LOOKED.get()
        };
        let (half, whole) = (work(5_000), work(10_000));
        assert!(whole < half * 3, "5,000 songs looked at {half} times, 10,000 at {whole}");
    }
}
