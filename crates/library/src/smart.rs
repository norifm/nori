//! Smart playlists: a rule tree evaluated against the local index and the play statistics.
//!
//! uniffi records cannot nest themselves, so a definition crosses the FFI as a JSON string:
//!
//! ```json
//! {
//!   "match": { "all": true, "rules": [
//!     { "field": "genre", "op": "is", "value": "Rock" },
//!     { "all": false, "rules": [
//!       { "field": "year", "op": "between", "value": [1970, 1979] },
//!       { "field": "starred", "op": "isTrue" } ] } ] },
//!   "sort": { "field": "playCount", "descending": true },
//!   "limit": 50,
//!   "limitMs": 3600000
//! }
//! ```
//!
//! - `match` (optional, default: every song) is a group. A group is `{ "all": bool, "rules": [node..] }`:
//!   `all` true (the default) means every node must match, false means any. A node is a rule or another
//!   group, up to 8 levels deep. An empty group matches everything when `all`, nothing otherwise.
//! - A rule is `{ "field", "op", "value" }`. What `value` must be depends on the field's type:
//!
//!   | type   | fields | operators and their value |
//!   |--------|--------|---------------------------|
//!   | text   | `title` `album` `artist` `genre` `suffix` | `is` `isNot` `contains` `notContains` `startsWith` `endsWith`: a string, compared without regard to case |
//!   | number | `year` `duration` (s) `track` `discNumber` `bitRate` (kbps) `sampleRate` (Hz) `bitDepth` `size` (bytes) `userRating` (0-5) `playCount` `skipCount` (this device) `serverPlayCount` | `is` `isNot` `greater` `less`: an integer; `between`: `[low, high]`, inclusive |
//!   | date   | `lastPlayed` (this device) `added` (server) | `withinDays` `notWithinDays`: a number of days; `greater` (after) `less` (before): `"YYYY-MM-DD"` or `"YYYY-MM-DDTHH:MM:SS"`, UTC; `between`: two of those, a bare end date includes its whole day. A song never played, or with no added date, is "not within" and "before" everything |
//!   | flag   | `starred` `isDownloaded` `excludedFromMixes` | `isTrue` `isFalse`: no value |
//!
//! - `sort` (optional, default: index order): `field` is any text, number or date field, `starred`, or
//!   `"random"`; `descending` (default false); `seed` (default 0) makes `random` a stable order, so
//!   paging works and a new seed is a reshuffle.
//! - `limit` (optional) caps the number of songs, `limitMs` (optional) the total duration: the playlist
//!   ends before the first song that would exceed it. 0 or absent means no cap.
//!
//! Unknown keys, fields and operators are errors, with the path of the offending node in the message.
//!
//! Evaluation. The tree becomes one SQL condition over `items` joined with `song_stats`, and the
//! statement returns rowids only, in order, so neither the sorter nor Rust ever holds 100k JSON
//! documents; the JSON of the requested page is then fetched by rowid. Non-ASCII text values are
//! lowered on both sides by the `lower_text` SQL function (SQLite folds ASCII only). Only the `limitMs`
//! running total is kept in Rust while streaming the rowids.

use nori_db as db;
use nori_model::model::*;
use nori_model::{CoreError, Result, SmartProblem};
use rusqlite::{types::Value as Sql, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::browse::DAY_MS;
use crate::mixes;

/// The editor form for rules and one level of groups.
pub mod draft;

const MAX_DEPTH: usize = 8;

// ---- the definition ---------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Num,
    /// Epoch milliseconds from `song_stats`; 0 is never.
    DateMs,
    /// ISO-8601 server timestamp. Julian day 0 precedes every supported date.
    DateIso,
    Flag,
}

/// What a rule looks at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field {
    Title,
    Album,
    Artist,
    Genre,
    Suffix,
    Year,
    Duration,
    Track,
    DiscNumber,
    BitRate,
    SampleRate,
    BitDepth,
    Size,
    UserRating,
    PlayCount,
    SkipCount,
    ServerPlayCount,
    LastPlayed,
    Added,
    Starred,
    IsDownloaded,
    ExcludedFromMixes,
}

use Field::*;

const FIELDS: [Field; 22] = [
    Title, Album, Artist, Genre, Suffix, Year, Duration, Track, DiscNumber, BitRate, SampleRate, BitDepth, Size, UserRating, PlayCount, SkipCount, ServerPlayCount, LastPlayed, Added, Starred,
    IsDownloaded, ExcludedFromMixes,
];

impl Field {
    /// (name in the JSON, type, SQL expression). Text expressions are nullable; the rest are not.
    fn def(self) -> (&'static str, Kind, &'static str) {
        match self {
            Title => ("title", Kind::Text, "i.title"),
            Album => ("album", Kind::Text, "i.album"),
            Artist => ("artist", Kind::Text, "i.artist"),
            Genre => ("genre", Kind::Text, "i.genre"),
            Suffix => ("suffix", Kind::Text, "i.suffix"),
            Year => ("year", Kind::Num, "i.year"),
            Duration => ("duration", Kind::Num, "i.duration"),
            Track => ("track", Kind::Num, "i.track"),
            DiscNumber => ("discNumber", Kind::Num, "i.disc_number"),
            BitRate => ("bitRate", Kind::Num, "i.bit_rate"),
            SampleRate => ("sampleRate", Kind::Num, "i.sampling_rate"),
            BitDepth => ("bitDepth", Kind::Num, "i.bit_depth"),
            Size => ("size", Kind::Num, "i.size"),
            UserRating => ("userRating", Kind::Num, "i.user_rating"),
            PlayCount => ("playCount", Kind::Num, "coalesce(s.plays,0)"),
            SkipCount => ("skipCount", Kind::Num, "coalesce(s.skips,0)"),
            ServerPlayCount => ("serverPlayCount", Kind::Num, "coalesce(i.play_count,0)"),
            LastPlayed => ("lastPlayed", Kind::DateMs, "coalesce(s.last_played_ms,0)"),
            // Offsets and optional fractions make the server's timestamps sort out of order as written.
            Added => ("added", Kind::DateIso, "coalesce(julianday(i.created),0)"),
            Starred => ("starred", Kind::Flag, "i.starred"),
            IsDownloaded => ("isDownloaded", Kind::Flag, ""),
            ExcludedFromMixes => ("excludedFromMixes", Kind::Flag, ""),
        }
    }

    fn name(self) -> &'static str {
        self.def().0
    }

    fn kind(self) -> Kind {
        self.def().1
    }

    /// The `song_stats` column behind the field.
    fn stats_column(self) -> Option<&'static str> {
        match self {
            PlayCount => Some("s.plays"),
            SkipCount => Some("s.skips"),
            LastPlayed => Some("s.last_played_ms"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Is,
    IsNot,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Greater,
    Less,
    Between,
    WithinDays,
    NotWithinDays,
    IsTrue,
    IsFalse,
}

const OPS: [(&str, Op); 13] = [
    ("is", Op::Is),
    ("isNot", Op::IsNot),
    ("contains", Op::Contains),
    ("notContains", Op::NotContains),
    ("startsWith", Op::StartsWith),
    ("endsWith", Op::EndsWith),
    ("greater", Op::Greater),
    ("less", Op::Less),
    ("between", Op::Between),
    ("withinDays", Op::WithinDays),
    ("notWithinDays", Op::NotWithinDays),
    ("isTrue", Op::IsTrue),
    ("isFalse", Op::IsFalse),
];

fn ops_of(kind: Kind) -> &'static [Op] {
    match kind {
        Kind::Text => &[Op::Is, Op::IsNot, Op::Contains, Op::NotContains, Op::StartsWith, Op::EndsWith],
        Kind::Num => &[Op::Is, Op::IsNot, Op::Greater, Op::Less, Op::Between],
        Kind::DateMs | Kind::DateIso => &[Op::WithinDays, Op::NotWithinDays, Op::Greater, Op::Less, Op::Between],
        Kind::Flag => &[Op::IsTrue, Op::IsFalse],
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Val {
    None,
    Text(String),
    Num(i64),
    Range(i64, i64),
    /// UTC milliseconds since the epoch.
    Date(i64),
    DateRange(i64, i64),
}

/// One rule of a definition: a field, how it compares and with what.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    field: Field,
    op: Op,
    value: Val,
}

impl Rule {
    /// True when a song without a `song_stats` row can never pass ("played more than 0 times", "played
    /// this month"). The rule then reads the bare column, where NULL fails it, and a playlist that
    /// requires such a rule is evaluated from the small stats table instead of from the whole index.
    fn needs_stats(&self) -> bool {
        self.field.stats_column().is_some()
            && match (self.op, &self.value) {
                (Op::WithinDays, _) => true,
                (Op::Is, Val::Num(v)) => *v > 0,
                (Op::Greater, Val::Num(v) | Val::Date(v)) => *v >= 0,
                (Op::Between, Val::Range(low, _) | Val::DateRange(low, _)) => *low > 0,
                _ => false,
            }
    }
}

/// A definition's rule tree: a rule, or a group of them joined by all or any.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Group { all: bool, rules: Vec<Node> },
    Rule(Rule),
}

impl Node {
    // Sharing a scan changes expression depth and when LIKE runs, even across nested groups.
    // Leave room under SQLite's limits for the surrounding SQL and escaped patterns.
    fn can_share_genres(&self, remaining_nodes: &mut usize) -> bool {
        if *remaining_nodes == 0 {
            return false;
        }
        *remaining_nodes -= 1;
        match self {
            Node::Group { rules, .. } => rules.iter().all(|n| n.can_share_genres(remaining_nodes)),
            Node::Rule(Rule { value: Val::Text(v), .. }) => v.len() <= 8 * 1024,
            Node::Rule(_) => true,
        }
    }

    /// Whether a rule anywhere in here asks about `field`.
    pub fn asks(&self, field: Field) -> bool {
        match self {
            Node::Rule(r) => r.field == field,
            Node::Group { rules, .. } => rules.iter().any(|n| n.asks(field)),
        }
    }

    fn needs_stats(&self) -> bool {
        match self {
            Node::Rule(r) => r.needs_stats(),
            Node::Group { all: true, rules } => rules.iter().any(Node::needs_stats),
            Node::Group { all: false, rules } => !rules.is_empty() && rules.iter().all(Node::needs_stats),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Sort {
    Index,
    Random(u64),
    By(Field, bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    pub root: Node,
    sort: Sort,
    pub limit: Option<u32>,
    pub limit_ms: Option<i64>,
}

// ---- parsing, with errors saying where and what ------------------------------

type Parsed<T> = Result<T>;

fn bad<T>(path: &str, problem: SmartProblem) -> Parsed<T> {
    Err(CoreError::Smart { path: path.to_string(), problem })
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str], path: &str) -> Parsed<()> {
    match o.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => bad(&format!("{path}.{k}"), SmartProblem::UnknownKey),
        None => Ok(()),
    }
}

fn integer(v: &Value, path: &str) -> Parsed<i64> {
    match v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64)).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) {
        Some(n) => Ok(n),
        None => bad(path, SmartProblem::NotNumber),
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The calendar date and the second of the day of `ms` since 1970, both as UTC counts them: the year,
/// the month (1-12), the day (1-31) and the seconds since midnight.
pub fn civil_from_ms(ms: i64) -> (i64, i64, i64, i64) {
    let (days, rest) = (ms.div_euclid(DAY_MS), ms.rem_euclid(DAY_MS) / 1000);
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    (y, m, d, rest)
}

/// "YYYY-MM-DDTHH:MM:SS" in UTC.
pub fn iso_from_ms(ms: i64) -> String {
    let (y, m, d, rest) = civil_from_ms(ms);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60)
}

/// A date like "2024-05-31" or "2024-05-31T18:00:00"; `end` makes a bare date mean the last instant of
/// its day.
fn date(v: &Value, end: bool, path: &str) -> Parsed<i64> {
    let not_date = || bad(path, SmartProblem::NotDate);
    let Some(s) = v.as_str().map(str::trim) else { return not_date() };
    let num = |r: std::ops::Range<usize>| s.get(r).and_then(|p| p.parse::<i64>().ok());
    let b = s.as_bytes();
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else { return not_date() };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return not_date();
    }
    let day = days_from_civil(y, m, d) * DAY_MS;
    if b.len() == 10 {
        return Ok(if end { day + DAY_MS - 1 } else { day });
    }
    let (Some(h), Some(mi), Some(sec)) = (num(11..13), num(14..16), num(17..19)) else { return not_date() };
    if b[10] != b'T' || h > 23 || mi > 59 || sec > 60 {
        return not_date();
    }
    Ok(day + ((h * 60 + mi) * 60 + sec) * 1000)
}

fn rule(o: &Map<String, Value>, path: &str) -> Parsed<Rule> {
    only_keys(o, &["field", "op", "value"], path)?;
    let fpath = format!("{path}.field");
    let Some(name) = o.get("field").and_then(Value::as_str) else { return bad(&fpath, SmartProblem::NoField) };
    let Some(&field) = FIELDS.iter().find(|f| f.name() == name) else { return bad(&fpath, SmartProblem::UnknownField) };
    let opath = format!("{path}.op");
    let Some(op_text) = o.get("op").and_then(Value::as_str) else { return bad(&opath, SmartProblem::NoOperator) };
    let Some(op) = OPS.iter().find(|(n, _)| *n == op_text).map(|(_, o)| *o).filter(|o| ops_of(field.kind()).contains(o)) else {
        return bad(&opath, SmartProblem::WrongOperator);
    };
    let vpath = format!("{path}.value");
    let v = o.get("value").filter(|v| !v.is_null());
    let need = || v.map_or_else(|| bad(&vpath, SmartProblem::NoValue), Ok);
    let pair = || -> Parsed<(&Value, &Value)> {
        match need()?.as_array().map(Vec::as_slice) {
            Some([a, b]) => Ok((a, b)),
            _ => bad(&vpath, SmartProblem::NoValue),
        }
    };
    let at = |i: usize| format!("{vpath}[{i}]");
    let is_date = matches!(field.kind(), Kind::DateMs | Kind::DateIso);
    let value = match op {
        Op::IsTrue | Op::IsFalse if v.is_some() => return bad(&vpath, SmartProblem::TakesNoValue),
        Op::IsTrue | Op::IsFalse => Val::None,
        Op::WithinDays | Op::NotWithinDays => match integer(need()?, &vpath)? {
            n if (0..=100_000).contains(&n) => Val::Num(n),
            _ => return bad(&vpath, SmartProblem::DaysOutOfRange),
        },
        Op::Between if is_date => {
            let (a, b) = pair()?;
            let (a, b) = (date(a, false, &at(0))?, date(b, true, &at(1))?);
            if a > b {
                return bad(&vpath, SmartProblem::Backwards);
            }
            Val::DateRange(a, b)
        }
        Op::Between => {
            let (a, b) = pair()?;
            let (a, b) = (integer(a, &at(0))?, integer(b, &at(1))?);
            if a > b {
                return bad(&vpath, SmartProblem::Backwards);
            }
            Val::Range(a, b)
        }
        // "after" a bare date means after that day is over
        Op::Greater | Op::Less if is_date => Val::Date(date(need()?, op == Op::Greater, &vpath)?),
        _ if field.kind() == Kind::Num => Val::Num(integer(need()?, &vpath)?),
        _ => match need()?.as_str() {
            Some(s) => Val::Text(s.to_string()),
            None => return bad(&vpath, SmartProblem::NotText),
        },
    };
    Ok(Rule { field, op, value })
}

fn node(v: &Value, path: &str, depth: usize) -> Parsed<Node> {
    let Some(o) = v.as_object() else { return bad(path, SmartProblem::NotObject) };
    if o.contains_key("field") {
        return rule(o, path).map(Node::Rule);
    }
    if !o.contains_key("rules") {
        return bad(path, SmartProblem::NotRuleOrGroup);
    }
    if depth >= MAX_DEPTH {
        return bad(path, SmartProblem::TooDeep);
    }
    only_keys(o, &["all", "rules"], path)?;
    let all = match o.get("all").map(Value::as_bool) {
        None => true,
        Some(Some(a)) => a,
        Some(None) => return bad(&format!("{path}.all"), SmartProblem::NotFlag),
    };
    let Some(list) = o["rules"].as_array() else { return bad(&format!("{path}.rules"), SmartProblem::NotList) };
    let rules = list.iter().enumerate().map(|(i, r)| node(r, &format!("{path}.rules[{i}]"), depth + 1)).collect::<Parsed<_>>()?;
    Ok(Node::Group { all, rules })
}

/// A definition read from its JSON; an error says where and what is wrong with it.
pub fn parse(text: &str) -> Parsed<Def> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return bad("", SmartProblem::NotJson) };
    let Some(o) = v.as_object() else { return bad("", SmartProblem::NotObject) };
    only_keys(o, &["match", "sort", "limit", "limitMs"], "")?;
    let root = match o.get("match").filter(|m| !m.is_null()) {
        None => Node::Group { all: true, rules: vec![] },
        Some(m) if m.get("field").is_some() => return bad("match", SmartProblem::SingleRule),
        Some(m) => node(m, "match", 1)?,
    };
    let sort = match o.get("sort").filter(|s| !s.is_null()) {
        None => Sort::Index,
        Some(s) => {
            let Some(so) = s.as_object() else { return bad("sort", SmartProblem::NotObject) };
            only_keys(so, &["field", "descending", "seed"], "sort")?;
            let descending = match so.get("descending").map(Value::as_bool) {
                None => false,
                Some(Some(d)) => d,
                Some(None) => return bad("sort.descending", SmartProblem::NotFlag),
            };
            match so.get("field").and_then(Value::as_str) {
                Some("random") => Sort::Random(match so.get("seed") {
                    None => 0,
                    Some(s) => match s.as_u64().or_else(|| s.as_i64().map(|i| i as u64)) {
                        Some(seed) => seed,
                        None => return bad("sort.seed", SmartProblem::NotNumber),
                    },
                }),
                Some(name) => match FIELDS.iter().find(|f| f.name() == name && (f.kind() != Kind::Flag || **f == Starred)) {
                    Some(f) => Sort::By(*f, descending),
                    None => return bad("sort.field", SmartProblem::CannotSort),
                },
                None => return bad("sort.field", SmartProblem::NoField),
            }
        }
    };
    let cap = |key: &str| -> Parsed<Option<i64>> {
        match o.get(key).filter(|l| !l.is_null()) {
            None => Ok(None),
            Some(l) => match integer(l, key)? {
                n if n < 0 => bad(key, SmartProblem::Negative),
                0 => Ok(None),
                n => Ok(Some(n)),
            },
        }
    };
    Ok(Def { root, sort, limit: cap("limit")?.map(|n| n.min(u32::MAX as i64) as u32), limit_ms: cap("limitMs")? })
}
// ---- to SQL ----------------------------------------------------------------

/// A definition on its way to SQL: the arguments bound so far and what the rules are evaluated against.
pub struct Compiler {
    pub args: Vec<Sql>,
    pub now_ms: i64,
}

impl Compiler {
    fn arg(&mut self, v: Sql) -> String {
        self.args.push(v);
        format!("?{}", self.args.len())
    }

    fn date_arg(&mut self, kind: Kind, ms: i64) -> String {
        let p = self.arg(Sql::Integer(ms));
        if kind == Kind::DateIso { format!("julianday({p} / 1000.0, 'unixepoch')") } else { p }
    }

    pub fn node(&mut self, n: &Node) -> String {
        let mut remaining_nodes = 128;
        self.compile(n, n.can_share_genres(&mut remaining_nodes))
    }

    fn compile(&mut self, n: &Node, share_genres: bool) -> String {
        match n {
            Node::Rule(r) => self.rule(r),
            Node::Group { all, rules } if rules.is_empty() => if *all { "1" } else { "0" }.to_string(),
            Node::Group { all, rules } => {
                let mut parts = Vec::with_capacity(rules.len());
                let mut genres = Vec::new();
                let mut first_genre = None;
                for child in rules {
                    match child {
                        // Bind in rule order, then share one scan among positive alternatives.
                        // Match all may need different tags, and negatives must rule out every tag.
                        Node::Rule(Rule { field: Genre, op, value: Val::Text(v) })
                            if share_genres && !*all && !v.is_empty() && matches!(op, Op::Is | Op::Contains | Op::StartsWith | Op::EndsWith) =>
                        {
                            first_genre.get_or_insert(parts.len());
                            // A shared scan can reach lower_text on a numeric tag before a later tag matches.
                            let value = if v.is_ascii() { "genre_each.value" } else { "CAST(genre_each.value AS TEXT)" };
                            genres.push(self.text(value, *op, v));
                        }
                        _ => parts.push(self.compile(child, share_genres)),
                    }
                }
                if let Some(at) = first_genre {
                    parts.insert(at, Self::genre_exists(&genres.join(" OR ")));
                }
                format!("({})", parts.join(if *all { " AND " } else { " OR " }))
            }
        }
    }

    fn genre_exists(condition: &str) -> String {
        format!("EXISTS(SELECT 1 FROM {} WHERE {condition})", db::items::EACH_GENRE)
    }

    /// Text expression `x` compared with `v` by `op`, ignoring case.
    fn text(&mut self, x: &str, op: Op, v: &str) -> String {
        // SQLite folds ASCII only: other text is lowered on both sides by `lower_text` (nori-db).
        let ascii = v.is_ascii();
        let (have, v) = if ascii { (format!("coalesce({x},'')"), v.to_string()) } else { (format!("lower_text(coalesce({x},''))"), v.to_lowercase()) };
        let nocase = if ascii { " COLLATE NOCASE" } else { "" };
        let like = |v: &str| v.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        match op {
            Op::Is if v.is_empty() => format!("{have}=''"),
            // The bare expression so that an index on it applies; NULL can only equal the empty string.
            Op::Is if ascii => format!("{x}={} COLLATE NOCASE", self.arg(Sql::Text(v))),
            Op::Is => format!("{have}={}", self.arg(Sql::Text(v))),
            Op::IsNot => format!("{have}<>{}{nocase}", self.arg(Sql::Text(v))),
            op => {
                let pattern = match op {
                    Op::StartsWith => format!("{}%", like(&v)),
                    Op::EndsWith => format!("%{}", like(&v)),
                    _ => format!("%{}%", like(&v)),
                };
                let not = if op == Op::NotContains { "NOT " } else { "" };
                format!("{have} {not}LIKE {} ESCAPE '\\'", self.arg(Sql::Text(pattern)))
            }
        }
    }

    fn rule(&mut self, r: &Rule) -> String {
        let (_, kind, x) = r.field.def();
        let x = r.field.stats_column().filter(|_| r.needs_stats()).unwrap_or(x);
        match (&r.value, kind) {
            // A song is of each of its genres: a match is any of them, a "not" none of them.
            (Val::Text(v), _) if r.field == Genre && !v.is_empty() => {
                let (op, negative) = match r.op {
                    Op::IsNot => (Op::Is, true),
                    Op::NotContains => (Op::Contains, true),
                    op => (op, false),
                };
                let exists = Self::genre_exists(&self.text("genre_each.value", op, v));
                if negative { format!("NOT {exists}") } else { exists }
            }
            (Val::Text(v), _) => self.text(x, r.op, v),
            (Val::Num(days), Kind::DateMs | Kind::DateIso) => {
                let cutoff = self.now_ms - days * DAY_MS;
                let within = r.op == Op::WithinDays;
                // Never played is 0 and must stay "not within" however far back the cutoff goes.
                let p = self.date_arg(kind, if kind == Kind::DateMs { cutoff.max(1) } else { cutoff });
                format!("{x}{}{p}", if within { ">=" } else { "<" })
            }
            (Val::Num(v), _) => {
                let op = match r.op {
                    Op::Is => "=",
                    Op::IsNot => "<>",
                    Op::Greater => ">",
                    _ => "<",
                };
                format!("{x}{op}{}", self.arg(Sql::Integer(*v)))
            }
            (Val::Range(a, b), _) => {
                format!("{x} BETWEEN {} AND {}", self.arg(Sql::Integer(*a)), self.arg(Sql::Integer(*b)))
            }
            (Val::Date(ms), _) => {
                let p = self.date_arg(kind, *ms);
                format!("{x}{}{p}", if r.op == Op::Greater { ">" } else { "<" })
            }
            (Val::DateRange(a, b), _) => format!("{x} BETWEEN {} AND {}", self.date_arg(kind, *a), self.date_arg(kind, *b)),
            (Val::None, _) => {
                let yes = r.op == Op::IsTrue;
                match r.field {
                    IsDownloaded => format!("{}EXISTS(SELECT 1 FROM downloads d WHERE d.server=i.server AND d.id=i.id AND d.done=1)", if yes { "" } else { "NOT " }),
                    // A correlated IN would rebuild the source's exclusion list for every candidate.
                    ExcludedFromMixes => format!("{}EXISTS(SELECT 1 FROM mix_excluded WHERE server=i.server AND song_id=i.id)", if yes { "" } else { "NOT " }),
                    // Written exactly like the partial index on starred songs.
                    _ if yes => format!("{x}=1"),
                    _ => format!("coalesce({x},0)<>1"),
                }
            }
        }
    }
}

// ---- evaluation --------------------------------------------------------------

/// The song of the index row `rowid`.
fn song(c: &Connection, rowid: i64) -> rusqlite::Result<Option<Song>> {
    c.prepare_cached(&format!("SELECT {} FROM items i WHERE rowid=?1", db::items::SONG))?.query_row([rowid], |r| db::items::song(r, 0)).optional()
}

/// CROSS JOIN pins the join order: without ANALYZE data the planner would still start from the index.
/// The plays are those of the songs' own rows: a group's are its members'.
pub fn tables(root: &Node) -> &'static str {
    if root.needs_stats() {
        concat!("FROM song_stats s CROSS JOIN items i ON s.server ", db::in_mixes!(), " AND i.server=s.server AND i.kind=2 AND i.id=s.song_id")
    } else {
        "FROM items i LEFT JOIN song_stats s ON s.server=i.server AND s.song_id=i.id"
    }
}

/// The songs of the playlist at positions `offset..offset+limit`, and how many positions were walked.
/// With `count_all` the walk does not stop at the end of the page, so the second number is the playlist's length.
pub fn run(c: &Connection, def: &Def, offset: usize, limit: usize, count_all: bool, now_ms: i64) -> rusqlite::Result<(Vec<Song>, usize)> {
    let mut cp = Compiler { args: Vec::new(), now_ms };
    let cond = cp.node(&def.root);
    let from = format!("{} WHERE {} AND {cond}", tables(&def.root), mixes::songs(c)?);
    let cap = def.limit.map(|l| l as usize);
    // A time budget needs the walk from the start; otherwise SQL skips to the page.
    let windowed = def.limit_ms.is_none();

    if windowed && count_all {
        let n: i64 = c.prepare_cached(&format!("SELECT count(*) {from}"))?.query_row(rusqlite::params_from_iter(cp.args), |r| r.get(0))?;
        return Ok((Vec::new(), cap.map_or(n as usize, |cap| (n as usize).min(cap))));
    }
    let order = match def.sort {
        Sort::Index => "i.rowid".to_string(),
        Sort::Random(seed) => {
            cp.args.extend(mixes::shuffled_params(seed));
            format!("{}, i.rowid", mixes::shuffled_order("i.rowid", cp.args.len() - 1, cp.args.len()))
        }
        Sort::By(f, descending) => {
            // The title, album and artist keep their natural keys (nori_db::natural_key).
            let key = match f {
                Title | Album | Artist => format!("{}_key", f.def().2),
                _ if f.kind() == Kind::Text => format!("{} COLLATE natural_order", f.def().2),
                _ => f.def().2.to_string(),
            };
            format!("{key}{}, i.rowid", if descending { " DESC" } else { "" })
        }
    };
    // A LIMIT lets SQLite keep a top-N heap instead of sorting every match.
    let window = if windowed {
        let take = cap.map_or(limit, |cap| limit.min(cap.saturating_sub(offset)));
        cp.args.push(Sql::Integer(take as i64));
        cp.args.push(Sql::Integer(offset as i64));
        format!(" LIMIT ?{} OFFSET ?{}", cp.args.len() - 1, cp.args.len())
    } else if let Some(cap) = cap {
        cp.args.push(Sql::Integer(cap as i64));
        format!(" LIMIT ?{}", cp.args.len())
    } else {
        String::new()
    };
    let duration = if def.limit_ms.is_some() { "i.duration" } else { "0" };
    let mut st = c.prepare_cached(&format!("SELECT i.rowid, {duration} {from} ORDER BY {order}{window}"))?;
    let mut rows = st.query(rusqlite::params_from_iter(cp.args))?;

    let budget = def.limit_ms.unwrap_or(i64::MAX);
    let (mut page, mut position, mut total_ms) = (Vec::new(), if windowed { offset } else { 0 }, 0i64);
    let mut left = db::Undecodable::new("smart playlist");
    while let Some(r) = rows.next()? {
        if cap.is_some_and(|cap| position >= cap) || (!count_all && page.len() >= limit) {
            break;
        }
        let read = || -> rusqlite::Result<(i64, Option<i64>)> { Ok((r.get(0)?, r.get(1)?)) };
        let Some((rowid, duration_s)) = left.kept(read())? else { continue };
        total_ms = total_ms.saturating_add(duration_s.unwrap_or(0) * 1000);
        if total_ms > budget {
            break;
        }
        if position >= offset && page.len() < limit {
            page.extend(left.kept(song(c, rowid))?.flatten());
        }
        position += 1;
    }
    Ok((page, position))
}

/// The built-in definitions the UI offers as starting points; not stored until saved.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_defaults() -> Vec<SmartPlaylist> {
    let one = |field: &str, op: &str, value: Value| json!({ "all": true, "rules": [{ "field": field, "op": op, "value": value }] });
    let sorted = |field: &str, descending: bool| json!({ "field": field, "descending": descending });
    let defs = [
        ("default-most-played", SmartBuiltin::MostPlayed, json!({ "match": one("playCount", "greater", json!(0)), "sort": sorted("playCount", true), "limit": 100 })),
        ("default-recently-played", SmartBuiltin::RecentlyPlayed, json!({ "match": one("lastPlayed", "withinDays", json!(30)), "sort": sorted("lastPlayed", true), "limit": 100 })),
        ("default-recently-added", SmartBuiltin::RecentlyAdded, json!({ "match": one("added", "withinDays", json!(90)), "sort": sorted("added", true), "limit": 200 })),
        ("default-never-played", SmartBuiltin::NeverPlayed, json!({ "match": one("playCount", "is", json!(0)), "sort": { "field": "random", "seed": 0 }, "limit": 100 })),
        ("default-top-rated", SmartBuiltin::TopRated, json!({ "match": one("userRating", "greater", json!(3)), "sort": sorted("userRating", true), "limit": 200 })),
        (
            "default-forgotten-favourites",
            SmartBuiltin::ForgottenFavourites,
            json!({ "match": { "all": true, "rules": [{ "field": "starred", "op": "isTrue" }, { "field": "lastPlayed", "op": "notWithinDays", "value": 180 }] },
                    "sort": sorted("lastPlayed", false), "limit": 100 }),
        ),
        ("default-long-tracks", SmartBuiltin::LongTracks, json!({ "match": one("duration", "greater", json!(600)), "sort": sorted("duration", true), "limit": 100 })),
    ];
    defs.into_iter().map(|(id, builtin, json)| SmartPlaylist { id: id.into(), name: String::new(), json: json.to_string(), builtin: Some(builtin) }).collect()
}

/// A smart playlist as its page shows it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartPage {
    pub songs: Vec<Song>,
    /// The songs' summed length in seconds.
    pub seconds: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::{song, DAY, NOW};

    #[test]
    fn match_any_walks_genres_once() {
        let mut c = db::open("", "t").unwrap();
        let mut tagged = song("two", "", "", "", "House", 1999);
        tagged.genres = vec!["House".into(), "Électro".into()];
        let songs = [tagged, song("one", "", "", "", "Rock", 1980), song("other", "", "", "", "100X", 1990), song("bare", "", "", "", "", 2000)];
        db::index(&mut c, &[], &[], &songs).unwrap();
        let genre = |op: &str, value: &str| json!({"field": "genre", "op": op, "value": value});
        let check = |group: Value, scans: usize, expected: &[&str]| {
            let def = parse(&json!({"match": group}).to_string()).unwrap();
            let mut cp = Compiler { args: Vec::new(), now_ms: NOW };
            let sql = cp.node(&def.root);
            assert_eq!(sql.matches(db::items::EACH_GENRE).count(), scans, "{sql}");
            let (page, _) = run(&c, &def, 0, 10, false, NOW).unwrap();
            assert_eq!(page.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), expected);
            assert_eq!(run(&c, &def, 0, 0, true, NOW).unwrap().1, expected.len());
        };
        check(json!({"all": false, "rules": [
            genre("is", "rock"), {"field": "year", "op": "is", "value": 2000}, genre("startsWith", "éL"),
            genre("contains", "100%"), genre("endsWith", "zz")
        ]}), 1, &["two", "one", "bare"]);
        check(json!({"all": false, "rules": [genre("is", "jazz"), genre("is", ""), genre("is", "folk")]}), 1, &["bare"]);
        // Different tags can satisfy each requirement. A negative rule excludes the whole song.
        check(json!({"rules": [genre("is", "house"), genre("is", "électro")]}), 2, &["two"]);
        for negative in [genre("isNot", "house"), genre("notContains", "éle")] {
            check(json!({"all": false, "rules": [genre("is", "jazz"), negative, genre("is", "folk")]}), 2, &["one", "other", "bare"]);
        }
        // A non-text tag must not abort the Unicode comparison before the next tag matches.
        c.execute(r#"UPDATE items SET genres='[1,"Rock"]' WHERE id='one'"#, []).unwrap();
        check(json!({"all": false, "rules": [genre("is", "Rock"), genre("is", "Électro")]}), 1, &["two", "one"]);
    }

    #[test]
    fn match_any_handles_large_genre_rules() {
        let mut c = db::open("", "t").unwrap();
        let mut tagged = song("two", "", "", "", "Jazz", 1999);
        tagged.genres = vec!["Jazz".into(), "Rock".into()];
        db::index(&mut c, &[], &[], &[tagged]).unwrap();

        let rock = json!({"field": "genre", "op": "is", "value": "Rock"});
        let mut many: Vec<_> = (1..500).map(|i| json!({"field": "genre", "op": "is", "value": format!("genre{i}")})).collect();
        many.push(rock.clone());
        let any = |rules: Vec<Value>| json!({"all": false, "rules": rules});
        // The surrounding rules count toward SQLite's depth limit even for a small inner group.
        let mut nested = vec![any(vec![rock.clone(); 16])];
        nested.extend(vec![json!({"field": "year", "op": "is", "value": 1999}); 970]);
        // The second tag satisfies the first rule before SQLite needs to evaluate the oversized LIKE.
        let long = vec![rock, json!({"field": "genre", "op": "contains", "value": "x".repeat(49_999)})];
        for group in [any(many), any(long), json!({"rules": nested})] {
            let def = parse(&json!({"match": group}).to_string()).unwrap();
            let (page, _) = run(&c, &def, 0, 10, false, NOW).unwrap();
            assert_eq!(page.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["two"]);
            assert_eq!(run(&c, &def, 0, 0, true, NOW).unwrap().1, 1);
        }
    }

    #[test]
    fn added_matches_and_sorts_in_utc() {
        let mut c = db::open("", "t").unwrap();
        let dated = |id: &str, created: &str| Song { created: Some(created.into()), ..song(id, "", "", "", "", 0) };
        let songs = [
            dated("yesterday", "2026-08-29T00:30:00+02:00"),
            dated("newest", "2026-08-28T23:30:00-02:00"),
            dated("midnight", "2026-08-29T00:00:00Z"),
            dated("fraction", "2026-08-29T00:00:00.500Z"),
            song("unknown", "", "", "", "", 0),
        ];
        db::index(&mut c, &[], &[], &songs).unwrap();
        let now = db::iso_ms("2026-08-30T00:00:00.500Z");
        let check = |op: &str, value: Value, expected: &[&str]| {
            let rule = json!({"field": "added", "op": op, "value": value});
            let def = parse(&json!({"match": {"rules": [rule]}, "sort": {"field": "added", "descending": true}}).to_string()).unwrap();
            let (page, _) = run(&c, &def, 0, 10, false, now).unwrap();
            assert_eq!(page.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), expected, "{op}");
            assert_eq!(run(&c, &def, 0, 0, true, now).unwrap().1, expected.len());
        };
        check("greater", json!("2026-08-28"), &["newest", "fraction", "midnight"]);
        check("greater", json!("2026-08-29T00:00:00"), &["newest", "fraction"]);
        check("less", json!("2026-08-29"), &["yesterday", "unknown"]);
        check("between", json!(["2026-08-28", "2026-08-29T00:00:00"]), &["midnight", "yesterday"]);
        check("withinDays", json!(1), &["newest", "fraction"]);
        check("notWithinDays", json!(1), &["midnight", "yesterday", "unknown"]);
    }

    #[test]
    fn dates_convert_both_ways() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00");
        assert_eq!(iso_from_ms(1_709_251_199_000), "2024-02-29T23:59:59");
        assert_eq!(iso_from_ms(NOW), "2026-08-29T10:40:00");
        assert_eq!(date(&json!("2024-02-29T23:59:59.123Z"), false, "").unwrap(), 1_709_251_199_000);
        assert_eq!(date(&json!("1970-01-01"), false, "").unwrap(), 0);
        assert_eq!(date(&json!("1970-01-01"), true, "").unwrap(), DAY - 1);
        for bad in ["2024", "2024/01/01", "2024-00-10", "2024-01-01T25:00:00", "2024-01-01 10:00:00", "ünï-cö-dé"] {
            assert!(date(&json!(bad), false, "").is_err(), "{bad}");
        }
    }
}
