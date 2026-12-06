//! The draft as records and coarse calls for Kotlin, whose editor holds a [`RulesDraft`] in its state and
//! gives it back with each change. Rust clients use [`Draft`] itself.

use nori_model::{CoreError, SmartBuiltin};
use serde_json::{Map, Value};

use super::super::{smart_defaults, Field, Limit, Op, Rules, SortBy, SortKey, FIELDS};
use super::{Draft, Input, Leaf, Row, RuleRow};

type Result<T> = std::result::Result<T, CoreError>;

/// A condition's row. `field` is the field's name, or the tag's when `tag`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DraftRule {
    pub field: String,
    pub tag: bool,
    pub op: String,
    pub value: String,
    pub upper: String,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DraftLeaf {
    Rule { rule: DraftRule },
    /// Read-only; `json` is written back as it is.
    Kept { json: String },
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DraftRow {
    Leaf { leaf: DraftLeaf },
    Group { all: bool, leaves: Vec<DraftLeaf> },
}

/// One sort key: a field's name, or `random`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DraftSort {
    pub field: String,
    pub descending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DraftLimit {
    Count { count: u32 },
    Percent { percent: u8 },
}

/// [`Draft`] as the editor holds it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RulesDraft {
    pub all: bool,
    pub rows: Vec<DraftRow>,
    pub sort: Vec<DraftSort>,
    pub limit: Option<DraftLimit>,
    pub refresh: String,
    /// The top-level keys the form doesn't show, as JSON.
    pub other: String,
}

/// What a rule's row asks for now: its input, whether it takes both ends of a range, and the operators
/// its field takes.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DraftShape {
    pub input: Input,
    pub range: bool,
    pub ops: Vec<String>,
}

/// A starting point the editor offers, as the rules it saves.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RuleTemplate {
    pub builtin: SmartBuiltin,
    pub rules_json: String,
}

fn field_of(name: &str, tag: bool) -> Field {
    match name {
        "playlist" if !tag => Field::Playlist,
        _ if tag => Field::Tag(name.to_string()),
        name => Field::from_name(name),
    }
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_default()
}

impl From<&RuleRow> for DraftRule {
    fn from(r: &RuleRow) -> DraftRule {
        DraftRule { field: r.field.name().to_string(), tag: matches!(r.field, Field::Tag(_)), op: r.op.name().to_string(), value: r.value.clone(), upper: r.upper.clone() }
    }
}

impl From<&DraftRule> for RuleRow {
    fn from(r: &DraftRule) -> RuleRow {
        let field = field_of(&r.field, r.tag);
        let op = Op::from_name(&r.op).unwrap_or(field.ops()[0]);
        RuleRow { field, op, value: r.value.clone(), upper: r.upper.clone() }
    }
}

impl From<&Leaf> for DraftLeaf {
    fn from(l: &Leaf) -> DraftLeaf {
        match l {
            Leaf::Rule(r) => DraftLeaf::Rule { rule: r.into() },
            Leaf::Kept(v) => DraftLeaf::Kept { json: v.to_string() },
        }
    }
}

impl From<&DraftLeaf> for Leaf {
    fn from(l: &DraftLeaf) -> Leaf {
        match l {
            DraftLeaf::Rule { rule } => Leaf::Rule(rule.into()),
            DraftLeaf::Kept { json } => Leaf::Kept(json_of(json)),
        }
    }
}

impl From<&Row> for DraftRow {
    fn from(r: &Row) -> DraftRow {
        match r {
            Row::Leaf(leaf) => DraftRow::Leaf { leaf: leaf.into() },
            Row::Group { all, leaves } => DraftRow::Group { all: *all, leaves: leaves.iter().map(Into::into).collect() },
        }
    }
}

impl From<&DraftRow> for Row {
    fn from(r: &DraftRow) -> Row {
        match r {
            DraftRow::Leaf { leaf } => Row::Leaf(leaf.into()),
            DraftRow::Group { all, leaves } => Row::Group { all: *all, leaves: leaves.iter().map(Into::into).collect() },
        }
    }
}

impl From<Limit> for DraftLimit {
    fn from(l: Limit) -> DraftLimit {
        match l {
            Limit::Count(count) => DraftLimit::Count { count },
            Limit::Percent(percent) => DraftLimit::Percent { percent },
        }
    }
}

impl From<DraftLimit> for Limit {
    fn from(l: DraftLimit) -> Limit {
        match l {
            DraftLimit::Count { count } => Limit::Count(count),
            DraftLimit::Percent { percent } => Limit::Percent(percent),
        }
    }
}

fn sort_name(by: &SortBy) -> String {
    match by {
        SortBy::Field(f) => f.name().to_string(),
        SortBy::Random => "random".into(),
    }
}

impl From<&Draft> for RulesDraft {
    fn from(d: &Draft) -> RulesDraft {
        RulesDraft {
            all: d.all,
            rows: d.rows.iter().map(Into::into).collect(),
            sort: d.sort.iter().map(|k| DraftSort { field: sort_name(&k.by), descending: k.descending }).collect(),
            limit: d.limit.map(Into::into),
            refresh: d.refresh.clone(),
            other: Value::Object(d.other.clone()).to_string(),
        }
    }
}

impl From<&RulesDraft> for Draft {
    fn from(d: &RulesDraft) -> Draft {
        let by = |name: &str| if name.eq_ignore_ascii_case("random") { SortBy::Random } else { SortBy::Field(Field::from_name(name)) };
        Draft {
            all: d.all,
            rows: d.rows.iter().map(Into::into).collect(),
            sort: d.sort.iter().map(|k| SortKey { by: by(&k.field), descending: k.descending }).collect(),
            limit: d.limit.map(Into::into),
            refresh: d.refresh.clone(),
            other: match json_of(&d.other) {
                Value::Object(o) => o,
                _ => Map::new(),
            },
        }
    }
}

/// `draft` changed by `edit`.
fn edited(draft: RulesDraft, edit: impl FnOnce(&mut Draft)) -> RulesDraft {
    let mut d = Draft::from(&draft);
    edit(&mut d);
    RulesDraft::from(&d)
}

/// The starting points: Navidrome's rules for each ready-made playlist.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_templates() -> Vec<RuleTemplate> {
    smart_defaults().into_iter().map(|(builtin, rules)| RuleTemplate { builtin, rules_json: rules.to_json() }).collect()
}

/// A new draft: one rule waiting for a genre, a random order and 100 songs.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_new() -> RulesDraft {
    RulesDraft::from(&Draft::default())
}

/// The form of `rules_json`, rules as the server wrote them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_open(rules_json: String) -> Result<RulesDraft> {
    Ok(RulesDraft::from(&Draft::from_rules(&Rules::from_json(&rules_json)?)))
}

/// The rules `draft` saves, or the problem with the row that is wrong ([`CoreError::Smart`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_json(draft: RulesDraft) -> Result<String> {
    Ok(Draft::from(&draft).to_rules()?.to_json())
}

/// A blank rule at the end of the top-level group, or of the group at row `group`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_add_rule(draft: RulesDraft, group: Option<u32>) -> RulesDraft {
    edited(draft, |d| d.add_rule(group.map(|g| g as usize)))
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_add_group(draft: RulesDraft) -> RulesDraft {
    edited(draft, Draft::add_group)
}

/// Takes away row `at`, or rule `at` of the group at row `group`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_remove(draft: RulesDraft, group: Option<u32>, at: u32) -> RulesDraft {
    edited(draft, |d| d.remove(group.map(|g| g as usize), at as usize))
}

/// The rule at row `row`, or at `leaf` of the group at `row`, now looks at `field`, with its first operator.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_set_field(draft: RulesDraft, row: u32, leaf: Option<u32>, field: String) -> RulesDraft {
    edited(draft, |d| {
        if let Some(rule) = d.rule(row as usize, leaf.map(|l| l as usize)) {
            rule.set_field(field_of(&field, false));
        }
    })
}

/// The rule at row `row`, or at `leaf` of the group at `row`, now looks at a tag with no field of its own,
/// waiting for its name.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_set_tag(draft: RulesDraft, row: u32, leaf: Option<u32>) -> RulesDraft {
    edited(draft, |d| {
        if let Some(rule) = d.rule(row as usize, leaf.map(|l| l as usize)) {
            rule.set_field(Field::Tag(String::new()));
        }
    })
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_draft_set_op(draft: RulesDraft, row: u32, leaf: Option<u32>, op: String) -> RulesDraft {
    edited(draft, |d| {
        if let (Some(rule), Some(op)) = (d.rule(row as usize, leaf.map(|l| l as usize)), Op::from_name(&op)) {
            rule.set_op(op);
        }
    })
}

/// What `rule`'s row asks for.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_rule_shape(rule: DraftRule) -> DraftShape {
    let row = RuleRow::from(&rule);
    DraftShape { input: row.input(), range: row.is_range(), ops: row.field.ops().iter().map(|op| op.name().to_string()).collect() }
}

/// The fields a rule can look at, in the order the editor lists them. A tag the server adds has no entry:
/// the editor asks for its name ([`rules_draft_set_tag`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_fields() -> Vec<String> {
    FIELDS.iter().map(|f| f.name().to_string()).collect()
}

/// What the songs can be sorted by: every field a rule looks at but the playlist one, and `random`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_sort_fields() -> Vec<String> {
    FIELDS.iter().filter(|f| **f != Field::Playlist).map(|f| f.name().to_string()).chain(["random".to_string()]).collect()
}

/// A limit as typed: none for anything but a number above 0; a percent stops at 100.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_limit_typed(text: String, percent: bool) -> Option<DraftLimit> {
    Limit::typed(&text, percent).map(Into::into)
}

/// The number of a limit as the editor shows it; empty for none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn rules_limit_text(limit: Option<DraftLimit>) -> String {
    match limit {
        Some(DraftLimit::Count { count }) => count.to_string(),
        Some(DraftLimit::Percent { percent }) => percent.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn open(text: &str) -> RulesDraft {
        rules_draft_open(text.into()).unwrap()
    }

    fn saved(d: RulesDraft) -> Value {
        serde_json::from_str(&rules_draft_json(d).unwrap()).unwrap()
    }

    /// What Kotlin holds between calls changes nothing: every template, and rules with what the form
    /// keeps as it is, come back as they went in.
    #[test]
    fn rules_cross_the_ffi_and_come_back_unchanged() {
        let nested = r#"{"all":[{"sounds":{"title":"Song"}},{"any":[{"is":{"mytag":"x"}},{"all":[{"gt":{"rating":3}}]}]},{"is":{"playlist":"x"}}],"sort":"year,-random","offset":5,"limitPercent":10,"refreshDelay":"1d"}"#;
        for text in rules_templates().into_iter().map(|t| t.rules_json).chain([nested.to_string()]) {
            let wanted: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(saved(open(&text)), wanted, "{text}");
        }
    }

    #[test]
    fn a_tag_named_like_the_playlist_field_stays_a_tag() {
        let d = open(r#"{"all":[{"is":{"playlist":"x"}}]}"#);
        let DraftRow::Leaf { leaf: DraftLeaf::Rule { rule } } = &d.rows[0] else { panic!("{:?}", d.rows[0]) };
        assert_eq!((rule.field.as_str(), rule.tag), ("playlist", true));
    }

    #[test]
    fn edits_go_through_rust() {
        let mut d = rules_draft_new();
        d = rules_draft_set_field(d, 0, None, "year".into());
        d = rules_draft_set_op(d, 0, None, "inTheRange".into());
        let DraftRow::Leaf { leaf: DraftLeaf::Rule { rule } } = &mut d.rows[0] else { panic!("{:?}", d.rows[0]) };
        (rule.value, rule.upper) = ("1970".into(), "1979".into());
        d = rules_draft_add_group(d);
        d = rules_draft_set_tag(d, 1, Some(0));
        let DraftRow::Group { leaves, .. } = &mut d.rows[1] else { panic!("{:?}", d.rows[1]) };
        let DraftLeaf::Rule { rule } = &mut leaves[0] else { panic!("{:?}", leaves[0]) };
        assert!(rule.tag);
        (rule.field, rule.value) = ("MyTag".into(), "x".into());
        d.limit = rules_limit_typed("30".into(), true);
        assert_eq!(saved(d.clone()), json!({"all": [{"inTheRange": {"year": [1970, 1979]}}, {"any": [{"contains": {"mytag": "x"}}]}], "sort": "random", "limitPercent": 30}));
        let d = rules_draft_remove(d, Some(1), 0);
        assert_eq!(d.rows.len(), 1);
    }

    #[test]
    fn a_problem_comes_as_the_core_error() {
        let d = rules_draft_set_field(rules_draft_new(), 0, None, "year".into());
        let mut d = rules_draft_set_op(d, 0, None, "gt".into());
        let DraftRow::Leaf { leaf: DraftLeaf::Rule { rule } } = &mut d.rows[0] else { panic!("{:?}", d.rows[0]) };
        rule.value = "soon".into();
        match rules_draft_json(d) {
            Err(CoreError::Smart { path, problem }) => assert_eq!((path.as_str(), problem), ("all[0]", nori_model::SmartProblem::NotNumber)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_rules_shape_says_what_its_row_asks_for() {
        let rule = |field: &str, op: &str| DraftRule { field: field.into(), tag: false, op: op.into(), value: String::new(), upper: String::new() };
        let shape = |field, op| rules_rule_shape(rule(field, op));
        assert_eq!((shape("year", "inTheRange").input, shape("year", "inTheRange").range), (Input::Number, true));
        assert_eq!(shape("lastplayed", "inTheLast").input, Input::Days);
        assert_eq!(shape("playlist", "inPlaylist").ops, ["inPlaylist", "notInPlaylist"]);
        assert_eq!(shape("genre", "isMissing").input, Input::Flag);
        assert_eq!(rules_limit_text(rules_limit_typed("250".into(), true)), "100");
        assert_eq!(rules_limit_text(rules_limit_typed("x".into(), false)), "");
        let sorts = rules_sort_fields();
        assert!(sorts.contains(&"random".to_string()) && !sorts.contains(&"playlist".to_string()) && rules_fields().contains(&"playlist".to_string()));
    }
}
