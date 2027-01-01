//! Mix calls over the index and history. The mixes themselves are nori-library's.

use crate::{db, Core, ItemKey, Result};

pub mod board;

pub use nori_library::mixes::*;

impl Core {
    /// The indexed songs of albums whose release types say live, of each of the profile's sources. A song
    /// doesn't carry its album's types; what its names say, [`crate::Song::is_live`] tells.
    pub(crate) fn live_album_songs(&self) -> Result<Vec<ItemKey>> {
        let c = self.db.lock();
        // Joined from the few live albums to their songs by the album index.
        let mut q = c.prepare_cached(&format!(
            "SELECT nullif(s.server, sid()), s.id FROM items a CROSS JOIN items s
             WHERE a.server {} AND a.kind={} AND a.release_types IS NOT NULL
               AND instr(char(30) || lower(a.release_types) || char(30), char(30) || 'live' || char(30)) > 0
               AND s.server=a.server AND s.kind={} AND s.album_id=a.id",
            db::IN_PROFILE,
            db::ItemKind::Album as i64,
            db::ItemKind::Song as i64
        ))?;
        let keys = crate::db::read_rows(&mut q, [], "live albums' songs", &mut |r| db::key_of(r, 0))?;
        Ok(keys)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The songs left out of every mix, of each of the profile's sources.
    pub fn mix_excluded_songs(&self) -> Result<Vec<ItemKey>> {
        let c = self.db.lock();
        let mut q = c.prepare_cached(&format!("SELECT nullif(server, sid()), song_id FROM mix_excluded WHERE server {}", db::IN_PROFILE))?;
        let keys = crate::db::read_rows(&mut q, [], "mix exclusions", &mut |r| db::key_of(r, 0))?;
        Ok(keys)
    }

    /// Excludes song `key` from (or restores it to) every mix, in its source's rows.
    pub fn mix_excluded_set(&self, key: ItemKey, excluded: bool) -> Result<()> {
        let c = self.db.lock();
        let sql = match excluded {
            true => "INSERT OR IGNORE INTO mix_excluded(server, song_id) VALUES(coalesce(?1, sid()), ?2)",
            false => "DELETE FROM mix_excluded WHERE server=coalesce(?1, sid()) AND song_id=?2",
        };
        c.execute(sql, db::key_params(&key))?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::model::{Keyed, Song};

    /// The instant mix around song `id`; `seed` picks the draw. Empty when the song is not indexed.
    pub(crate) fn mix_instant(core: &Core, id: &str, limit: usize, seed: u64) -> Vec<Song> {
        instant(&core.db.lock(), id, limit, seed, db::now_ms()).unwrap()
    }

    use super::*;
    use std::collections::HashSet;

    use crate::history::tests::{listen, skip, song, DAY, NOW};

    fn ids(l: &[Song]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    fn excluded(core: &Core) -> i64 {
        core.db.lock().query_row("SELECT count(*) FROM mix_excluded", [], |r| r.get(0)).unwrap()
    }

    fn adjacent_artists(l: &[Song]) -> usize {
        l.windows(2).filter(|w| w[0].artist == w[1].artist).count()
    }

    /// 4 genres x 5 artists x 10 songs, years spread over four decades.
    fn library(core: &Core) -> Vec<Song> {
        let genres = ["Rock", "Jazz", "Electronic", "Folk"];
        let mut all = Vec::new();
        for (g, genre) in genres.iter().enumerate() {
            for a in 0..5 {
                for t in 0..10 {
                    let artist = format!("{genre} Artist {a}");
                    all.push(song(&format!("{g}-{a}-{t}"), &format!("Track {t}"), &artist, &format!("{artist} LP{}", t / 5), genre, 1970 + (g as u32) * 10 + t as u32));
                }
            }
        }
        db::index(&mut core.db.lock(), &[], &[], &all).unwrap();
        all
    }

    #[test]
    fn mixes_are_empty_without_index() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        {
            let c = core.db.lock();
            assert!(quick_picks(&c, 20, 1, NOW).unwrap().is_empty());
            assert!(discover(&c, 20, 1, NOW, &Known::default()).unwrap().is_empty());
            assert!(listen_again(&c, 20, 1, NOW).unwrap().is_empty());
            assert!(rewind(&c, 20, 1, NOW).unwrap().is_empty());
            assert!(top(&c, 20, NOW).unwrap().is_empty());
        }
        assert!(mix_instant(&core, "nope", 20, 1).is_empty());
        assert_eq!(excluded(&core), 0);
    }

    #[test]
    fn picks_and_again() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        let (loved, today, hated) = (&all[0], &all[1], &all[2]);
        for d in 4..8 {
            listen(&core, loved, NOW - d * DAY);
        }
        listen(&core, today, NOW - DAY);
        skip(&core, hated, NOW - 5 * DAY);
        let mut starred = all[60].clone();
        starred.starred = true;
        let mut rated = all[61].clone();
        rated.user_rating = 5;
        db::index(&mut core.db.lock(), &[], &[], &[starred, rated]).unwrap();

        let c = core.db.lock();
        let picks = quick_picks(&c, 10, 1, NOW).unwrap();
        let mut got = ids(&picks);
        got.sort();
        assert_eq!(got, vec![loved.id.as_str(), all[60].id.as_str(), all[61].id.as_str()]);
        assert_eq!(ids(&picks), ids(&quick_picks(&c, 10, 1, NOW).unwrap()));
        // Three days later, today's song has rested.
        assert!(ids(&quick_picks(&c, 10, 1, NOW + 3 * DAY).unwrap()).contains(&today.id.as_str()));
        assert!(quick_picks(&c, 0, 1, NOW).unwrap().is_empty());

        // Listen again is recent and top is by plays.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        for (i, s) in all.iter().step_by(10).take(5).enumerate() {
            for d in 0..=i as i64 {
                listen(&core, s, NOW - d * DAY);
            }
        }
        listen(&core, &all[55], NOW - 100 * DAY);
        let c = core.db.lock();
        assert_eq!(ids(&top(&c, 3, NOW).unwrap()), vec!["0-4-0", "0-3-0", "0-2-0"]);
        assert_eq!(top(&c, 50, NOW).unwrap().len(), 6);
        let again = listen_again(&c, 10, 2, NOW).unwrap();
        assert_eq!(again.len(), 5, "the one from 100 days ago is not recent");
        assert_eq!(ids(&again), ids(&listen_again(&c, 10, 2, NOW).unwrap()));
    }

    #[test]
    fn rewind_brings_back_old_favourites() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        let (old, recent, once, skipped) = (&all[0], &all[10], &all[20], &all[30]);
        for d in 0..4 {
            listen(&core, old, NOW - (200 + d) * DAY);
            listen(&core, recent, NOW - (200 + d) * DAY);
            listen(&core, skipped, NOW - (200 + d) * DAY);
        }
        listen(&core, recent, NOW - 10 * DAY);
        listen(&core, once, NOW - 200 * DAY);
        for d in 0..5 {
            skip(&core, skipped, NOW - (150 + d) * DAY);
        }
        let c = core.db.lock();
        assert_eq!(ids(&rewind(&c, 10, 1, NOW).unwrap()), [old.id.as_str()], "played lately, heard once, skipped more than heard: not a rewind");
    }

    #[test]
    fn discover_mixes() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        for s in all.iter().filter(|s| s.artist == "Jazz Artist 0").take(4) {
            for d in 0..3 {
                listen(&core, s, NOW - d * DAY);
            }
        }
        skip(&core, &all[0], NOW);
        let c = core.db.lock();
        let (mut jazz, mut total) = (0, 0);
        for seed in 0..20 {
            let mix = discover(&c, 20, seed, NOW, &Known::default()).unwrap();
            assert_eq!(mix.len(), 20);
            assert_eq!(adjacent_artists(&mix), 0);
            assert!(mix.iter().all(|s| s.id != all[0].id), "skipped");
            assert!(mix.iter().all(|s| !(s.artist == "Jazz Artist 0" && s.title.as_str() < "Track 4")), "played");
            assert!(mix.iter().filter(|s| s.artist == "Jazz Artist 0").count() <= 4, "per-artist cap");
            jazz += mix.iter().filter(|s| s.genre.as_deref() == Some("Jazz")).count();
            total += mix.len();
        }
        assert!(jazz * 2 > total, "{jazz}/{total} jazz; a quarter of the library is");
        assert_eq!(ids(&discover(&c, 20, 5, NOW, &Known::default()).unwrap()), ids(&discover(&c, 20, 5, NOW, &Known::default()).unwrap()));
        assert_ne!(ids(&discover(&c, 20, 5, NOW, &Known::default()).unwrap()), ids(&discover(&c, 20, 6, NOW, &Known::default()).unwrap()));

        // Discover without history spans genres.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        library(&core);
        let mix = discover(&core.db.lock(), 30, 1, NOW, &Known::default()).unwrap();
        assert_eq!(mix.len(), 30);
        assert!(mix.iter().map(|s| s.genre.clone()).collect::<HashSet<_>>().len() > 1);
    }

    /// Discover reads the library in turns with its writers: whatever one does between two of its reads, a
    /// draw holds no song that is gone by its end, and nothing of a library cleared meanwhile.
    #[test]
    fn a_discover_draw_outlives_no_song() {
        let draw = |at: usize, write: &str| {
            let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
            let songs: Vec<Song> = library(&core).into_iter().enumerate().map(|(i, s)| Song { play_count: (i % 4) as u32, starred: i % 9 == 0, ..s }).collect();
            db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
            let turns = std::cell::Cell::new(0);
            let drawn = discover_in_turns(|| {
                let c = core.db.lock();
                turns.set(turns.get() + 1);
                if turns.get() == at {
                    c.execute_batch(write).unwrap();
                }
                c
            }, 50, 1, NOW, &Known::default()).unwrap();
            let gone = drawn.iter().filter(|s| !core.db.lock().prepare("SELECT 1 FROM items WHERE kind=2 AND id=?1").unwrap().exists([&s.id]).unwrap()).count();
            (drawn, gone, turns.get())
        };
        let (whole, _, turns) = draw(0, "");
        assert_eq!(whole.len(), 50);
        for at in 1..=turns {
            let (halved, gone, _) = draw(at, "DELETE FROM items WHERE rowid % 2");
            assert!(gone == 0 && !halved.is_empty(), "{gone} gone of {}, turn {at}", halved.len());
            assert!(draw(at, "DELETE FROM items").0.is_empty(), "cleared at turn {at}");
            let (played, gone, _) = draw(at, "UPDATE items SET play_count=9, starred=1 WHERE rowid % 2; INSERT OR REPLACE INTO song_stats(server, song_id, plays, skips, last_played_ms, heard_ms_total, taste) SELECT server, id, 3, 0, 1, 1, 1 FROM items WHERE kind=2");
            assert!(gone == 0 && !played.is_empty(), "turn {at}");
        }
    }

    /// Discover offers what the user hasn't found: no favorite, nothing in a playlist or heard on another
    /// device, and not the last draw again. A library too small for that gives what it has.
    #[test]
    fn discover_leaves_out_what_is_known() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut all = library(&core);
        for s in &mut all {
            // Of each artist's ten songs: a favorite, one played elsewhere, one rated, seven left.
            match &s.id[4..] {
                "0" => s.starred = true,
                "1" => s.play_count = 5,
                "2" => s.user_rating = 4,
                _ => {}
            }
        }
        db::index(&mut core.db.lock(), &[], &[], &all).unwrap();
        let c = core.db.lock();
        let keys = |l: &[Song]| l.iter().map(Keyed::key).collect::<HashSet<_>>();
        let playlisted: HashSet<ItemKey> = all.iter().filter(|s| s.id.ends_with("-3")).map(Keyed::key).collect();
        let first = discover(&c, 50, 1, NOW, &Known { playlisted: playlisted.clone(), ..Known::default() }).unwrap();
        assert_eq!(first.len(), 50);
        assert!(first.iter().all(|s| s.id[4..].parse::<u32>().unwrap() > 3), "{:?}", ids(&first));
        let second = discover(&c, 50, 2, NOW, &Known { playlisted: playlisted.clone(), shown: keys(&first), ..Known::default() }).unwrap();
        assert!(keys(&first).is_disjoint(&keys(&second)), "120 songs are new: a second draw of 50 has others");

        // Everything new shown and the rest in playlists: those come before nothing at all, favorites never.
        let everything = keys(&all);
        let last = discover(&c, 50, 3, NOW, &Known { playlisted: everything.clone(), shown: everything, ..Known::default() }).unwrap();
        assert_eq!(last.len(), 50);
        assert!(last.iter().all(|s| !s.starred && s.play_count == 0 && s.user_rating == 0));

        // A small library heard whole still fills a draw, sooner with what was heard least.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut heard = library(&core);
        heard.truncate(60);
        heard.iter_mut().enumerate().for_each(|(i, s)| s.play_count = if i % 2 == 0 { 3 } else { 300 });
        let rest: Vec<Song> = library(&core).into_iter().skip(60).map(|s| Song { starred: true, ..s }).collect();
        db::index(&mut core.db.lock(), &[], &[], &[heard.clone(), rest].concat()).unwrap();
        let c = core.db.lock();
        assert_eq!(discover(&c, 50, 1, NOW, &Known::default()).unwrap().len(), 50);
        let few = discover(&c, 20, 1, NOW, &Known { shown: keys(&heard), ..Known::default() }).unwrap();
        assert!(few.iter().filter(|s| s.play_count == 3).count() > 14, "{:?}", ids(&few));

        // An artist the sources say is like the favorites comes more often than one nobody named.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        library(&core);
        let c = core.db.lock();
        let near: std::collections::HashMap<String, f64> = [("ar-folk artist 2".to_string(), 1.0)].into();
        let count = |known: &Known| (0..20).flat_map(|seed| discover(&c, 20, seed, NOW, known).unwrap()).filter(|s| s.artist == "Folk Artist 2").count();
        let (named, unnamed) = (count(&Known { near, ..Known::default() }), count(&Known::default()));
        assert!(named > unnamed * 3 / 2, "{named} against {unnamed}");
    }

    #[test]
    fn instant_mix_stays_near_seed() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        let seed_song = all.iter().find(|s| s.id == "2-1-3").unwrap();
        let mix = mix_instant(&core, &seed_song.id, 25, 1);
        assert_eq!(mix.len(), 25);
        assert_eq!(&mix[0], seed_song);
        assert_eq!(mix.iter().filter(|s| s.id == seed_song.id).count(), 1);
        assert_ne!(mix[1].artist, seed_song.artist);
        let near = mix.iter().filter(|s| s.genre == seed_song.genre || s.year / 10 == seed_song.year / 10).count();
        assert_eq!(near, 25);
        assert!(mix.iter().filter(|s| s.genre == seed_song.genre).count() > 12);
        assert_eq!(ids(&mix), ids(&mix_instant(&core, &seed_song.id, 25, 1)));
        assert_eq!(mix_instant(&core, &seed_song.id, 1, 1), vec![seed_song.clone()]);
        assert!(mix_instant(&core, &seed_song.id, 0, 1).is_empty());

        // No genre or year: a mix of one.
        let bare = Song { id: "bare".into(), title: "Ünïcödé".into(), ..Default::default() };
        db::index(&mut core.db.lock(), &[], &[], std::slice::from_ref(&bare)).unwrap();
        assert_eq!(mix_instant(&core, "bare", 10, 1), vec![bare]);
    }

    #[test]
    fn excluding_a_song_can_be_undone() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.mix_excluded_set(ItemKey::own("a"), true).unwrap();
        assert_eq!(core.mix_excluded_songs().unwrap(), [ItemKey::own("a")]);
        core.mix_excluded_set(ItemKey::own("a"), false).unwrap();
        assert!(core.mix_excluded_songs().unwrap().is_empty());
    }

    #[test]
    fn excluded_songs_stay_out_of_mixes() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all = library(&core);
        let out: Vec<&Song> = all.iter().filter(|s| s.artist == "Rock Artist 0").collect();
        for s in &out {
            listen(&core, s, NOW - 10 * DAY);
            core.mix_excluded_set(ItemKey::own(&s.id), true).unwrap();
        }
        core.mix_excluded_set(ItemKey::own(&out[0].id), true).unwrap();
        assert_eq!(excluded(&core), 10);
        let c = core.db.lock();
        assert!(quick_picks(&c, 50, 1, NOW).unwrap().is_empty());
        assert!(listen_again(&c, 50, 1, NOW).unwrap().is_empty());
        assert!(top(&c, 50, NOW).unwrap().is_empty());
        drop(c);

        core.mix_excluded_set(ItemKey::own(&out[0].id), false).unwrap();
        assert_eq!(ids(&top(&core.db.lock(), 50, NOW).unwrap()), vec![out[0].id.as_str()]);
        core.db.lock().execute("DELETE FROM mix_excluded", []).unwrap();
        assert_eq!(top(&core.db.lock(), 50, NOW).unwrap().len(), 10);
    }

    #[test]
    fn mix_queries_use_expression_indexes() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let c = core.db.lock();
        let plan = |cond: &str| -> String {
            let sql = format!("EXPLAIN QUERY PLAN SELECT i.id FROM items i LEFT JOIN song_stats s ON s.server=i.server AND s.song_id=i.id WHERE {SONGS} AND {cond}");
            let mut st = c.prepare(&sql).unwrap();
            let rows = st.query_map([], |r| r.get::<_, String>(3)).unwrap();
            rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
        };
        let played = format!("EXPLAIN QUERY PLAN SELECT i.id FROM {} WHERE {SONGS} AND s.plays>0 ORDER BY s.plays DESC, i.rowid LIMIT 50", nori_library::mixes::PLAYED);
        let first: String = c.query_row(&played, [], |r| r.get(3)).unwrap();
        assert!(first.starts_with("SEARCH s "), "the songs played lead, not the library: {first}");
        assert!(plan("i.genre='x' COLLATE NOCASE").contains("items_genre"));
        assert!(plan("i.artist_id='x'").contains("items_artist"));
        assert!(plan("i.year BETWEEN 1 AND 2").contains("items_year"));
        assert!(plan("i.starred=1").contains("items_starred"));
        assert!(plan("i.user_rating>=4").contains("items_rated"));
    }
}
