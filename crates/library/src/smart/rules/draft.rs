//! The smart playlist editor's flat form of [`Rules`]: a top-level group, groups nested one level inside
//! it, sort, limit and refresh delay. What the form can't show unchanged, such as a group nested deeper,
//! is [`Leaf::Kept`]: shown read-only and written back as it came.

use nori_model::{Result, SmartProblem};
use serde_json::{json, Map, Value};

use super::{bad, Condition, Field, Group, Kind, Limit, Node, Op, Operand, Order, PlaylistRef, Rules, SortBy, SortKey};

/// What a rule's row asks to be typed or picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Text,
    Number,
    /// "YYYY-MM-DD".
    Date,
    /// A number of days.
    Days,
    /// "true" or "false".
    Flag,
    /// A playlist's id.
    Playlist,
}

/// A condition as the form holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleRow {
    pub field: Field,
    pub op: Op,
    /// What was typed or picked; the lower end of a range.
    pub value: String,
    /// The upper end of a range, empty otherwise.
    pub upper: String,
}

impl RuleRow {
    /// A row for `field` waiting for its value.
    pub fn new(field: Field) -> RuleRow {
        let op = field.ops()[0];
        let mut row = RuleRow { field, op, value: String::new(), upper: String::new() };
        row.value = row.empty_value();
        row
    }

    pub fn input(&self) -> Input {
        match (self.op, self.field.kind()) {
            (Op::IsMissing | Op::IsPresent, _) | (_, Kind::Flag) => Input::Flag,
            (Op::InTheLast | Op::NotInTheLast, _) => Input::Days,
            (_, Kind::Number) => Input::Number,
            (_, Kind::Date) => Input::Date,
            (_, Kind::Text) => Input::Text,
            (_, Kind::Playlist) => Input::Playlist,
        }
    }

    /// Whether the row takes both ends of a range.
    pub fn is_range(&self) -> bool {
        self.op == Op::InTheRange
    }

    /// The row now looks at `field`, with its first operator, since the old one may not apply.
    pub fn set_field(&mut self, field: Field) {
        let op = field.ops()[0];
        self.change(field, op);
    }

    pub fn set_op(&mut self, op: Op) {
        self.change(self.field.clone(), op);
    }

    /// What was typed stays while the row asks for the same kind of value.
    fn change(&mut self, field: Field, op: Op) {
        let before = self.input();
        (self.field, self.op) = (field, op);
        if self.input() != before {
            self.value = self.empty_value();
            self.upper.clear();
        } else if !self.is_range() {
            self.upper.clear();
        }
    }

    /// A flag is picked rather than typed, so it starts as true.
    fn empty_value(&self) -> String {
        if self.input() == Input::Flag { "true".into() } else { String::new() }
    }

    /// Nothing typed yet: such a row is left out of the rules.
    fn is_blank(&self) -> bool {
        self.value.trim().is_empty() && self.upper.trim().is_empty()
    }

    fn of(c: &Condition) -> RuleRow {
        let (value, upper) = match &c.value {
            Operand::Text(s) | Operand::Date(s) | Operand::Playlist(PlaylistRef::Id(s) | PlaylistRef::Path(s)) => (s.clone(), String::new()),
            Operand::Number(n) => (n.to_string(), String::new()),
            Operand::Numbers(low, high) => (low.to_string(), high.to_string()),
            Operand::Dates(low, high) => (low.clone(), high.clone()),
            Operand::Days(days) => (days.to_string(), String::new()),
            Operand::Flag(b) => (b.to_string(), String::new()),
        };
        RuleRow { field: c.field.clone(), op: c.op, value, upper }
    }

    fn condition(&self) -> std::result::Result<Condition, SmartProblem> {
        let input = self.input();
        let typed = |s: &str| match input {
            // Anything that isn't a number reads as null, which no number field takes.
            Input::Number | Input::Days => serde_json::from_str(s.trim()).unwrap_or(Value::Null),
            Input::Text => json!(s),
            Input::Date | Input::Flag | Input::Playlist => json!(s.trim()),
        };
        let value = if self.is_range() { json!([typed(&self.value), typed(&self.upper)]) } else { typed(&self.value) };
        Condition::new(self.field.clone(), self.op, &value)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Leaf {
    Rule(RuleRow),
    /// A node the form can't show unchanged: read-only, and written back as it came.
    Kept(Value),
}

impl Leaf {
    /// The row that gives `node` back when saved, else `node` kept.
    fn of(node: &Node) -> Leaf {
        if let Node::Condition(c) = node {
            let row = RuleRow::of(c);
            if !row.is_blank() && row.condition().as_ref() == Ok(c) {
                return Leaf::Rule(row);
            }
        }
        Leaf::Kept(node.to_value())
    }

    fn node(&self, path: &str) -> Result<Option<Node>> {
        match self {
            Leaf::Rule(row) if row.is_blank() => Ok(None),
            Leaf::Rule(row) => row.condition().map(|c| Some(Node::Condition(c))).or_else(|problem| bad(path, problem)),
            Leaf::Kept(v) => Ok(Some(Node::read(v))),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Leaf(Leaf),
    /// A group inside the top-level one.
    Group { all: bool, leaves: Vec<Leaf> },
}

impl Row {
    fn of(node: &Node) -> Row {
        match node {
            // An empty group would be left out of the save, so it is kept as it is.
            Node::Group(g) if !g.nodes.is_empty() => Row::Group { all: g.all, leaves: g.nodes.iter().map(Leaf::of).collect() },
            node => Row::Leaf(Leaf::of(node)),
        }
    }

    fn blank() -> Row {
        Row::Leaf(blank())
    }
}

fn blank() -> Leaf {
    Leaf::Rule(RuleRow::new(Field::Genre))
}

impl Limit {
    /// A limit as typed: none for anything but a number above 0; a percent stops at 100.
    pub fn typed(text: &str, percent: bool) -> Option<Limit> {
        let n: u32 = text.trim().parse().ok().filter(|n| *n > 0)?;
        Some(if percent { Limit::Percent(n.min(100) as u8) } else { Limit::Count(n) })
    }
}

/// Whether Navidrome reads `s` as a refresh delay: Go's durations ("1h30m", "1.5h"), with days and weeks.
fn is_duration(s: &str) -> bool {
    // "ms" before "m".
    const UNITS: [&str; 10] = ["ns", "us", "µs", "μs", "ms", "s", "m", "h", "d", "w"];
    let mut rest = s;
    while !rest.is_empty() {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        if rest[..rest.len() - after.len()].parse::<f64>().is_err() {
            return false;
        }
        let Some(next) = UNITS.iter().find_map(|unit| after.strip_prefix(unit)) else { return false };
        rest = next;
    }
    !s.is_empty()
}

/// A playlist's rules as the editor holds them.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// Whether every row of the top-level group must match, or any one.
    pub all: bool,
    pub rows: Vec<Row>,
    /// Each key with its own direction.
    pub sort: Vec<SortKey>,
    pub limit: Option<Limit>,
    /// The refresh delay as typed; empty is none.
    pub refresh: String,
    /// The top-level keys the form doesn't show.
    other: Map<String, Value>,
}

impl Default for Draft {
    /// A new draft: one rule waiting for a genre, a random order and 100 songs.
    fn default() -> Draft {
        Draft {
            all: true,
            rows: vec![Row::blank()],
            sort: vec![SortKey { by: SortBy::Random, descending: false }],
            limit: Some(Limit::Count(100)),
            refresh: String::new(),
            other: Map::new(),
        }
    }
}

impl Draft {
    /// The form of `rules`. A top-level `order` becomes each sort key's own direction.
    pub fn from_rules(rules: &Rules) -> Draft {
        let mut sort = rules.sort.clone();
        if rules.order == Some(Order::Desc) {
            // With no sort the server sorts by title, and `order` reverses that too.
            if sort.is_empty() {
                sort.push(SortKey { by: SortBy::Field(Field::Title), descending: false });
            }
            for key in &mut sort {
                key.descending = !key.descending;
            }
        }
        let mut rows: Vec<Row> = rules.group.nodes.iter().map(Row::of).collect();
        if rows.is_empty() {
            rows.push(Row::blank());
        }
        Draft { all: rules.group.all, rows, sort, limit: rules.limit, refresh: rules.refresh.clone().unwrap_or_default(), other: rules.other.clone() }
    }

    /// A blank rule at the end of the top-level group, or of the group at row `group`.
    pub fn add_rule(&mut self, group: Option<usize>) {
        match group {
            None => self.rows.push(Row::blank()),
            Some(at) => {
                if let Some(Row::Group { leaves, .. }) = self.rows.get_mut(at) {
                    leaves.push(blank());
                }
            }
        }
    }

    /// A group with one blank rule, joined the other way from the top-level one.
    pub fn add_group(&mut self) {
        self.rows.push(Row::Group { all: !self.all, leaves: vec![blank()] });
    }

    /// Takes away row `at`, or rule `at` of the group at row `group`. A group goes with its last rule, and
    /// the form always keeps one rule to fill in.
    pub fn remove(&mut self, group: Option<usize>, at: usize) {
        match group {
            None => {
                if at < self.rows.len() {
                    self.rows.remove(at);
                }
            }
            Some(row) => {
                let Some(Row::Group { leaves, .. }) = self.rows.get_mut(row) else { return };
                if at < leaves.len() {
                    leaves.remove(at);
                }
                if leaves.is_empty() {
                    self.rows.remove(row);
                }
            }
        }
        if self.rows.is_empty() {
            self.rows.push(Row::blank());
        }
    }

    /// The rules to save. Rules and groups with nothing typed in are left out; a problem's path names the
    /// form's row (`all[1].any[0]`).
    pub fn to_rules(&self) -> Result<Rules> {
        let top = Group::key(self.all);
        let mut nodes = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let path = format!("{top}[{i}]");
            match row {
                Row::Leaf(leaf) => nodes.extend(leaf.node(&path)?),
                Row::Group { all, leaves } => {
                    let mut inner = Vec::new();
                    for (j, leaf) in leaves.iter().enumerate() {
                        inner.extend(leaf.node(&format!("{path}.{}[{j}]", Group::key(*all)))?);
                    }
                    if !inner.is_empty() {
                        nodes.push(Node::Group(Group { all: *all, nodes: inner }));
                    }
                }
            }
        }
        // The server refuses a playlist with no rules.
        if nodes.is_empty() {
            return bad(top, SmartProblem::NotRuleOrGroup);
        }
        let sort = self.sort.iter().map(sort_key).collect::<Result<_>>()?;
        let refresh = Some(self.refresh.trim()).filter(|r| !r.is_empty());
        if refresh.is_some_and(|r| r != "0" && !is_duration(r)) {
            return bad("refreshDelay", SmartProblem::NotDuration);
        }
        Ok(Rules { group: Group { all: self.all, nodes }, sort, order: None, limit: self.limit, refresh: refresh.map(String::from), other: self.other.clone() })
    }
}

/// A sort key from the form, a tag typed by name made the field it names.
fn sort_key(key: &SortKey) -> Result<SortKey> {
    let by = match &key.by {
        SortBy::Field(Field::Playlist) => return bad("sort", SmartProblem::CannotSort),
        SortBy::Field(Field::Tag(name)) if name.trim().is_empty() => return bad("sort", SmartProblem::NoField),
        SortBy::Field(Field::Tag(name)) => SortBy::Field(Field::from_name(name.trim())),
        by => by.clone(),
    };
    Ok(SortKey { by, descending: key.descending })
}

#[cfg(test)]
mod tests {
    use nori_model::CoreError;

    use super::super::smart_defaults;
    use super::*;

    fn rules(text: &str) -> Rules {
        Rules::from_json(text).unwrap()
    }

    fn leaf(field: Field, op: Op, value: &str, upper: &str) -> Leaf {
        Leaf::Rule(RuleRow { field, op, value: value.into(), upper: upper.into() })
    }

    fn row(field: &str, op: Op, value: &str, upper: &str) -> Row {
        Row::Leaf(leaf(Field::from_name(field), op, value, upper))
    }

    fn draft(rows: Vec<Row>) -> Draft {
        Draft { rows, ..Draft::default() }
    }

    fn saved(d: &Draft) -> Value {
        d.to_rules().unwrap().to_value()
    }

    #[test]
    fn templates_open_in_the_form_and_save_unchanged() {
        for (builtin, rules) in smart_defaults() {
            let d = Draft::from_rules(&rules);
            assert!(d.rows.iter().all(|r| matches!(r, Row::Leaf(Leaf::Rule(_)))), "{builtin:?}");
            assert_eq!(d.to_rules().unwrap(), rules, "{builtin:?}");
        }
    }

    #[test]
    fn unknown_rules_survive_an_edit_and_a_save() {
        let unknown = [json!({"sounds": {"title": "Song"}}), json!({"gt": {"myrate": 3}}), json!({"inPlaylist": {"path": "../other.nsp"}})];
        let mut d = Draft::from_rules(&rules(
            r#"{"all":[{"sounds":{"title":"Song"}},{"is":{"genre":"Rock"}},{"any":[{"gt":{"myrate":3}},{"is":{"mytag":"x"}}]},{"inPlaylist":{"path":"../other.nsp"}}],"sort":"year","limit":10,"offset":5}"#,
        ));
        assert_eq!(d.rows[0], Row::Leaf(Leaf::Kept(unknown[0].clone())));
        assert_eq!(d.rows[3], Row::Leaf(Leaf::Kept(unknown[2].clone())));
        assert_eq!(d.rows[2], Row::Group { all: false, leaves: vec![Leaf::Kept(unknown[1].clone()), leaf(Field::Tag("mytag".into()), Op::Is, "x", "")] });
        let Row::Leaf(Leaf::Rule(genre)) = &mut d.rows[1] else { panic!("{:?}", d.rows[1]) };
        genre.value = "Jazz".into();
        d.add_rule(None);
        d.add_rule(Some(2));
        d.limit = Limit::typed("25", false);
        assert_eq!(
            saved(&d),
            json!({"all": [unknown[0], {"is": {"genre": "Jazz"}}, {"any": [unknown[1], {"is": {"mytag": "x"}}]}, unknown[2]], "sort": "year", "limit": 25, "offset": 5})
        );
    }

    #[test]
    fn a_group_two_levels_deep_is_read_only_and_saved_unchanged() {
        let text = r#"{"all":[{"any":[{"is":{"loved":true}},{"all":[{"gt":{"rating":3}},{"any":[{"is":{"genre":"Rock"}}]}]}]}],"sort":"title"}"#;
        let d = Draft::from_rules(&rules(text));
        let Row::Group { all: false, leaves } = &d.rows[0] else { panic!("{:?}", d.rows[0]) };
        assert_eq!(leaves[1], Leaf::Kept(json!({"all": [{"gt": {"rating": 3}}, {"any": [{"is": {"genre": "Rock"}}]}]})));
        assert_eq!(d.to_rules().unwrap(), rules(text));
    }

    #[test]
    fn what_the_form_would_change_is_kept() {
        // A blank row would be dropped; an empty group too; a number the form writes another way.
        for node in [r#"{"is":{"comment":""}}"#, r#"{"contains":{"title":" "}}"#, r#"{"any":[]}"#] {
            let text = format!(r#"{{"all":[{node}]}}"#);
            let d = Draft::from_rules(&rules(&text));
            assert_eq!(d.rows, [Row::Leaf(Leaf::Kept(serde_json::from_str(node).unwrap()))], "{node}");
            assert_eq!(d.to_rules().unwrap(), rules(&text), "{node}");
        }
    }

    #[test]
    fn order_becomes_each_keys_direction() {
        let cases = [
            (r#"{"all":[{"is":{"loved":true}}],"sort":"year,-title","order":"desc"}"#, "-year,title"),
            (r#"{"all":[{"is":{"loved":true}}],"order":"desc"}"#, "-title"),
            (r#"{"all":[{"is":{"loved":true}}],"sort":"-year","order":"asc"}"#, "-year"),
        ];
        for (text, sort) in cases {
            assert_eq!(saved(&Draft::from_rules(&rules(text))), json!({"all": [{"is": {"loved": true}}], "sort": sort}), "{text}");
        }
    }

    #[test]
    fn typed_rows_become_navidromes_values() {
        let mut d = draft(vec![
            row("title", Op::Is, "1999", ""),
            row("year", Op::InTheRange, " 1970 ", "1979"),
            row("rgtrackgain", Op::InTheRange, "-9.5", "-2"),
            row("dateadded", Op::Before, " 2024-05-31 ", ""),
            row("lastplayed", Op::InTheRange, "2024-01-01", "2024-02-01"),
            row("lastplayed", Op::NotInTheLast, "30", ""),
            row("loved", Op::Is, "false", ""),
            row("genre", Op::IsMissing, "true", ""),
            Row::Leaf(leaf(Field::Playlist, Op::NotInPlaylist, "pl-1", "")),
            Row::Leaf(leaf(Field::Tag(" MyTag ".into()), Op::Contains, "x", "")),
            row("artist", Op::Is, "  ", ""),
            Row::Group { all: false, leaves: vec![blank()] },
        ]);
        d.sort = vec![SortKey { by: SortBy::Field(Field::Tag("Genre".into())), descending: true }, SortKey { by: SortBy::Field(Field::Title), descending: false }];
        d.limit = Limit::typed("250", true);
        d.refresh = " 1d12h ".into();
        assert_eq!(
            saved(&d),
            json!({"all": [
                {"is": {"title": "1999"}},
                {"inTheRange": {"year": [1970, 1979]}},
                {"inTheRange": {"rgtrackgain": [-9.5, -2]}},
                {"before": {"dateadded": "2024-05-31"}},
                {"inTheRange": {"lastplayed": ["2024-01-01", "2024-02-01"]}},
                {"notInTheLast": {"lastplayed": 30}},
                {"is": {"loved": false}},
                {"isMissing": {"genre": true}},
                {"notInPlaylist": {"id": "pl-1"}},
                {"contains": {"mytag": "x"}},
            ], "sort": "-genre,title", "limitPercent": 100, "refreshDelay": "1d12h"})
        );
    }

    #[test]
    fn a_problem_names_the_forms_row() {
        use SmartProblem::*;
        let one = || vec![row("year", Op::Gt, "1990", "")];
        let nested = Row::Group { all: false, leaves: vec![blank(), leaf(Field::DateAdded, Op::After, "2024-13-01", "")] };
        let sorted = |field| Draft { sort: vec![SortKey { by: SortBy::Field(field), descending: false }], ..draft(one()) };
        let cases = [
            (draft(vec![Row::blank()]), "all", NotRuleOrGroup),
            (Draft { all: false, ..draft(vec![]) }, "any", NotRuleOrGroup),
            (draft(vec![Row::blank(), row("year", Op::Gt, "soon", "")]), "all[1]", NotNumber),
            (draft(vec![nested]), "all[0].any[1]", NotDate),
            (draft(vec![row("lastplayed", Op::InTheLast, "-1", "")]), "all[0]", DaysOutOfRange),
            (draft(vec![row("lastplayed", Op::InTheLast, "1.5", "")]), "all[0]", NotNumber),
            (draft(vec![row("year", Op::InTheRange, "1980", "1970")]), "all[0]", Backwards),
            (draft(vec![row("year", Op::InTheRange, "1980", "")]), "all[0]", NotNumber),
            (draft(vec![row("year", Op::Contains, "19", "")]), "all[0]", WrongOperator),
            (draft(vec![row("", Op::Is, "x", "")]), "all[0]", NoField),
            (draft(vec![row("random", Op::Is, "x", "")]), "all[0]", UnknownField),
            (Draft { refresh: "daily".into(), ..draft(one()) }, "refreshDelay", NotDuration),
            (sorted(Field::Playlist), "sort", CannotSort),
            (sorted(Field::Tag(" ".into())), "sort", NoField),
        ];
        for (d, path, problem) in cases {
            match d.to_rules() {
                Err(CoreError::Smart { path: at, problem: found }) => assert_eq!((at.as_str(), found), (path, problem), "{d:?}"),
                other => panic!("{d:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn refresh_delays_are_read_as_navidrome_reads_them() {
        let cases = [("12h", true), ("1d", true), ("1w", true), ("1d12h", true), ("1h30m0s", true), ("1.5h", true), ("500ms", true), ("", false), ("12", false), ("d", false), ("-1h", false), ("1h 30m", false), ("1y", false)];
        for (text, read) in cases {
            assert_eq!(is_duration(text), read, "{text:?}");
        }
    }

    #[test]
    fn the_forms_own_edits() {
        let mut r = RuleRow::new(Field::Genre);
        r.value = "Rock".into();
        r.set_op(Op::Is);
        assert_eq!(r.value, "Rock");
        r.set_field(Field::Year);
        assert_eq!((r.op, r.value.as_str(), r.input()), (Op::Is, "", Input::Number));
        r.set_op(Op::InTheRange);
        (r.value, r.upper) = ("1970".into(), "1979".into());
        r.set_op(Op::Gt);
        assert_eq!((r.value.as_str(), r.upper.as_str()), ("1970", ""));
        r.set_field(Field::Loved);
        assert_eq!((r.op, r.value.as_str()), (Op::Is, "true"));

        let mut d = Draft::default();
        d.add_group();
        d.add_rule(Some(1));
        assert!(matches!(&d.rows[1], Row::Group { all: false, leaves } if leaves.len() == 2));
        d.remove(Some(1), 0);
        d.remove(Some(1), 0);
        assert_eq!(d.rows, [Row::blank()]);
        d.remove(None, 0);
        assert_eq!(d.rows, [Row::blank()]);

        let limits = [("25", false), (" 150 ", true), ("0", false), ("x", true)].map(|(t, p)| Limit::typed(t, p));
        assert_eq!(limits, [Some(Limit::Count(25)), Some(Limit::Percent(100)), None, None]);
    }
}
