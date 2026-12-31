//! Smart playlists stay in Rust. Only the selected playlist needs its rules.

use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::{db, mixes, model::*, Core, Result};
use draft::SmartEdit;

pub use nori_library::smart::*;

/// Validate before opening a session or taking the database lock.
pub struct SmartSave {
    id: String,
    name: String,
    packed: Vec<u8>,
}

impl SmartSave {
    pub fn prepare(edit: SmartEdit) -> Result<Self> {
        let rules = draft::rules(&edit)?;
        let name = if edit.name.trim().is_empty() { String::new() } else { edit.name };
        Ok(Self { id: edit.id, name, packed: db::pack(&rules)? })
    }

    pub fn store(self, core: &Core) -> Result<String> {
        let c = core.db.lock();
        let now = db::now_ms();
        let id = if self.id.is_empty() {
            let stored: i64 = c.query_row("SELECT count(*) FROM smart_playlists WHERE server=sid()", [], |r| r.get(0))?;
            format!("sp-{:x}", mixes::Rng::new(now as u64 ^ (stored as u64) << 48).next_u64())
        } else {
            self.id
        };
        c.execute("INSERT OR REPLACE INTO smart_playlists(server, id, name, packed, updated_ms) VALUES(sid(), ?1, ?2, ?3, ?4)", params![id, self.name, self.packed, now])?;
        Ok(id)
    }
}

impl Core {
    fn smart_rules(&self, id: &str) -> Result<Option<(String, Value)>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT name, packed FROM smart_playlists WHERE server=sid() AND id=?1")?;
        Ok(st.query_row([id], |r| Ok((r.get(0)?, db::unpack(r, 1)?))).optional()?)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Stored smart playlists, newest first.
    pub fn smart_list(&self) -> Result<Vec<SmartPlaylist>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT id, name FROM smart_playlists WHERE server=sid() ORDER BY updated_ms DESC, id")?;
        let rows = st.query_map([], |r| Ok(SmartPlaylist { id: r.get(0)?, name: r.get(1)?, builtin: None }))?;
        Ok(db::decoded(rows, "smart playlists")?)
    }

    pub fn smart_save(&self, edit: SmartEdit) -> Result<String> {
        SmartSave::prepare(edit)?.store(self)
    }

    /// None for a missing playlist or a nested group the flat form cannot edit.
    pub fn smart_edit(&self, id: String) -> Result<Option<SmartEdit>> {
        if let Some(edit) = draft::starting_edit(&id) {
            return Ok(Some(edit));
        }
        Ok(self.smart_rules(&id)?.and_then(|(name, tree)| draft::read(id, name, &tree)))
    }

    pub fn smart_delete(&self, id: String) -> Result<()> {
        self.db.lock().execute("DELETE FROM smart_playlists WHERE server=sid() AND id=?1", [id])?;
        Ok(())
    }

    /// The first `limit` songs and their total length.
    pub fn smart_page(&self, id: String, limit: u32) -> Result<Option<SmartPage>> {
        let (name, tree, builtin) = match builtin(&id) {
            Some(kind) => (String::new(), builtin_rules(kind), Some(kind)),
            None => {
                let Some((name, tree)) = self.smart_rules(&id)? else { return Ok(None) };
                (name, tree, None)
            }
        };
        let def = definition(&tree)?;
        let songs = run(&self.db.lock(), &def, 0, limit as usize, false, db::now_ms())?.0;
        Ok(Some(SmartPage { playlist: SmartPlaylist { id, name, builtin }, seconds: crate::pages::total_seconds(&songs), songs }))
    }
}

#[cfg(test)]
fn parse(text: &str) -> Result<Def> {
    let rules = serde_json::from_str(text).map_err(|_| crate::CoreError::Smart { path: String::new(), problem: crate::SmartProblem::NotJson })?;
    definition(&rules)
}

#[cfg(test)]
impl Core {
    pub(crate) fn smart_evaluate(&self, json: String, offset: u32, limit: u32) -> Result<Vec<Song>> {
        let def = parse(&json)?;
        Ok(run(&self.db.lock(), &def, offset as usize, limit as usize, false, db::now_ms())?.0)
    }

    /// The playlist's song count, caps applied.
    pub(crate) fn smart_count(&self, json: String) -> Result<u32> {
        let def = parse(&json)?;
        Ok(run(&self.db.lock(), &def, 0, 0, true, db::now_ms())?.1 as u32)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::history::tests::{listen, skip, song, DAY, NOW};
    use crate::CoreError;
    use serde_json::{json, Value};

    fn one(field: &str, op: &str, value: Value) -> String {
        json!({ "match": { "rules": [{ "field": field, "op": op, "value": value }] } }).to_string()
    }

    fn ids(l: &[Song]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    /// Evaluates, and asserts that counting agrees with paging.
    fn eval(core: &Core, json: &str, downloaded: &[&str]) -> Vec<String> {
        let def = parse(json).unwrap();
        let c = core.db.lock();
        // Downloaded where each song is: a group's in its member's rows.
        c.execute("DELETE FROM downloads", []).unwrap();
        for id in downloaded {
            c.execute("INSERT INTO downloads(server, id, ts, done) SELECT server, id, 1, 1 FROM items WHERE kind=2 AND id=?1", [id]).unwrap();
        }
        let (page, n) = run(&c, &def, 0, 10_000, false, NOW).unwrap();
        assert_eq!(n, page.len());
        assert_eq!(run(&c, &def, 0, 0, true, NOW).unwrap().1, n, "count agrees with evaluate");
        page.into_iter().map(|s| s.id).collect()
    }

    fn library() -> std::sync::Arc<Core> {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut songs = vec![
            song("dogs", "Dogs", "Pink Floyd", "Animals", "Progressive Rock", 1977),
            song("pigs", "Pigs (Three Different Ones)", "Pink Floyd", "Animals", "Progressive Rock", 1977),
            song("joga", "Jóga", "Björk", "Homogenic", "Electronic", 1997),
            song("bach", "Hunter", "BJÖRK", "Homogenic", "Electronic", 1997),
            song("so", "So What", "Miles Davis", "Kind of Blue", "Jazz", 1959),
            song("pct", "100% Pure_Love", "Crystal Waters", "Storyteller", "House", 1994),
            Song { id: "bare".into(), title: "Untitled".into(), ..Default::default() },
        ];
        songs[0].duration = 1024;
        songs[0].starred = true;
        songs[1].user_rating = 5;
        songs[2].bit_rate = 320;
        songs[2].suffix = "mp3".into();
        songs[4].user_rating = 4;
        songs[4].starred = true;
        songs[4].sampling_rate = 96_000;
        songs[4].bit_depth = 24;
        songs[4].size = 123_456_789;
        songs[5].genres = vec!["House".into(), "Electronic".into()];
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        // Keys Song does not carry yet.
        let c = core.db.lock();
        c.execute("UPDATE items SET created='2026-08-20T10:00:00.000Z', play_count=40 WHERE id='dogs'", []).unwrap();
        c.execute("UPDATE items SET created='2024-02-29T23:59:59Z', play_count=2 WHERE id='so'", []).unwrap();
        drop(c);
        for d in [1, 2, 3] {
            listen(&core, &songs[0], NOW - d * DAY);
        }
        listen(&core, &songs[4], NOW - 200 * DAY);
        skip(&core, &songs[5], NOW - DAY);
        skip(&core, &songs[5], NOW - 2 * DAY);
        core.mix_excluded_set(crate::ItemKey::own("pigs"), true).unwrap();
        core
    }

    #[test]
    fn favorites_by_any_of_three_artists_survive_save_and_reopen() {
        use super::draft::*;
        let core = library();
        let mut edit = starting_edit("").unwrap();
        edit.rules = vec![SmartEditRule { field: "starred".into(), op: "isTrue".into(), value: String::new() }];
        let mut artists = smart_edit_group(edit.all);
        artists.rules = ["Pink Floyd", "Björk", "Crystal Waters"].map(|artist| SmartEditRule { field: "artist".into(), op: "is".into(), value: artist.into() }).to_vec();
        edit.groups.push(artists);
        edit.id = core.smart_save(edit.clone()).unwrap();
        // Pigs is by a chosen artist but not starred. So What is starred but by Miles Davis.
        let page = core.smart_page(edit.id.clone(), 50).unwrap().unwrap();
        assert_eq!(page.songs.iter().map(|s| &*s.id).collect::<Vec<_>>(), ["dogs"]);
        assert_eq!(core.smart_edit(edit.id.clone()).unwrap(), Some(edit));
    }

    #[test]
    fn order_and_budget() {
        let core = library();
        let by = |field: &str, descending: bool| json!({ "sort": { "field": field, "descending": descending } }).to_string();
        assert_eq!(eval(&core, &by("title", false), &[])[..3], ["pct", "dogs", "bach"]);
        assert_eq!(eval(&core, &by("year", true), &[])[..2], ["joga", "bach"], "ties keep index order");
        assert_eq!(eval(&core, &by("playCount", true), &[])[..2], ["dogs", "so"]);
        assert_eq!(eval(&core, &by("lastPlayed", true), &[])[..2], ["dogs", "so"]);
        assert_eq!(eval(&core, &by("starred", true), &[])[..2], ["dogs", "so"]);

        let capped = json!({ "sort": { "field": "year" }, "limit": 3 }).to_string();
        assert_eq!(eval(&core, &capped, &[]), ["bare", "so", "dogs"]);
        assert_eq!(core.smart_count(capped.clone()).unwrap(), 3);
        assert_eq!(ids(&core.smart_evaluate(capped.clone(), 2, 50).unwrap()), ["dogs"], "paging stops at the limit");
        assert!(core.smart_evaluate(capped.clone(), 3, 50).unwrap().is_empty());
        assert!(core.smart_evaluate(capped, 0, 0).unwrap().is_empty());

        let pages: Vec<String> = (0..4).flat_map(|p| core.smart_evaluate(by("title", false), p * 2, 2).unwrap()).map(|s| s.id).collect();
        assert_eq!(pages, eval(&core, &by("title", false), &[]));

        // Random sort is stable per seed.
        let core = library();
        let shuffled = |seed: u64| eval(&core, &json!({ "sort": { "field": "random", "seed": seed } }).to_string(), &[]);
        assert_eq!(shuffled(1), shuffled(1));
        assert_eq!(shuffled(1).len(), 7);
        assert!((2..12).any(|s| shuffled(s) != shuffled(1)));
        let paged: Vec<String> = (0..7).flat_map(|p| core.smart_evaluate(json!({ "sort": { "field": "random", "seed": 1 } }).to_string(), p, 1).unwrap()).map(|s| s.id).collect();
        assert_eq!(paged, shuffled(1), "pages tile");

        // Duration budget.
        let core = library();
        // Durations: dogs 1024 s, five of 200 s, bare 0 s.
        let def = |ms: i64| json!({ "sort": { "field": "duration", "descending": true }, "limitMs": ms }).to_string();
        assert_eq!(eval(&core, &def(1_500_000), &[]), ["dogs", "pigs", "joga"]);
        assert_eq!(core.smart_count(def(1_500_000)).unwrap(), 3);
        assert_eq!(ids(&core.smart_evaluate(def(1_500_000), 1, 5).unwrap()), ["pigs", "joga"]);
        assert!(eval(&core, &def(1000), &[]).is_empty(), "first song exceeds it");
        assert_eq!(eval(&core, &def(100_000_000), &[]).len(), 7);
        let both = json!({ "sort": { "field": "duration", "descending": true }, "limitMs": 1_500_000, "limit": 2 }).to_string();
        assert_eq!(eval(&core, &both, &[]), ["dogs", "pigs"]);
        // With the Rust fallback too.
        let uni = json!({ "match": { "rules": [{ "field": "artist", "op": "is", "value": "björk" }] }, "limitMs": 250_000 }).to_string();
        assert_eq!(eval(&core, &uni, &[]), ["joga"]);
    }

    #[test]
    fn empty_index_yields_nothing() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        for d in smart_defaults() {
            assert!(core.smart_page(d.id.clone(), 50).unwrap().unwrap().songs.is_empty());
            assert_eq!(core.smart_count(builtin_rules(d.builtin.unwrap()).to_string()).unwrap(), 0);
        }
        assert!(core.smart_list().unwrap().is_empty());
    }

    #[test]
    fn validation_errors_name_path() {
        use crate::SmartProblem::*;
        parse(r#"{"match":null,"sort":null,"limit":null,"limitMs":0}"#).unwrap();
        let rule = |r: &str| format!(r#"{{"match":{{"rules":[{r}]}}}}"#);
        let mut deep = r#"{"field":"year","op":"is","value":1}"#.to_string();
        for _ in 0..9 {
            deep = format!(r#"{{"rules":[{deep}]}}"#);
        }
        let cases = [
            ("nope".to_string(), "", NotJson),
            ("[]".into(), "", NotObject),
            (r#"{"macth":{}}"#.into(), ".macth", UnknownKey),
            (r#"{"match":{"field":"year","op":"is","value":1}}"#.into(), "match", SingleRule),
            (rule(r#"{"op":"is"}"#), "match.rules[0]", NotRuleOrGroup),
            (rule(r#"{"field":"year","op":"is","value":1},{"all":false,"rules":[{"field":"yeer","op":"is","value":1}]}"#), "match.rules[1].rules[0].field", UnknownField),
            (rule(r#"{"op":"is","value":1,"field":5}"#), "match.rules[0].field", NoField),
            (rule(r#"{"field":"year","value":1}"#), "match.rules[0].op", NoOperator),
            (rule(r#"{"field":"year","op":"contains","value":"19"}"#), "match.rules[0].op", WrongOperator),
            (rule(r#"{"field":"year","op":"roughly","value":1}"#), "match.rules[0].op", WrongOperator),
            (rule(r#"{"field":"starred","op":"is","value":true}"#), "match.rules[0].op", WrongOperator),
            (rule(r#"{"field":"year","op":"is","value":"soon"}"#), "match.rules[0].value", NotNumber),
            (rule(r#"{"field":"year","op":"is"}"#), "match.rules[0].value", NoValue),
            (rule(r#"{"field":"year","op":"between","value":[1]}"#), "match.rules[0].value", NoValue),
            (rule(r#"{"field":"year","op":"between","value":[1,"x"]}"#), "match.rules[0].value[1]", NotNumber),
            (rule(r#"{"field":"year","op":"between","value":[2000,1990]}"#), "match.rules[0].value", Backwards),
            (rule(r#"{"field":"added","op":"between","value":["2024-02-01","2024-01-01"]}"#), "match.rules[0].value", Backwards),
            (rule(r#"{"field":"title","op":"is","value":5}"#), "match.rules[0].value", NotText),
            (rule(r#"{"field":"starred","op":"isTrue","value":true}"#), "match.rules[0].value", TakesNoValue),
            (rule(r#"{"field":"added","op":"greater","value":"last week"}"#), "match.rules[0].value", NotDate),
            (rule(r#"{"field":"added","op":"greater","value":"2024-13-01"}"#), "match.rules[0].value", NotDate),
            (rule(r#"{"field":"added","op":"greater","value":"2024-12-01T25:00:00"}"#), "match.rules[0].value", NotDate),
            (rule(r#"{"field":"lastPlayed","op":"withinDays","value":-1}"#), "match.rules[0].value", DaysOutOfRange),
            (rule(r#"{"field":"year","op":"is","value":1,"extra":1}"#), "match.rules[0].extra", UnknownKey),
            (rule("5"), "match.rules[0]", NotObject),
            (r#"{"match":{"all":"yes","rules":[]}}"#.into(), "match.all", NotFlag),
            (r#"{"match":{"rules":{}}}"#.into(), "match.rules", NotList),
            (r#"{"sort":{"field":"isDownloaded"}}"#.into(), "sort.field", CannotSort),
            (r#"{"sort":{}}"#.into(), "sort.field", NoField),
            (r#"{"sort":[]}"#.into(), "sort", NotObject),
            (r#"{"sort":{"field":"year","descending":1}}"#.into(), "sort.descending", NotFlag),
            (r#"{"sort":{"field":"random","seed":"x"}}"#.into(), "sort.seed", NotNumber),
            (r#"{"limit":-1}"#.into(), "limit", Negative),
            (format!(r#"{{"match":{deep}}}"#), "match.rules[0].rules[0].rules[0].rules[0].rules[0].rules[0].rules[0]", TooDeep),
        ];
        for (json, path, problem) in cases {
            match parse(&json).map(|_| ()) {
                Err(CoreError::Smart { path: p, problem: q }) => assert_eq!((p.as_str(), q), (path, problem), "{json}"),
                other => panic!("{json}: {other:?}"),
            }
        }
        // Invalid definitions are refused by every entry point.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        assert!(matches!(core.smart_evaluate("{".into(), 0, 1), Err(CoreError::Smart { .. })));
        assert!(matches!(core.smart_count("{".into()), Err(CoreError::Smart { .. })));
        let mut edit = draft::starting_edit("").unwrap();
        edit.rules[0] = draft::SmartEditRule { field: "year".into(), op: "greater".into(), value: "soon".into() };
        assert!(matches!(core.smart_save(edit), Err(CoreError::Smart { problem: NotNumber, .. })));
        assert!(core.smart_list().unwrap().is_empty());
    }

    #[test]
    fn old_nested_rules_still_run_and_damaged_rules_are_kept() {
        let dir = nori_testdir::TempDir::new("smart-rules");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE smart_playlists(server TEXT, id TEXT, name TEXT, json TEXT, updated_ms INTEGER, PRIMARY KEY(server,id)) WITHOUT ROWID;
            INSERT INTO smart_playlists VALUES('t','ok','Nested','{\"match\":{\"rules\":[{\"all\":false,\"rules\":[]}]}}',1),
                                              ('t','bad','Damaged','{',2);").unwrap();
        drop(c);
        for _ in 0..2 {
            let core = Core::new(path.clone(), "t".into(), Default::default()).unwrap();
            assert_eq!(core.smart_list().unwrap().iter().map(|p| &*p.id).collect::<Vec<_>>(), ["bad", "ok"]);
            assert!(core.smart_page("ok".into(), 5).unwrap().unwrap().songs.is_empty());
            assert!(core.smart_edit("ok".into()).unwrap().is_none());
            assert!(core.smart_page("bad".into(), 5).is_err());
            assert_eq!(core.db.lock().query_row("SELECT unreadable FROM smart_playlists WHERE id='bad'", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), b"{");
        }
    }

    #[test]
    fn save_list_delete() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut edit = draft::starting_edit("").unwrap();
        edit.name = "Jazz".into();
        edit.rules[0].value = "Jazz".into();
        let a = core.smart_save(edit.clone()).unwrap();
        let b = core.smart_save(SmartEdit { name: "Ünïcödé ✓".into(), ..edit.clone() }).unwrap();
        assert!(a.starts_with("sp-") && a != b);
        edit.id = a.clone();
        edit.name = "Jazz!".into();
        assert_eq!(core.smart_save(edit.clone()).unwrap(), a);
        assert_eq!(core.smart_edit(a.clone()).unwrap(), Some(edit));
        let l = core.smart_list().unwrap();
        assert_eq!(l.len(), 2);
        assert!(l.contains(&SmartPlaylist { id: a.clone(), name: "Jazz!".into(), builtin: None }));
        assert_eq!(core.smart_page(a.clone(), 20).unwrap().unwrap().playlist.name, "Jazz!");
        assert!(l.iter().any(|p| p.name == "Ünïcödé ✓"));
        core.smart_delete(a).unwrap();
        core.smart_delete("missing".into()).unwrap();
        assert_eq!(core.smart_list().unwrap().len(), 1);
    }

    /// A group has no songs of its own: its smart playlists read its members' plays and exclusions.
    #[test]
    fn a_groups_rules_read_its_members_plays_and_exclusions() {
        let dir = nori_testdir::TempDir::new("smart-group");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let member = Core::new(path.clone(), "a1".into(), Default::default()).unwrap();
        let songs = [song("dogs", "Dogs", "Pink Floyd", "Animals", "Progressive Rock", 1977), song("pigs", "Pigs", "Pink Floyd", "Animals", "Progressive Rock", 1977)];
        db::index(&mut member.db.lock(), &[], &[], &songs).unwrap();
        listen(&member, &songs[0], NOW - DAY);
        member.mix_excluded_set(ItemKey::own("pigs"), true).unwrap();
        let group = Core::new(path, "g".into(), Default::default()).unwrap();
        db::source_read(&group.db.lock(), "a1", true).unwrap();
        let flag = |field: &str, op: &str| json!({ "match": { "rules": [{ "field": field, "op": op }] } }).to_string();
        assert_eq!(eval(&group, &one("lastPlayed", "withinDays", json!(7)), &[]), ["dogs"]);
        // An exclusion under another server must not hide the member's song with the same ID.
        group.mix_excluded_set(ItemKey::own("dogs"), true).unwrap();
        assert_eq!(eval(&group, &flag("excludedFromMixes", "isTrue"), &[]), ["pigs"]);
        assert_eq!(eval(&group, &flag("excludedFromMixes", "isFalse"), &[]), ["dogs"]);
        assert_eq!(eval(&group, &flag("isDownloaded", "isTrue"), &["pigs"]), ["pigs"]);
        assert_eq!(eval(&group, &flag("isDownloaded", "isFalse"), &["pigs"]), ["dogs"]);
    }

    #[test]
    fn smart_rules_use_indexes() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let c = core.db.lock();
        let plan = |json: &str| -> String {
            let def = parse(json).unwrap();
            let mut cp = Compiler { args: Vec::new(), now_ms: NOW };
            let cond = cp.node(&def.root);
            let sql = format!("EXPLAIN QUERY PLAN SELECT i.rowid {} WHERE {} AND {cond}", tables(&def.root), mixes::SONGS);
            let mut st = c.prepare(&sql).unwrap();
            let rows = st.query_map(rusqlite::params_from_iter(cp.args), |r| r.get::<_, String>(3)).unwrap();
            rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
        };
        let of = |id: &str| builtin_rules(builtin(id).unwrap()).to_string();
        for id in ["default-most-played", "default-recently-played"] {
            let p = plan(&of(id));
            assert!(p.starts_with("SCAN s") || p.starts_with("SEARCH s "), "{id}: {p}");
        }
        assert!(plan(&of("default-forgotten-favourites")).contains("items_starred"));

        for op in ["isTrue", "isFalse"] {
            let p = plan(&json!({"match": {"rules": [{"field": "excludedFromMixes", "op": op}]}}).to_string());
            assert!(p.lines().any(|line| line.contains("mix_excluded") && line.contains("song_id=?")), "{op}: {p}");
        }
    }

    #[test]
    fn large_library_pages_and_budget() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        {
            let songs: Vec<Song> = (0..10_000u32)
                .map(|i| Song {
                        id: format!("s{i}"),
                        title: format!("Title {i}"),
                        artist: format!("Artist {}", i % 3000),
                        genre: Some(["Rock", "Jazz", "Folk", "Ambient"][(i % 4) as usize].into()),
                        year: 1960 + i % 60,
                        duration: 120 + i % 400,
                        starred: i % 100 == 0,
                        ..Default::default()
                })
                .collect();
            db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        }
        let def = json!({ "match": { "rules": [
            { "field": "genre", "op": "is", "value": "jazz" }, { "field": "year", "op": "between", "value": [1990, 1999] },
            { "field": "title", "op": "contains", "value": "7" } ] },
            "sort": { "field": "duration", "descending": true }, "limit": 100 })
        .to_string();
        let first = core.smart_evaluate(def.clone(), 0, 50).unwrap();
        assert_eq!(first.len(), 50);
        assert!(first.windows(2).all(|w| w[0].duration >= w[1].duration));
        assert!(first.iter().all(|s| s.genre.as_deref() == Some("Jazz") && (1990..2000).contains(&s.year) && s.title.contains('7')));
        let last = core.smart_evaluate(def.clone(), 80, 50).unwrap();
        assert_eq!(last.len(), 20, "ends at the limit of 100");
        assert_eq!(core.smart_count(def).unwrap(), 100, "225 match, capped");

        let starred = json!({ "match": { "rules": [{ "field": "starred", "op": "isTrue" }] }, "sort": { "field": "random", "seed": 7 } }).to_string();
        assert_eq!(core.smart_count(starred.clone()).unwrap(), 100);
        assert_eq!(core.smart_evaluate(starred, 90, 50).unwrap().len(), 10);

        let budget = json!({ "sort": { "field": "random", "seed": 3 }, "limitMs": 3_600_000 }).to_string();
        let hour = core.smart_evaluate(budget.clone(), 0, 1000).unwrap();
        let total: u32 = hour.iter().map(|s| s.duration).sum();
        assert!(total <= 3600 && total > 3600 - 520, "{total} s in {} songs", hour.len());
        assert_eq!(core.smart_count(budget).unwrap() as usize, hour.len());

        let unicode = json!({ "match": { "rules": [{ "field": "artist", "op": "is", "value": "ärtist 5" }] }, "limit": 10 }).to_string();
        assert!(core.smart_evaluate(unicode, 0, 10).unwrap().is_empty());
    }

    #[test]
    fn added_uses_server_date() {
        let core = library();
        assert_eq!(eval(&core, &one("added", "withinDays", json!(30)), &[]), ["dogs"]);
        assert_eq!(eval(&core, &one("added", "notWithinDays", json!(30)), &[]).len(), 6, "no date counts as not within");
        assert_eq!(eval(&core, &one("added", "greater", json!("2024-02-29")), &[]), ["dogs"], "after the whole day");
        assert_eq!(eval(&core, &one("added", "greater", json!("2024-02-29T23:00:00")), &[]), ["dogs", "so"]);
        assert_eq!(eval(&core, &one("added", "between", json!(["2024-02-01", "2024-02-29"])), &[]), ["so"], "end day inclusive");
        assert_eq!(eval(&core, &one("added", "less", json!("2025-01-01")), &[]).len(), 6);
        let newest = json!({ "sort": { "field": "added", "descending": true }, "limit": 2 }).to_string();
        assert_eq!(eval(&core, &newest, &[]), ["dogs", "so"]);
    }

    #[test]
    fn built_ins_validate_and_filter() {
        let core = library();
        let run = |id: &str| {
            let tree = builtin_rules(builtin(id).unwrap());
            eval(&core, &tree.to_string(), &[])
        };
        assert_eq!(run("default-most-played"), ["dogs", "so"]);
        assert_eq!(run("default-recently-played"), ["dogs"]);
        assert_eq!(run("default-recently-added"), ["dogs"]);
        assert_eq!(run("default-never-played").len(), 5);
        assert_eq!(run("default-top-rated"), ["pigs", "so"]);
        assert_eq!(run("default-forgotten-favourites"), ["so"]);
        assert_eq!(run("default-long-tracks"), ["dogs"]);
    }

    #[test]
    fn non_ascii_text_rules_are_exact_in_sql() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let titles = ["Été", "ÉTÉ", "été", "Summer", "100% été", "坂本の曲", "Straße"];
        let artists = ["Björk", "BJÖRK", "björk", "坂本龍一", "Sakamoto", "Beyoncé", "STRASSE"];
        let songs: Vec<Song> = (0..titles.len())
            .map(|i| Song { id: format!("s{i}"), title: titles[i].into(), artist: artists[i].into(), genre: (i % 2 == 0).then(|| "Électro".into()), duration: 100, ..Default::default() })
            .collect();
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let text = |s: &Song, field: &str| match field {
            "title" => s.title.to_lowercase(),
            "artist" => s.artist.to_lowercase(),
            _ => s.genre.clone().unwrap_or_default().to_lowercase(),
        };
        let cases = [
            ("title", "is", "été"),
            ("title", "isNot", "ÉTÉ"),
            ("title", "contains", "té"),
            ("title", "notContains", "É"),
            ("title", "startsWith", "É"),
            ("title", "endsWith", "Été"),
            ("title", "contains", "%é"),
            ("title", "contains", "é_"),
            ("title", "contains", "曲"),
            ("title", "is", "STRASSE"),
            ("title", "is", "straße"),
            ("artist", "is", "BJÖRK"),
            ("artist", "isNot", "björk"),
            ("artist", "startsWith", "坂本"),
            ("artist", "endsWith", "ÖRK"),
            ("artist", "contains", "yoncé"),
            ("genre", "is", "électro"),
            ("genre", "isNot", "Électro"),
            ("genre", "notContains", "é"),
        ];
        for (field, op, value) in cases {
            let json = one(field, op, json!(value));
            let def = parse(&json).unwrap();
            let want = |s: &Song| {
                let (have, want) = (text(s, field), value.to_lowercase());
                match op {
                    "is" => have == want,
                    "isNot" => have != want,
                    "contains" => have.contains(&want),
                    "notContains" => !have.contains(&want),
                    "startsWith" => have.starts_with(&want),
                    _ => have.ends_with(&want),
                }
            };
            let expected: Vec<&str> = songs.iter().filter(|s| want(s)).map(|s| s.id.as_str()).collect();
            let mut cp = Compiler { args: Vec::new(), now_ms: NOW };
            let cond = cp.node(&def.root);
            let sql = format!("SELECT i.id {} WHERE {} AND {cond} ORDER BY i.rowid", tables(&def.root), mixes::SONGS);
            let c = core.db.lock();
            let by_sql: Vec<String> = c.prepare(&sql).unwrap().query_map(rusqlite::params_from_iter(cp.args), |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
            assert_eq!(by_sql, expected, "SQL alone is exact for {field} {op} {value}");
            drop(c);
            assert_eq!(ids(&core.smart_evaluate(json.clone(), 0, 50).unwrap()), expected, "{field} {op} {value}");
            assert_eq!(core.smart_count(json).unwrap() as usize, expected.len(), "count of {field} {op} {value}");
        }

        // A time budget walks from the start; the rule still filters before it.
        let budget = json!({ "match": { "rules": [{ "field": "title", "op": "contains", "value": "É" }] }, "limitMs": 250_000 }).to_string();
        assert_eq!(ids(&core.smart_evaluate(budget.clone(), 0, 50).unwrap()), ["s0", "s1"]);
        assert_eq!(ids(&core.smart_evaluate(budget, 1, 50).unwrap()), ["s1"]);
    }

    #[test]
    fn rule_operators() {
        let core = library();
        let def = json!({ "match": { "all": false, "rules": [
            { "all": true, "rules": [
                { "field": "genre", "op": "contains", "value": "rock" },
                { "all": false, "rules": [{ "field": "starred", "op": "isTrue" }, { "field": "userRating", "op": "is", "value": 5 }] } ] },
            { "all": true, "rules": [
                { "field": "genre", "op": "is", "value": "jazz" },
                { "field": "lastPlayed", "op": "notWithinDays", "value": 30 } ] } ] } })
        .to_string();
        assert_eq!(eval(&core, &def, &[]), ["dogs", "pigs", "so"]);
        assert_eq!(eval(&core, r#"{"match":{"all":true,"rules":[]}}"#, &[]).len(), 7);
        assert!(eval(&core, r#"{"match":{"all":false,"rules":[]}}"#, &[]).is_empty());
        assert_eq!(eval(&core, "{}", &[]).len(), 7);
        assert_eq!(eval(&core, r#"{"match":{"rules":[{"all":false,"rules":[]},{"field":"year","op":"is","value":1977}]}}"#, &[]).len(), 0);

        // Number operators.
        let core = library();
        assert_eq!(eval(&core, &one("year", "is", json!(1977)), &[]), ["dogs", "pigs"]);
        assert_eq!(eval(&core, &one("year", "isNot", json!(1977)), &[]).len(), 5);
        assert_eq!(eval(&core, &one("year", "between", json!([1959, 1977])), &[]), ["dogs", "pigs", "so"]);
        assert_eq!(eval(&core, &one("year", "greater", json!("1994")), &[]), ["joga", "bach"], "numeric string");
        assert_eq!(eval(&core, &one("duration", "greater", json!(600)), &[]), ["dogs"]);
        assert_eq!(eval(&core, &one("bitRate", "is", json!(320)), &[]), ["joga"]);
        assert_eq!(eval(&core, &one("sampleRate", "greater", json!(48_000)), &[]), ["so"]);
        assert_eq!(eval(&core, &one("bitDepth", "is", json!(24)), &[]), ["so"]);
        assert_eq!(eval(&core, &one("size", "greater", json!(100_000_000)), &[]), ["so"]);
        assert_eq!(eval(&core, &one("userRating", "greater", json!(3)), &[]), ["pigs", "so"]);
        assert_eq!(eval(&core, &one("track", "is", json!(0)), &[]).len(), 7);
        assert_eq!(eval(&core, &one("discNumber", "less", json!(1)), &[]).len(), 7);

        // Text operators.
        let core = library();
        assert_eq!(eval(&core, &one("artist", "is", json!("pink floyd")), &[]), ["dogs", "pigs"]);
        assert_eq!(eval(&core, &one("artist", "isNot", json!("Pink Floyd")), &[]).len(), 5);
        assert_eq!(eval(&core, &one("genre", "contains", json!("rock")), &[]), ["dogs", "pigs"]);
        assert_eq!(eval(&core, &one("genre", "notContains", json!("rock")), &[]), ["joga", "bach", "so", "pct", "bare"], "no genre counts");
        assert_eq!(eval(&core, &one("title", "startsWith", json!("PIGS")), &[]), ["pigs"]);
        assert_eq!(eval(&core, &one("title", "endsWith", json!("ones)")), &[]), ["pigs"]);
        assert_eq!(eval(&core, &one("genre", "is", json!("")), &[]), ["bare"]);
        // A song is of each of its genres.
        assert_eq!(eval(&core, &one("genre", "is", json!("electronic")), &[]), ["joga", "bach", "pct"]);
        assert_eq!(eval(&core, &one("genre", "isNot", json!("Electronic")), &[]), ["dogs", "pigs", "so", "bare"]);
        assert_eq!(eval(&core, &one("genre", "startsWith", json!("elec")), &[]), ["joga", "bach", "pct"]);
        assert_eq!(eval(&core, &one("genre", "isNot", json!("")), &[]).len(), 6);
        assert_eq!(eval(&core, &one("suffix", "is", json!("MP3")), &[]), ["joga"]);
        // LIKE wildcards are literal.
        assert_eq!(eval(&core, &one("title", "contains", json!("100%")), &[]), ["pct"]);
        assert_eq!(eval(&core, &one("title", "contains", json!("e_l")), &[]), ["pct"]);
        assert_eq!(eval(&core, &one("title", "contains", json!("%")), &[]), ["pct"]);
        assert!(eval(&core, &one("title", "contains", json!("'; DROP TABLE items;--")), &[]).is_empty());

        // Flag fields.
        let core = library();
        let flag = |field: &str, op: &str| json!({ "match": { "rules": [{ "field": field, "op": op }] } }).to_string();
        assert_eq!(eval(&core, &flag("starred", "isTrue"), &[]), ["dogs", "so"]);
        assert_eq!(eval(&core, &flag("starred", "isFalse"), &[]).len(), 5);
        assert_eq!(eval(&core, &flag("excludedFromMixes", "isTrue"), &[]), ["pigs"]);
        assert_eq!(eval(&core, &flag("excludedFromMixes", "isFalse"), &[]).len(), 6);
        assert_eq!(eval(&core, &flag("isDownloaded", "isTrue"), &["joga", "so", "gone"]), ["joga", "so"]);
        assert_eq!(eval(&core, &flag("isDownloaded", "isFalse"), &["joga", "so"]).len(), 5);
        assert!(eval(&core, &flag("isDownloaded", "isTrue"), &[]).is_empty());
        // Used twice, bound once.
        let both = json!({ "match": { "all": false, "rules": [{ "field": "isDownloaded", "op": "isTrue" }, { "all": true, "rules": [
            { "field": "isDownloaded", "op": "isFalse" }, { "field": "year", "op": "is", "value": 1959 }] }] } })
        .to_string();
        assert_eq!(eval(&core, &both, &["joga", "it's"]), ["joga", "so"]);
        // Through the core only finished downloads count.
        let songs: Vec<Song> = ["joga", "so"].map(|id| Song { id: id.into(), ..Default::default() }).to_vec();
        core.download_queue(songs).unwrap();
        core.download_done(ItemKey::own("joga")).unwrap();
        assert_eq!(ids(&core.smart_evaluate(flag("isDownloaded", "isTrue"), 0, 50).unwrap()), ["joga"]);
        assert_eq!(core.smart_count(flag("isDownloaded", "isFalse")).unwrap(), 6);

        // Statistics fields.
        let core = library();
        assert_eq!(eval(&core, &one("playCount", "greater", json!(0)), &[]), ["dogs", "so"]);
        assert_eq!(eval(&core, &one("playCount", "is", json!(3)), &[]), ["dogs"]);
        assert_eq!(eval(&core, &one("playCount", "is", json!(0)), &[]), ["pigs", "joga", "bach", "pct", "bare"]);
        assert_eq!(eval(&core, &one("playCount", "between", json!([1, 2])), &[]), ["so"]);
        assert_eq!(eval(&core, &one("playCount", "between", json!([0, 1])), &[]).len(), 6);
        assert_eq!(eval(&core, &one("playCount", "less", json!(1)), &[]).len(), 5);
        assert_eq!(eval(&core, &one("skipCount", "greater", json!(1)), &[]), ["pct"]);
        assert_eq!(eval(&core, &one("serverPlayCount", "greater", json!(1)), &[]), ["dogs", "so"]);
        assert_eq!(eval(&core, &one("serverPlayCount", "is", json!(0)), &[]).len(), 5, "missing key is 0");
        assert_eq!(eval(&core, &one("lastPlayed", "withinDays", json!(7)), &[]), ["dogs"]);
        assert_eq!(eval(&core, &one("lastPlayed", "withinDays", json!(365)), &[]), ["dogs", "so"]);
        assert_eq!(eval(&core, &one("lastPlayed", "notWithinDays", json!(7)), &[]).len(), 6, "never played counts");
        assert_eq!(eval(&core, &one("lastPlayed", "greater", json!("2026-08-01")), &[]), ["dogs"]);
        assert_eq!(eval(&core, &one("lastPlayed", "less", json!("2026-08-01")), &[]).len(), 6);
        assert_eq!(eval(&core, &one("lastPlayed", "between", json!(["2026-01-01", "2026-03-01"])), &[]), ["so"]);

        // Unicode values fold case.
        let core = library();
        assert_eq!(eval(&core, &one("artist", "is", json!("björk")), &[]), ["joga", "bach"]);
        assert_eq!(eval(&core, &one("title", "contains", json!("Ó")), &[]), ["joga"]);
        // Mixed with SQL rules, paged and counted.
        let def = json!({ "match": { "all": false, "rules": [
            { "field": "artist", "op": "is", "value": "BJÖRK" }, { "field": "year", "op": "less", "value": 1960 } ] },
            "sort": { "field": "title", "descending": true } })
        .to_string();
        assert_eq!(eval(&core, &def, &[]), ["bare", "so", "joga", "bach"], "no year is year 0");
        assert_eq!(ids(&core.smart_evaluate(def.clone(), 2, 1).unwrap()), ["joga"]);
        assert_eq!(core.smart_count(def).unwrap(), 4);
    }

}
