//! Local play history and the taste model (the server's counts are per account and know no skips).
//!
//! One `plays` row per listen, and `song_stats`, a per-song roll-up written in the same transaction.
//! A listen under 2 s is dropped; under 30 s and 30 % is a skip; 90 % is complete; else partial.
//!
//! Taste: each listen weighs 1 complete, its heard fraction (0.3..1) partial, 0.5 with no known length,
//! -0.6 skipped, decayed with a 30-day half-life. `song_stats.taste` stores the sum scaled to a fixed
//! epoch, so recording is one addition and `ORDER BY taste` is today's order; [`taste`] adds stars and
//! ratings. Provider songs are never recorded.

use std::collections::HashMap;

use nori_db as db;
use nori_model::model::*;
use rusqlite::{params, Connection, OptionalExtension};

use crate::browse::{StatsSource, DAY_MS};

const HALF_LIFE_MS: f64 = 30.0 * 86_400_000.0;
/// 2020-01-01. f64 holds `2^((t - EPOCH) / HALF_LIFE)` until the 2100s.
const TASTE_EPOCH_MS: i64 = 1_577_836_800_000;
const MIN_HEARD_MS: i64 = 2_000;

/// (completed, skipped, taste weight)
fn classify(heard_ms: i64, duration_ms: i64) -> (bool, bool, f64) {
    if duration_ms <= 0 {
        let skipped = heard_ms < 30_000;
        return (false, skipped, if skipped { -0.6 } else { 0.5 });
    }
    let part = heard_ms as f64 / duration_ms as f64;
    if heard_ms < 30_000 && part < 0.3 {
        (false, true, -0.6)
    } else if part >= 0.9 {
        (true, false, 1.0)
    } else {
        (false, false, part.clamp(0.3, 1.0))
    }
}

fn scale(t_ms: i64) -> f64 {
    ((t_ms - TASTE_EPOCH_MS) as f64 / HALF_LIFE_MS).exp2()
}

/// `song_stats.taste` as of `now_ms`.
pub fn decayed(stored: f64, now_ms: i64) -> f64 {
    stored / scale(now_ms)
}

/// The full score: decayed plays and skips plus the explicit signals.
pub fn taste(song: &Song, stored: f64, now_ms: i64) -> f64 {
    let rating = match song.user_rating {
        1 => -3.0,
        2 => -1.5,
        4 => 1.0,
        5 => 2.0,
        _ => 0.0,
    };
    decayed(stored, now_ms) + if song.starred { 1.5 } else { 0.0 } + rating
}

/// The profile's songs heard here since `since_ms`, by key.
pub fn heard_since(c: &Connection, since_ms: i64) -> rusqlite::Result<std::collections::HashSet<nori_model::ItemKey>> {
    let mut st = c.prepare_cached(concat!("SELECT DISTINCT nullif(server, sid()), song_id FROM plays WHERE server ", db::in_profile!(), " AND started_ms>=?1 AND skipped=0"))?;
    let rows = st.query_map([since_ms], |r| db::key_of(r, 0))?;
    Ok(db::decoded(rows, "songs heard")?.into_iter().collect())
}

/// False when the listen was not worth recording.
pub fn record(c: &mut Connection, song: &Song, started_ms: i64, heard_ms: i64, tz_offset_ms: i32, now_ms: i64) -> rusqlite::Result<bool> {
    if song.id.is_empty() || song.is_provider() || heard_ms < MIN_HEARD_MS {
        return Ok(false);
    }
    // A wrong clock must not mint a score that outlives everything.
    let started_ms = started_ms.clamp(TASTE_EPOCH_MS, now_ms.max(TASTE_EPOCH_MS) + DAY_MS);
    let known: Option<i64> = c.prepare_cached("SELECT 1 FROM items WHERE server=sid() AND kind=?1 AND id=?2")?.query_row(params![db::ItemKind::Song, song.id], |r| r.get(0)).optional()?;
    if known.is_none() {
        db::index(c, &[], &[], std::slice::from_ref(song))?;
    }
    let duration_ms = song.duration as i64 * 1000;
    let (completed, skipped, weight) = classify(heard_ms, duration_ms);
    let local = started_ms + tz_offset_ms as i64;
    let tx = c.transaction()?;
    tx.prepare_cached("INSERT INTO plays(server, song_id, started_ms, heard_ms, duration_ms, completed, skipped, hour, day) VALUES(sid(), ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?.execute(params![
        song.id,
        started_ms,
        heard_ms,
        duration_ms,
        completed,
        skipped,
        local.rem_euclid(DAY_MS) / 3_600_000,
        local.div_euclid(DAY_MS)
    ])?;
    tx.prepare_cached(
        "INSERT INTO song_stats(server, song_id, plays, skips, last_played_ms, heard_ms_total, taste) VALUES(sid(), ?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(server, song_id) DO UPDATE SET plays=plays+excluded.plays, skips=skips+excluded.skips,
           last_played_ms=max(last_played_ms, excluded.last_played_ms), heard_ms_total=heard_ms_total+excluded.heard_ms_total, taste=taste+excluded.taste",
    )?
    .execute(params![song.id, !skipped, skipped, if skipped { 0 } else { started_ms }, heard_ms, weight * scale(started_ms)])?;
    tx.commit()?;
    Ok(true)
}

fn tally(map: &mut HashMap<String, TopEntry>, key: String, id: &str, name: &str, cover: impl Fn() -> Option<String>, heard: &Heard) {
    let t = map.entry(key).or_insert_with(|| TopEntry { id: id.to_string(), name: name.to_string(), ..Default::default() });
    // Songs arrive most played first, so the first cover seen is the one of the entry's top song.
    if t.cover_art.is_none() {
        t.cover_art = cover();
    }
    t.plays += heard.plays;
    t.listened_ms = t.listened_ms.saturating_add(heard.ms);
}

/// (how many there are, the first `top` of them)
fn ranked(map: HashMap<String, TopEntry>, top: usize) -> (u32, Vec<TopEntry>) {
    let n = map.len() as u32;
    let mut l: Vec<(String, TopEntry)> = map.into_iter().collect();
    // The key last, so equals keep one order from look to look.
    l.sort_unstable_by(|(ak, a), (bk, b)| b.plays.cmp(&a.plays).then(b.listened_ms.cmp(&a.listened_ms)).then_with(|| a.name.cmp(&b.name)).then_with(|| ak.cmp(bk)));
    l.truncate(top);
    (n, l.into_iter().map(|(_, e)| e).collect())
}

/// The plays a summary reads, of every source of the profile, between ?1 and ?2: an order, the rows the
/// song is in, the song, skipped, time heard, completed, local hour and day, and the start.
fn device_plays() -> String {
    format!("SELECT rowid row, server, song_id, skipped, heard_ms, completed, hour, day, started_ms at FROM plays WHERE server {} AND started_ms>=?1 AND started_ms<?2", db::IN_PROFILE)
}
/// The server accounts' plays, every source's of the profile, as [`device_plays`] reads them, at local offset ?3. The server keeps no
/// skips or time heard.
const SERVER_PLAYS: &str = concat!("SELECT id row, server, song_id, 0 skipped, 0 heard_ms, 0 completed, ((at_ms+?3) % 86400000 + 86400000) % 86400000 / 3600000 hour,
    (at_ms+?3) / 86400000 day, at_ms at FROM server_plays WHERE server ", db::in_profile!(), " AND at_ms>=?1 AND at_ms<?2");

/// The listening statistics of this device's plays between `from_ms` and `to_ms`, with the `top` songs,
/// artists and albums.
pub fn summary(c: &Connection, from_ms: i64, to_ms: i64, top: u32) -> rusqlite::Result<ListeningStats> {
    summarize(c, StatsSource::Device, params![from_ms, to_ms], top)
}

/// The time heard on this device from `from_ms` to `to_ms`, whatever the profile, and the local days it was on.
pub fn listened(c: &Connection, from_ms: i64, to_ms: i64) -> rusqlite::Result<(i64, u32)> {
    c.query_row("SELECT coalesce(sum(heard_ms), 0), count(DISTINCT day) FROM plays WHERE started_ms>=?1 AND started_ms<?2", params![from_ms, to_ms], |r| Ok((r.get(0)?, r.get(1)?)))
}

/// The server knows no skips or time heard. Estimate time from indexed song lengths after
/// grouping, so a missing song still counts and no play needs an extra lookup.
pub fn server_summary(c: &Connection, from_ms: i64, to_ms: i64, tz_offset_ms: i32, top: u32) -> rusqlite::Result<ListeningStats> {
    summarize(c, StatsSource::ServerAccount, params![from_ms, to_ms, tz_offset_ms], top)
}

/// One song's plays in a period, added up.
#[derive(Default, Clone, Copy)]
struct Heard {
    plays: u32,
    skips: u32,
    ms: i64,
    /// When it was first played through a skip's length; meaningless without `plays`.
    first_ms: i64,
}

fn summarize(c: &Connection, source: StatsSource, p: &[&dyn rusqlite::ToSql], top: u32) -> rusqlite::Result<ListeningStats> {
    let plays = match source {
        StatsSource::Device => &device_plays(),
        StatsSource::ServerAccount => SERVER_PLAYS,
    };
    let top = top as usize;
    let mut out = ListeningStats { plays_per_hour: vec![0; 24], plays_per_weekday: vec![0; 7], ..Default::default() };
    let mut left = db::Undecodable::new("listening stats");

    // The plays are read once, whatever is charted from them: years of listening are many more of them than songs.
    let mut by_source: Vec<(String, HashMap<String, Heard>)> = Vec::new();
    let mut days: Vec<(i64, u32)> = Vec::new();
    {
        let mut st = c.prepare_cached(&format!("WITH p AS ({plays}) SELECT server, song_id, skipped, heard_ms, hour, day, at FROM p"))?;
        let mut rows = st.query(p)?;
        while let Some(r) = rows.next()? {
            let text = |i| -> rusqlite::Result<&str> { Ok(r.get_ref(i)?.as_str()?) };
            let read = || -> rusqlite::Result<(&str, &str, bool, i64, i64, i64, i64)> { Ok((text(0)?, text(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)) };
            let Some((server, song, skipped, ms, hour, day, at)) = left.kept(read())? else { continue };
            let source = match by_source.iter().position(|(s, _)| s == server) {
                Some(i) => i,
                None => {
                    by_source.push((server.to_owned(), HashMap::new()));
                    by_source.len() - 1
                }
            };
            let songs = &mut by_source[source].1;
            if !songs.contains_key(song) {
                songs.insert(song.to_owned(), Heard { first_ms: i64::MAX, ..Default::default() });
            }
            let heard = songs.get_mut(song).expect("just looked up or added");
            heard.ms = heard.ms.saturating_add(ms);
            if skipped {
                heard.skips += 1;
                continue;
            }
            heard.plays += 1;
            heard.first_ms = heard.first_ms.min(at);
            out.plays_per_hour[hour.clamp(0, 23) as usize] += 1;
            // A day's plays mostly come one after another.
            match days.last_mut() {
                Some((last, n)) if *last == day => *n += 1,
                _ => days.push((day, 1)),
            }
        }
    }

    days.sort_unstable();
    let (mut prev, mut run) = (None, 0u32);
    for (day, n) in days {
        // Day 0 (1970-01-01) was a Thursday.
        out.plays_per_weekday[(day + 3).rem_euclid(7) as usize] += n;
        if prev == Some(day) {
            continue;
        }
        out.active_days += 1;
        run = if prev.is_some_and(|p: i64| p.wrapping_add(1) == day) { run + 1 } else { 1 };
        out.longest_streak_days = out.longest_streak_days.max(run);
        prev = Some(day);
    }

    let mut songs: Vec<(&str, &str, &Heard)> = Vec::with_capacity(by_source.iter().map(|(_, m)| m.len()).sum());
    for (server, heard) in &by_source {
        songs.extend(heard.iter().map(|(id, h)| (server.as_str(), id.as_str(), h)));
    }
    songs.iter().for_each(|(_, _, h)| {
        out.plays += h.plays;
        out.skips += h.skips;
        out.listened_ms = out.listened_ms.saturating_add(h.ms);
    });
    songs.retain(|(_, _, h)| h.plays > 0);
    out.distinct_songs = songs.len() as u32;
    songs.sort_unstable_by(|a, b| b.2.plays.cmp(&a.2.plays).then(b.2.ms.cmp(&a.2.ms)).then(a.1.cmp(b.1)).then(a.0.cmp(b.0)));

    // Every song names an artist, an album and a genre; only the top ones are shown as songs.
    let (mut artists, mut albums, mut genres) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut first_ms = i64::MAX;
    let mut named = c.prepare_cached("SELECT artist, artist_id, album, album_id, genre, cover_art, nullif(server, sid()), duration FROM items WHERE server=?1 AND kind=2 AND id=?2")?;
    let mut whole = c.prepare_cached(&format!("SELECT {} FROM items i WHERE server=?1 AND kind=2 AND id=?2", db::items::SONG))?;
    for (server, id, heard) in songs {
        let mut rows = named.query([server, id])?;
        // Not indexed: the index was dropped (server change) after the listen. It still counts, it just has no name.
        let Some(r) = rows.next()? else { continue };
        let mut heard = *heard;
        if source == StatsSource::ServerAccount {
            let duration = left.kept(r.get::<_, Option<u32>>(7))?.flatten().unwrap_or_default();
            heard.ms = i64::from(duration).saturating_mul(1000).saturating_mul(i64::from(heard.plays));
            out.listened_ms = out.listened_ms.saturating_add(heard.ms);
        }
        first_ms = first_ms.min(heard.first_ms);
        let text = |i| -> rusqlite::Result<Option<&str>> { Ok(r.get_ref(i)?.as_str_or_null()?) };
        let read = || Ok((text(0)?.unwrap_or(""), text(1)?, text(2)?.unwrap_or(""), text(3)?, text(4)?, text(5)?, text(6)?));
        let Some((artist, artist_id, album, album_id, genre, cover, source)) = left.kept(read())? else { continue };
        let cover = || cover.map(|id| ItemKey { source: source.map(str::to_owned), id: id.to_owned() }.text().into_owned());
        if out.top_songs.len() < top {
            let song = left.kept(whole.query_row([server, id], |r| db::items::song(r, 0)))?;
            out.top_songs.extend(song.map(|song| TopSong { song, plays: heard.plays, listened_ms: heard.ms }));
        }
        if !artist.is_empty() || artist_id.is_some() {
            let id = artist_id.unwrap_or("");
            tally(&mut artists, if id.is_empty() { artist.to_lowercase() } else { id.to_string() }, id, artist, cover, &heard);
        }
        if !album.is_empty() || album_id.is_some() {
            let id = album_id.unwrap_or("");
            tally(&mut albums, if id.is_empty() { format!("{artist}\0{album}").to_lowercase() } else { id.to_string() }, id, album, cover, &heard);
        }
        if let Some(g) = genre.filter(|g| !g.is_empty()) {
            tally(&mut genres, g.to_lowercase(), "", g, cover, &heard);
        }
    }
    (out.distinct_artists, out.top_artists) = ranked(artists, top);
    (out.distinct_albums, out.top_albums) = ranked(albums, top);
    (_, out.top_genres) = ranked(genres, top);

    // The one play it was: the same read of that moment alone.
    let moment = first_ms.saturating_add(1);
    let mut at: Vec<&dyn rusqlite::ToSql> = p.to_vec();
    (at[0], at[1]) = (&first_ms, &moment);
    let first = c
        .prepare_cached(&format!(
            "WITH p AS ({plays}) SELECT p.at, p.heard_ms, p.completed, p.skipped, {} FROM p JOIN items i ON i.server=p.server AND i.kind=2 AND i.id=p.song_id
             WHERE p.skipped=0 ORDER BY p.at, p.row LIMIT 1",
            db::items::SONG
        ))?
        .query_row(&at[..], |r| Ok(HistoryEntry { song: db::items::song(r, 4)?, started_ms: r.get(0)?, heard_ms: r.get(1)?, completed: r.get(2)?, skipped: r.get(3)? }))
        .optional();
    out.first_play = left.kept(first)?.flatten();
    Ok(out)
}

/// A service's recent history lists songs, sometimes more than once, without play timestamps.
/// Keep the service's order for ties. Never index the songs or turn them into dated listens.
pub fn recent_summary(plays: Vec<Song>, top: u32) -> ListeningStats {
    let mut out = ListeningStats::default();
    let mut positions = HashMap::new();
    let mut songs = Vec::new();
    for song in plays.into_iter().filter(|s| !s.id.is_empty()) {
        let ms = i64::from(song.duration) * 1000;
        let i = *positions.entry(song.id.clone()).or_insert_with(|| {
            songs.push(TopSong { song, plays: 0, listened_ms: 0 });
            songs.len() - 1
        });
        songs[i].plays += 1;
        songs[i].listened_ms = songs[i].listened_ms.saturating_add(ms);
        out.plays += 1;
        out.listened_ms = out.listened_ms.saturating_add(ms);
    }
    out.distinct_songs = songs.len() as u32;
    songs.sort_by_key(|s| std::cmp::Reverse(s.plays));
    rank_songs(&mut out, songs, top as usize);
    out
}

/// Tally all songs before truncating any list.
fn rank_songs(out: &mut ListeningStats, mut songs: Vec<TopSong>, top: usize) {
    let (mut artists, mut albums, mut genres) = (HashMap::new(), HashMap::new(), HashMap::new());
    for t in &songs {
        let s = &t.song;
        let cover = || s.cover_art.clone();
        let heard = Heard { plays: t.plays, ms: t.listened_ms, ..Default::default() };
        if !s.artist.is_empty() || s.artist_id.is_some() {
            let id = s.artist_id.as_deref().unwrap_or("");
            tally(&mut artists, if id.is_empty() { s.artist.to_lowercase() } else { id.to_string() }, id, &s.artist, cover, &heard);
        }
        if !s.album.is_empty() || s.album_id.is_some() {
            let id = s.album_id.as_deref().unwrap_or("");
            tally(&mut albums, if id.is_empty() { format!("{}\0{}", s.artist, s.album).to_lowercase() } else { id.to_string() }, id, &s.album, cover, &heard);
        }
        if let Some(g) = s.genre.as_deref().filter(|g| !g.is_empty()) {
            tally(&mut genres, g.to_lowercase(), "", g, cover, &heard);
        }
    }
    (out.distinct_artists, out.top_artists) = ranked(artists, top);
    (out.distinct_albums, out.top_albums) = ranked(albums, top);
    (_, out.top_genres) = ranked(genres, top);
    songs.truncate(top);
    out.top_songs = songs;
}

/// One play of the server account's history: its id there (later submissions have higher ones), the
/// song, and when it was played.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerPlay {
    pub id: i64,
    pub song_id: String,
    pub at_ms: i64,
}

/// The highest id of the server plays kept; none before the first fetch.
pub fn server_plays_newest(c: &Connection) -> rusqlite::Result<Option<i64>> {
    c.prepare_cached("SELECT max(id) FROM server_plays WHERE server=sid()")?.query_row([], |r| r.get(0))
}

/// Keeps `plays` in one transaction, in place of every kept play with `replace`; otherwise plays
/// already kept stay as they are.
pub fn server_plays_keep(c: &mut Connection, plays: &[ServerPlay], replace: bool) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    if replace {
        tx.execute("DELETE FROM server_plays WHERE server=sid()", [])?;
    }
    {
        let mut st = tx.prepare_cached("INSERT OR IGNORE INTO server_plays(server, id, song_id, at_ms) VALUES(sid(), ?1, ?2, ?3)")?;
        for p in plays {
            st.execute(params![p.id, p.song_id, p.at_ms])?;
        }
    }
    tx.commit()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const NOW: i64 = 1_788_000_000_000; // 2026-08-29

    pub(crate) const DAY: i64 = DAY_MS;

    pub(crate) fn song(id: &str, title: &str, artist: &str, album: &str, genre: &str, year: u32) -> Song {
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
    fn listens_are_classified() {
        assert_eq!(classify(200_000, 200_000), (true, false, 1.0));
        assert_eq!(classify(180_000, 200_000), (true, false, 1.0));
        assert_eq!(classify(100_000, 200_000), (false, false, 0.5));
        assert_eq!(classify(10_000, 200_000), (false, true, -0.6));
        // long track: 40 s is under 30 % but no longer a reflex skip
        assert_eq!(classify(40_000, 600_000), (false, false, 0.3));
        // short interlude mostly heard
        assert_eq!(classify(15_000, 20_000), (false, false, 0.75));
        // unknown duration
        assert_eq!(classify(10_000, 0), (false, true, -0.6));
        assert_eq!(classify(60_000, 0), (false, false, 0.5));
    }
}
