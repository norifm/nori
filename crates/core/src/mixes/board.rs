//! The "For you" row's draws, held per core. Its contents are nori-library's.

use std::collections::HashSet;

use crate::{db, Core, Song};
use nori_model::Keyed;
use nori_library::pages::total_seconds;
use nori_library::search::distinct;

pub use nori_library::mixes::board::*;

/// The `kv` key the draws are stored under (cleared with the library, `db::clear_library`).
pub(crate) const STORED: &str = "mix_draws";

impl Core {
    fn board<R>(&self, f: impl FnOnce(&mut Board) -> R) -> R {
        f(&mut self.board.lock())
    }

    fn favourites(&self) -> Option<Vec<Song>> {
        let marks = self.stars.lock().clone();
        self.board(|b| b.favourites.as_ref().map(|songs| songs.iter()
            .filter(|s| marks.kept(crate::client::Starrable::Song, &s.id)).cloned().collect()))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Draws missing or outdated mixes in row order when listening history is enabled.
    pub fn mix_warm(&self, today_epoch_day: i64) -> MixWarm {
        let mut out = MixWarm { changed: false, needs_fallback: vec![] };
        // Home still shows favorites with history off. Skip both indexed draws and server fallbacks.
        if !self.session.settings.in_effect(|p| p.taste_model) {
            return out;
        }
        for spec in &MIXES {
            match self.mix_draw(spec.id.into(), today_epoch_day, false, None) {
                MixDraw::Drawn => out.changed = true,
                MixDraw::NeedsFallback => out.needs_fallback.push(spec.id.into()),
                MixDraw::Kept | MixDraw::Unknown => {}
            }
        }
        out
    }

    /// Stores the favourites mix without provider songs. Session marks are applied when read.
    /// True when the stored songs changed.
    pub fn mix_favourites(&self, starred_songs: Vec<Song>) -> bool {
        let kept = distinct(starred_songs.into_iter().filter(|s| !s.is_provider()), Keyed::key);
        self.board(|b| {
            let changed = b.favourites.as_ref() != Some(&kept);
            b.favourites = Some(kept);
            changed
        })
    }

    /// The row's tiles with drawn covers: favourites, then the mixes when `taste`. A tile whose songs are
    /// known and none is left out; one not drawn yet stays, loading.
    pub fn mix_cards(&self, taste: bool) -> Vec<MixTile> {
        let mut tiles = mix_tiles(taste);
        let marks = self.stars.lock().clone();
        let mut empty = vec![false; tiles.len()];
        self.board(|b| {
            if let Some(favourites) = &b.favourites {
                let kept: Vec<&Song> = favourites.iter().filter(|s| marks.kept(crate::client::Starrable::Song, &s.id)).collect();
                tiles[0].covers = cover_ids(kept.iter().copied());
                empty[0] = kept.is_empty();
            }
            for ((tile, spec), empty) in tiles.iter_mut().skip(1).zip(&MIXES).zip(empty.iter_mut().skip(1)) {
                if let Some(d) = b.drawn.get(spec.id) {
                    tile.covers = cover_ids(&d.songs);
                    *empty = d.songs.is_empty();
                }
            }
        });
        let mut empty = empty.into_iter();
        tiles.retain(|_| !empty.next().unwrap_or(false));
        tiles
    }

    /// One mix's page.
    pub fn mix_page(&self, id: String) -> MixLookup {
        if id == FAVOURITES_MIX {
            return match self.favourites() {
                Some(songs) => MixLookup::Ready {
                    sheet: MixSheet { id, name: MixName::Favourites, covers: cover_ids(&songs), seconds: total_seconds(&songs), songs, refreshable: false, favourites: true },
                },
                None => MixLookup::NotDrawn,
            };
        }
        let Some(spec) = spec_of(&id) else { return MixLookup::Unknown };
        self.board(|b| match b.drawn.get(spec.id) {
            Some(d) => MixLookup::Ready {
                sheet: MixSheet { id: spec.id.into(), name: spec.name, songs: d.songs.clone(), covers: cover_ids(&d.songs), refreshable: spec.refreshable(), favourites: false, seconds: total_seconds(&d.songs) },
            },
            None => MixLookup::NotDrawn,
        })
    }
}

impl Core {
    /// Whether Home needs a new period's draws before showing the tiles.
    pub(crate) fn mix_due(&self, today_epoch_day: i64) -> bool {
        self.board(|b| MIXES.iter().any(|s| b.drawn.get(s.id).is_none_or(|d| d.period != s.period(today_epoch_day))))
    }

    /// Updates Top songs or draws a missing mix for the period (`again`: redraw). `today_epoch_day` is the local
    /// date. `fallback` carries random server songs after [MixDraw::NeedsFallback].
    pub(crate) fn mix_draw(&self, id: String, today_epoch_day: i64, again: bool, fallback: Option<Vec<Song>>) -> MixDraw {
        let Some(spec) = spec_of(&id) else { return MixDraw::Unknown };
        // Weekly mixes keep one seed for seven days.
        let period = spec.period(today_epoch_day);
        let last = || self.board(|b| b.drawn.get(spec.id).map(|d| (d.period, d.generation)));
        let check_top = spec.kind == Kind::Top && fallback.is_none();
        if !check_top && !again && last().is_some_and(|(p, _)| p == period) {
            return MixDraw::Kept;
        }
        // It may have been drawn by the time it is this one's turn.
        let _turn = self.drawing.lock();
        let generation = match last() {
            Some((p, g)) if p == period && !again => {
                return if check_top { self.refresh_top(spec.id, period, g + 1) } else { MixDraw::Kept };
            }
            Some((p, g)) if p == period => g + 1,
            _ => 0,
        };
        // Offset so weekly seeds never equal a daily one.
        let seed = period * 1_000 + generation + if spec.weekly { 7_000_000 } else { 0 };
        // Discover brings what the user hasn't found, so it needs to know what they have.
        let discover = spec.kind == Kind::Discover;
        let mut before: Vec<String> = Vec::new();
        if discover {
            before = self.board(|b| b.drawn.get(spec.id).map(|d| d.shown().take(SHOWN).collect())).unwrap_or_default();
        }
        // A favorite of this session, not in the index yet.
        let marks = self.stars.lock().clone();
        let offered = |s: &Song| !s.is_provider() && !(discover && marks.get(crate::client::Starrable::Song, &s.id).unwrap_or(s.starred));
        let random_top = spec.kind == Kind::Top && fallback.is_some();
        let songs = match fallback {
            Some(random) => {
                // Random songs bypass the indexed pools' exclusion check.
                let mut seen: HashSet<_> = match self.mix_excluded_songs() {
                    Ok(excluded) => excluded.into_iter().collect(),
                    Err(e) => {
                        crate::alog::info(&format!("mixes: cannot check exclusions for random songs: {e}"));
                        return MixDraw::Kept;
                    }
                };
                random.into_iter().filter(offered).filter(|s| seen.insert(s.key())).collect()
            }
            None => {
                let known = if discover { self.discover_known(&before) } else { Default::default() };
                let songs = distinct(draw(|| self.db.lock(), spec.kind, seed as u64, db::now_ms(), &known).into_iter().filter(offered), Keyed::key);
                // Empty without history: fall back to random server songs.
                if songs.is_empty() {
                    return MixDraw::NeedsFallback;
                }
                songs
            }
        };
        let drawn = Drawn { songs, period, generation, before, fallback: random_top };
        self.store_draw(spec.id, drawn)
    }

    /// The other mixes keep their draw. Top songs can change after a listen, a profile merge or
    /// indexing a song again. Check the revision before reading so a concurrent write is seen next time.
    fn refresh_top(&self, id: &'static str, period: i64, generation: i64) -> MixDraw {
        let c = self.db.lock();
        let revision = crate::db_revision(&c).ok();
        if revision.is_some() && self.board(|b| b.top_checked == revision) {
            return MixDraw::Kept;
        }
        let songs = match super::top(&c, DRAW, db::now_ms()) {
            Ok(songs) => distinct(songs.into_iter().filter(|s| !s.is_provider()), Keyed::key),
            Err(e) => {
                crate::alog::info(&format!("mixes: keeping the last Top songs: {e}"));
                return MixDraw::Kept;
            }
        };
        drop(c);
        let same = self.board(|b| {
            b.top_checked = revision;
            b.drawn.get(id).is_some_and(|d| if d.fallback { songs.is_empty() } else { d.songs == songs })
        });
        if same {
            return MixDraw::Kept;
        }
        self.store_draw(id, Drawn { songs, period, generation, before: Vec::new(), fallback: false })
    }

    fn store_draw(&self, id: &'static str, drawn: Drawn) -> MixDraw {
        let stored = self.board(|b| {
            b.drawn.insert(id, drawn);
            db::pack(&b.drawn)
        });
        if let Err(e) = stored.and_then(|bytes| db::kv_put(&self.db.lock(), STORED, &bytes)) {
            crate::alog::info(&format!("mixes: the draw is not stored: {e}"));
        }
        MixDraw::Drawn
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db;
    use crate::history::tests::song;
    use crate::mixes::discover;

    fn ids(l: &[Song]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    fn sheet(core: &Core, id: &str) -> MixSheet {
        match core.mix_page(id.into()) {
            MixLookup::Ready { sheet } => sheet,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn empty_index_falls_back_once() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        assert_eq!(core.mix_draw("nope".into(), 100, false, None), MixDraw::Unknown);
        assert!(matches!(core.mix_page("nope".into()), MixLookup::Unknown));
        assert_eq!(core.mix_page("discover".into()), MixLookup::NotDrawn);
        assert_eq!(core.mix_draw("discover".into(), 100, false, None), MixDraw::NeedsFallback);
        let random = vec![song("r1", "t", "a", "b", "", 0), song("ext-r2", "t", "a", "b", "", 0), song("r1", "t", "a", "b", "", 0)];
        assert_eq!(core.mix_draw("discover".into(), 100, false, Some(random)), MixDraw::Drawn);
        assert_eq!(ids(&sheet(&core, "discover").songs), ["r1"]);
        assert_eq!(core.mix_draw("discover".into(), 100, false, None), MixDraw::Kept);
        // An empty fallback still counts as this period's draw.
        assert_eq!(core.mix_draw("top".into(), 100, false, None), MixDraw::NeedsFallback);
        assert_eq!(core.mix_draw("top".into(), 100, false, Some(vec![])), MixDraw::Drawn);
        assert_eq!(core.mix_draw("top".into(), 100, false, None), MixDraw::Kept);
        assert!(!sheet(&core, "top").refreshable);
        assert!(core.mix_due(100));
        let warm = core.mix_warm(100);
        assert_eq!(warm.needs_fallback, ["quick-picks", "rewind", "listen-again"]);
        assert!(!warm.changed);
    }

    #[test]
    fn random_mix_songs_respect_exclusions_per_source() {
        use crate::client::tests::block;
        let (_dir, group, a, b) = crate::sources::tests::saved_group();
        a.route("getRandomSongs", r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"1","title":"One","isDir":false}]}}}"#);
        b.route("getRandomSongs", r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"1","title":"Two","isDir":false}]}}}"#);
        let key = |source: &str| crate::ItemKey { source: Some(source.into()), id: "1".into() };
        let rewind = || block(group.mix_songs("rewind".into())).unwrap().iter().map(Keyed::key).collect::<Vec<_>>();
        group.core.mix_excluded_set(key("a"), true).unwrap();
        assert_eq!(rewind(), [key("b")]);

        group.core.db.lock().execute_batch("ALTER TABLE mix_excluded RENAME TO unavailable").unwrap();
        assert!(!block(group.mix_ensure("rewind".into(), true)));
        assert_eq!(rewind(), [key("b")], "keep the draw while exclusions cannot be checked");
        group.core.db.lock().execute_batch("ALTER TABLE unavailable RENAME TO mix_excluded").unwrap();

        group.core.mix_excluded_set(key("a"), false).unwrap();
        assert!(block(group.mix_ensure("rewind".into(), true)));
        assert_eq!(rewind(), [key("a"), key("b")]);
    }

    #[test]
    fn mixes_are_due_until_each_is_drawn_for_the_day() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let day = 7 * 3000;
        for spec in &MIXES {
            assert!(core.mix_due(day), "{} is not drawn yet", spec.id);
            core.mix_draw(spec.id.into(), day, false, Some(vec![song("s", "t", "A", "LP", "Rock", 1990)]));
        }
        assert_eq!([day, day + 1].map(|d| core.mix_due(d)), [false, true]);
    }

    #[test]
    fn draws_follow_period() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let all: Vec<Song> = (0..60).map(|i| song(&format!("s{i}"), "t", &format!("Artist {}", i % 12), &format!("LP {i}"), "Rock", 1990)).collect();
        db::index(&mut core.db.lock(), &[], &[], &all).unwrap();
        let today = 20_000;
        // Without history Discover is a seeded walk, so its draw is predictable.
        let expected = |seed: i64| ids(&discover(&core.db.lock(), DRAW, seed as u64, db::now_ms(), &Default::default()).unwrap()).into_iter().map(String::from).collect::<Vec<_>>();
        assert_eq!(core.mix_draw("discover".into(), today, false, None), MixDraw::Drawn);
        let first = sheet(&core, "discover").songs;
        assert!(!first.is_empty());
        assert_eq!(ids(&first), expected(today * 1000));
        assert_eq!(core.mix_draw("discover".into(), today, false, None), MixDraw::Kept);
        assert_eq!(core.mix_draw("discover".into(), today, true, None), MixDraw::Drawn);
        let second = sheet(&core, "discover").songs;
        let left = |shown: &[Song]| all.iter().filter(|s| !ids(shown).contains(&s.id.as_str())).map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!((first.len(), second.len()), (DRAW, DRAW));
        assert!(left(&first).iter().all(|id| ids(&second).contains(&id.as_str())), "a redraw brings every song the first left out");
        assert_eq!(core.mix_draw("discover".into(), today + 1, false, None), MixDraw::Drawn);
        assert_ne!(sheet(&core, "discover").songs, second, "another day");
        // Rewind is weekly: one draw for the seven days, a new one after.
        assert_eq!(core.mix_draw("rewind".into(), 7 * 3000, false, Some(all[..3].to_vec())), MixDraw::Drawn);
        assert_eq!(core.mix_draw("rewind".into(), 7 * 3000 + 6, false, None), MixDraw::Kept);
        assert_eq!(core.mix_draw("rewind".into(), 7 * 3001, false, None), MixDraw::NeedsFallback);
        let cards = core.mix_cards(true);
        assert_eq!(cards.len(), 6);
        assert_eq!(cards[2].id, "discover");
        assert_eq!(cards[2].covers.len(), 4);
        assert!(cards[1].covers.is_empty());
    }

    #[test]
    fn a_draw_and_its_redraws_outlast_a_restart() {
        let dir = nori_testdir::TempDir::new("mix-draws");
        let path = dir.path().join("nori.db").to_string_lossy().into_owned();
        let today = 20_000;
        let drawn = {
            let core = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
            let all: Vec<Song> = (0..60).map(|i| song(&format!("s{i}"), "t", &format!("Artist {}", i % 12), &format!("LP {i}"), "Rock", 1990)).collect();
            db::index(&mut core.db.lock(), &[], &[], &all).unwrap();
            assert_eq!(core.mix_draw("discover".into(), today, false, None), MixDraw::Drawn);
            assert_eq!(core.mix_draw("discover".into(), today, true, None), MixDraw::Drawn);
            // Listening since would draw another mix from the same seed.
            db::index(&mut core.db.lock(), &[], &[], &[song("new", "t", "Someone", "New LP", "Rock", 2020)]).unwrap();
            sheet(&core, "discover").songs
        };
        let core = Core::new(path, "t".into(), Default::default()).unwrap();
        assert_eq!(core.mix_cards(true)[2].covers.len(), 4, "the tile has its covers before any draw");
        assert_eq!(core.mix_draw("discover".into(), today, false, None), MixDraw::Kept);
        assert_eq!(sheet(&core, "discover").songs, drawn);
        assert_eq!(core.mix_draw("discover".into(), today, true, None), MixDraw::Drawn);
        assert_ne!(sheet(&core, "discover").songs, drawn, "the next redraw, not the one already shown");
    }

    #[test]
    fn top_songs_includes_listens_after_home_opened_and_across_restarts() {
        use crate::history::tests::{listen, DAY, NOW};
        let dir = nori_testdir::TempDir::new("top-songs");
        let path = dir.join("nori.db").display().to_string();
        let open = || Core::new(path.clone(), "t".into(), Default::default()).unwrap();
        let tracks: Vec<_> = (0..31).map(|i| song(&i.to_string(), "t", "a", "b", "", 0)).collect();
        let day = NOW / DAY;
        {
            let core = open();
            for s in &tracks[..2] {
                listen(&core, s, NOW - DAY);
            }
            core.mix_warm(day);
            assert_eq!(sheet(&core, "top").songs.len(), 2);
            for s in tracks[2..].iter().chain(&tracks[2..4]) {
                listen(&core, s, NOW);
            }
        }
        let core = open();
        assert!(core.mix_warm(day).changed);
        let top = sheet(&core, "top");
        assert_eq!(top.songs.len(), 31);
        assert_eq!(&top.songs[..2], &tracks[2..4]);
        assert_eq!(core.mix_draw("top".into(), day, false, None), MixDraw::Kept);
        listen(&core, &tracks[1], NOW);
        assert_eq!(core.mix_draw("top".into(), day, false, None), MixDraw::Drawn);
        assert_eq!(sheet(&core, "top").songs[0], tracks[1]);
    }

    #[test]
    fn top_songs_picks_up_a_profile_merge_and_entries_indexed_later() {
        use crate::history::tests::{listen, NOW};
        let dir = nori_testdir::TempDir::new("top-merge");
        let path = dir.join("nori.db").display().to_string();
        let home = Core::new(path.clone(), "home".into(), Default::default()).unwrap();
        let other = Core::new(path.clone(), "other".into(), Default::default()).unwrap();
        let first = song("a", "One", "A", "B", "", 0);
        let second = song("b", "Two", "A", "B", "", 0);
        let third = song("c", "Three", "A", "B", "", 0);
        listen(&home, &first, NOW);
        db::index(&mut home.db.lock(), &[], &[], std::slice::from_ref(&second)).unwrap();
        listen(&other, &second, NOW);
        listen(&other, &third, NOW);
        let top = || {
            home.mix_draw("top".into(), 100, false, None);
            sheet(&home, "top").songs
        };
        assert_eq!(ids(&top()), ["a"]);
        assert_eq!(home.mix_draw("top".into(), 100, false, None), MixDraw::Kept);
        db::merge_server(&mut db::open_app(&path).unwrap(), "other", "home").unwrap();
        assert_eq!(ids(&top()), ["a", "b"]);
        db::index(&mut home.db.lock(), &[], &[], &[third]).unwrap();
        assert_eq!(ids(&top()), ["a", "b", "c"]);
    }

    #[test]
    fn a_mix_with_nothing_in_it_has_no_tile() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let ids = |core: &Core| core.mix_cards(true).into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(&core).len(), 6, "not drawn yet: loading");
        assert_eq!(core.mix_draw("discover".into(), 100, false, Some(vec![])), MixDraw::Drawn);
        core.mix_favourites(vec![song("ext-1", "t", "a", "b", "", 0)]);
        assert_eq!(ids(&core), ["quick-picks", "rewind", "listen-again", "top"]);
    }

    #[test]
    fn favourites_follow_marks_per_core() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let other = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        assert_eq!(core.mix_page(FAVOURITES_MIX.into()), MixLookup::NotDrawn);
        let starred = vec![song("1", "t", "a", "b", "", 0), song("2", "t", "a", "b", "", 0), song("ext-3", "t", "a", "b", "", 0), song("1", "t", "a", "b", "", 0)];
        assert!(core.mix_favourites(starred.clone()));
        assert!(!core.mix_favourites(starred.clone()));
        assert_eq!(ids(&sheet(&core, FAVOURITES_MIX).songs), ["1", "2"]);
        core.stars.lock().insert(crate::client::Starrable::Song, "1".into(), false);
        // A mark changes the page and tile before another favourites read.
        let fav = sheet(&core, FAVOURITES_MIX);
        assert_eq!(ids(&fav.songs), ["2"]);
        assert!(fav.favourites && !fav.refreshable);
        assert_eq!(core.mix_cards(false)[0].covers, ["cv-2"]);
        core.stars.lock().restore(crate::client::Starrable::Song, "1".into(), false, None);
        assert_eq!(ids(&sheet(&core, FAVOURITES_MIX).songs), ["1", "2"], "a refused unstar restores the row without refetching");
        assert_eq!(core.mix_cards(false)[0].covers, ["cv-1", "cv-2"]);
        assert_eq!(other.mix_page(FAVOURITES_MIX.into()), MixLookup::NotDrawn);
        // Marks are per core too.
        other.mix_favourites(starred);
        assert_eq!(ids(&sheet(&other, FAVOURITES_MIX).songs), ["1", "2"]);
    }
}
