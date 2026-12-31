//! Smart playlist forms support plain rules and sibling groups of plain rules.
//! Deeper trees can still play, but must never open as an editable partial draft.

use std::collections::HashMap;

use nori_model::{CoreError, Result, SmartProblem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{builtin, builtin_rules, definition, Field, Kind, FIELDS};

/// One condition as the form holds it: `value` is what was typed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartEditRule {
    pub field: String,
    pub op: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartEditGroup {
    pub all: bool,
    pub rules: Vec<SmartEditRule>,
}

/// A smart playlist as the editor holds it. `limit` 0 is no limit.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartEdit {
    pub id: String,
    pub name: String,
    pub all: bool,
    pub rules: Vec<SmartEditRule>,
    #[serde(default)]
    pub groups: Vec<SmartEditGroup>,
    #[serde(rename = "sort")]
    pub sort_field: String,
    pub descending: bool,
    pub limit: i32,
}

/// What the editor offers: the fields by type, what can be sorted by, and the operators of each field
/// in the order the form lists them (the first is what a new choice of field starts with).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartSchema {
    pub texts: Vec<String>,
    pub numbers: Vec<String>,
    pub dates: Vec<String>,
    pub flags: Vec<String>,
    /// The operators that take no value.
    pub flag_ops: Vec<String>,
    pub sorts: Vec<String>,
    /// Field name -> its operators. A field not in here is a flag.
    pub ops: HashMap<String, Vec<String>>,
}

const TEXT_OPS: [&str; 6] = ["contains", "is", "isNot", "notContains", "startsWith", "endsWith"];
const NUMBER_OPS: [&str; 5] = ["is", "isNot", "greater", "less", "between"];
const DATE_OPS: [&str; 4] = ["withinDays", "notWithinDays", "greater", "less"];
const FLAG_OPS: [&str; 2] = ["isTrue", "isFalse"];

fn field_kind(field: &str) -> Kind {
    Field::of_name(field).map_or(Kind::Flag, Field::kind)
}

fn operators(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Text => &TEXT_OPS,
        Kind::Num => &NUMBER_OPS,
        Kind::DateMs | Kind::DateIso => &DATE_OPS,
        Kind::Flag => &FLAG_OPS,
    }
}

/// What a person types between two numbers: "1970-1979", "1970, 1979", "1970 1979".
fn range_parts(value: &str) -> impl Iterator<Item = &str> {
    value.split([',', '-', ' ', '\t', '\n', '\u{0B}', '\u{0C}', '\r']).filter(|p| !p.trim().is_empty())
}

/// A number where one is typed, the text otherwise; the definition's parser says if that is wrong.
fn number_or_text(text: &str) -> Value {
    text.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::from(text))
}

fn value_of(r: &SmartEditRule) -> Value {
    if r.op == "between" {
        return Value::Array(range_parts(&r.value).map(number_or_text).collect());
    }
    // A number only where the field takes one: a title of "1999" stays text.
    match r.value.parse::<i64>() {
        Ok(n) if field_kind(&r.field) == Kind::Num || r.op.ends_with("Days") => Value::from(n),
        _ => Value::from(r.value.as_str()),
    }
}

fn takes_no_value(r: &SmartEditRule) -> bool {
    FLAG_OPS.contains(&r.op.as_str())
}

fn filled(r: &SmartEditRule) -> bool {
    takes_no_value(r) || !r.value.trim().is_empty()
}

/// The rules with nothing typed in are left out.
fn tests(rows: &[SmartEditRule]) -> impl Iterator<Item = Value> + '_ {
    rows.iter().filter(|r| filled(r)).map(|r| {
        let mut test = json!({ "field": r.field, "op": r.op });
        if !takes_no_value(r) {
            test["value"] = value_of(r);
        }
        test
    })
}

fn tree(edit: &SmartEdit) -> Value {
    let groups = edit.groups.iter().map(|g| json!({ "all": g.all, "rules": tests(&g.rules).collect::<Vec<_>>() }));
    let rules: Vec<Value> = tests(&edit.rules).chain(groups).collect();
    let mut tree = json!({ "match": { "all": edit.all, "rules": rules }, "sort": { "field": edit.sort_field, "descending": edit.descending, "seed": 1 } });
    if edit.limit > 0 {
        tree["limit"] = edit.limit.into();
    }
    tree
}

/// The definition to store, checked.
pub fn rules(edit: &SmartEdit) -> Result<Value> {
    // An empty All matches everything and an empty Any matches nothing.
    if let Some(at) = edit.groups.iter().position(|g| !g.rules.iter().any(filled)) {
        return Err(CoreError::Smart { path: format!("groups[{at}]"), problem: SmartProblem::NoValue });
    }
    let tree = tree(edit);
    definition(&tree)?;
    Ok(tree)
}

/// A value as text, the way the form shows it again: a string as it is, anything else as JSON.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// "true" / "false" as text count too; anything else is `fallback`.
fn flag_of(v: Option<&Value>, fallback: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => true,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => false,
        _ => fallback,
    }
}

/// A whole number of anything numeric (a fraction is cut off, a numeric text is read), else `fallback`.
fn int_of(v: Option<&Value>, fallback: i32) -> i32 {
    match v {
        Some(Value::Number(n)) => n.as_i64().map(|i| i as i32).or_else(|| n.as_f64().map(|f| f as i32)).unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().map(|f| f as i32).unwrap_or(fallback),
        _ => fallback,
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_default_rule() -> SmartEditRule {
    SmartEditRule { field: "genre".into(), op: "contains".into(), value: String::new() }
}

fn read_rule(r: &Value) -> Option<SmartEditRule> {
    let value = match r.get("value") {
        None => String::new(),
        Some(Value::Array(a)) => a.iter().map(text_of).collect::<Vec<_>>().join(" "),
        Some(v) => text_of(v),
    };
    let rule = SmartEditRule { field: text_of(r.get("field")?), op: text_of(r.get("op")?), value };
    // Empty comparisons would disappear on save.
    (r.get("rules").is_none() && filled(&rule)).then_some(rule)
}

/// The draft of a stored playlist; None if the form cannot show all of it.
pub fn read(id: String, name: String, tree: &Value) -> Option<SmartEdit> {
    let o = tree.as_object()?;
    let empty = Map::new();
    let m = match o.get("match") {
        None | Some(Value::Null) => &empty,
        Some(value) => value.as_object()?,
    };
    let mut rules = Vec::new();
    let mut groups = Vec::new();
    if let Some(list) = m.get("rules") {
        for r in list.as_array()? {
            if let Some(children) = r.get("rules") {
                let rules = children.as_array()?.iter().map(read_rule).collect::<Option<Vec<_>>>()?;
                if rules.is_empty() {
                    return None;
                }
                groups.push(SmartEditGroup { all: flag_of(r.get("all"), true), rules });
            } else {
                rules.push(read_rule(r)?);
            }
        }
    }
    // A grouped definition from outside the form may use features it cannot write back.
    if !groups.is_empty() {
        definition(tree).ok()?;
        if o.get("limitMs").and_then(Value::as_u64).is_some_and(|ms| ms > 0) {
            return None;
        }
    }
    if rules.is_empty() && groups.is_empty() {
        rules.push(smart_default_rule());
    }
    let s = o.get("sort").and_then(Value::as_object);
    Some(SmartEdit {
        id,
        name,
        all: flag_of(m.get("all"), true),
        rules,
        groups,
        sort_field: s.and_then(|s| s.get("field")).map_or_else(|| "random".into(), text_of),
        descending: s.is_some_and(|s| flag_of(s.get("descending"), false)),
        limit: int_of(o.get("limit"), 0),
    })
}

/// A new, empty draft: one rule waiting for a genre, a random order and 100 songs.
pub(crate) fn smart_edit_new() -> SmartEdit {
    SmartEdit { id: String::new(), name: String::new(), all: true, rules: vec![smart_default_rule()], groups: Vec::new(), sort_field: "random".into(), descending: false, limit: 100 }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_edit_schema() -> SmartSchema {
    let (mut texts, mut numbers, mut dates, mut flags) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut ops = HashMap::with_capacity(FIELDS.len());
    for field in FIELDS {
        let (name, kind, _) = field.def();
        let fields = match kind {
            Kind::Text => &mut texts,
            Kind::Num => &mut numbers,
            Kind::DateMs | Kind::DateIso => &mut dates,
            Kind::Flag => &mut flags,
        };
        fields.push(name.to_owned());
        ops.insert(name.to_owned(), operators(kind).iter().copied().map(String::from).collect());
    }
    let sorts = std::iter::once("random".to_string()).chain(texts.iter().chain(&numbers).chain(&dates).cloned()).collect();
    SmartSchema { texts, numbers, dates, flags, flag_ops: FLAG_OPS.into_iter().map(String::from).collect(), sorts, ops }
}

/// New playlists and copies of built-ins have no saved ID yet.
pub fn starting_edit(id: &str) -> Option<SmartEdit> {
    if id.is_empty() {
        return Some(smart_edit_new());
    }
    read(String::new(), String::new(), &builtin_rules(builtin(id)?))
}

/// Rule `at` now compares `field`: its operator goes back to that field's first, since the old one may
/// not apply.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_edit_field(mut rules: Vec<SmartEditRule>, at: u32, field: String) -> Vec<SmartEditRule> {
    if let Some(r) = rules.get_mut(at as usize) {
        r.op = operators(field_kind(&field))[0].into();
        r.field = field;
    }
    rules
}

/// The operators rule `field` offers.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_edit_ops(field: String) -> Vec<String> {
    operators(field_kind(&field)).iter().copied().map(String::from).collect()
}

/// Every field, in the order the editor lists them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_edit_fields() -> Vec<String> {
    FIELDS.into_iter().map(|f| f.name().to_owned()).collect()
}

/// New groups offer an alternative inside Match all, and the reverse inside Match any.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_edit_group(parent_all: bool) -> SmartEditGroup {
    SmartEditGroup { all: !parent_all, rules: vec![smart_default_rule()] }
}

/// What a rule's value is, for the field's hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SmartValue {
    /// One value to compare against.
    One,
    /// Two, the low end first.
    Range,
    /// A number of days.
    Days,
}

/// What a rule with operator `op` takes; None when it takes no value, and there is no field.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_value_kind(op: String) -> Option<SmartValue> {
    if FLAG_OPS.contains(&op.as_str()) {
        None
    } else if op == "between" {
        Some(SmartValue::Range)
    } else if op.ends_with("Days") {
        Some(SmartValue::Days)
    } else {
        Some(SmartValue::One)
    }
}

/// The limit as typed: a number, or none (0) for anything else.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_limit_typed(text: String) -> i32 {
    text.parse().unwrap_or(0)
}

/// The limit as the field shows it: empty for none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn smart_limit_text(limit: i32) -> String {
    if limit > 0 { limit.to_string() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(field: &str, op: &str, value: &str) -> SmartEditRule {
        SmartEditRule { field: field.into(), op: op.into(), value: value.into() }
    }

    #[test]
    fn the_forms_own_rules() {
        let new = starting_edit("").unwrap();
        let year = smart_edit_field(new.rules, 0, "year".into());
        assert_eq!((year[0].field.as_str(), year[0].op.as_str()), ("year", "is"));
        assert_eq!(smart_edit_group(true).rules, vec![rule("genre", "contains", "")]);
        assert!(smart_edit_group(false).all);
        let kinds = ["isTrue", "between", "withinDays", "is"].map(|op| smart_value_kind(op.into()));
        assert_eq!(kinds, [None, Some(SmartValue::Range), Some(SmartValue::Days), Some(SmartValue::One)]);
        assert_eq!((smart_limit_typed("25".into()), smart_limit_typed("x".into())), (25, 0));
        assert_eq!((smart_limit_text(0), smart_limit_text(7)), (String::new(), "7".to_string()));
    }

    fn edit(rules: Vec<SmartEditRule>) -> SmartEdit {
        SmartEdit { rules, ..smart_edit_new() }
    }

    #[test]
    fn form_round_trip() {
        let e = edit(vec![
            rule("genre", "contains", "Rock"),
            rule("year", "between", "1970 - 1979"),
            rule("title", "is", "1999"),
            rule("year", "greater", "1990"),
            rule("added", "withinDays", "30"),
            rule("starred", "isTrue", "ignored"),
            rule("artist", "is", "  "),
            rule("year", "between", "1970,abc"),
        ]);
        assert_eq!(
            tree(&e),
            json!({"match":{"all":true,"rules":[{"field":"genre","op":"contains","value":"Rock"},{"field":"year","op":"between","value":[1970,1979]},{"field":"title","op":"is","value":"1999"},{"field":"year","op":"greater","value":1990},{"field":"added","op":"withinDays","value":30},{"field":"starred","op":"isTrue"},{"field":"year","op":"between","value":[1970,"abc"]}]},"sort":{"field":"random","descending":false,"seed":1},"limit":100})
        );
        let none = SmartEdit { limit: 0, all: false, sort_field: "year".into(), descending: true, ..edit(vec![]) };
        assert_eq!(tree(&none), json!({"match":{"all":false,"rules":[]},"sort":{"field":"year","descending":true,"seed":1}}));

        // Reads back what it wrote.
        let e = SmartEdit { id: "sp-1".into(), name: "Old".into(), ..edit(vec![rule("genre", "is", "Jazz"), rule("year", "between", "1970 1979"), rule("starred", "isFalse", "")]) };
        assert_eq!(read(e.id.clone(), e.name.clone(), &tree(&e)), Some(e));
        let form = |tree| read(String::new(), String::new(), &tree);
        assert!(form(json!({"match":{"rules":[{"all":false,"rules":[]}]}})).is_none());
        assert!(form(Value::Null).is_none());
        assert!(form(json!({"match":{"rules":[{"op":"is"}]}})).is_none());
        let bare = form(json!({})).unwrap();
        assert_eq!(bare, SmartEdit { limit: 0, ..smart_edit_new() });
        let loose = form(json!({"match":{"all":"false"},"sort":{"field":"year","descending":true},"limit":"50.7"})).unwrap();
        assert!(!loose.all && loose.descending);
        assert_eq!((loose.sort_field.as_str(), loose.limit), ("year", 50));

        // Builtins read into form, as a copy to save as the user's own.
        for p in super::super::smart_defaults() {
            let e = starting_edit(&p.id).unwrap();
            assert!(e.id.is_empty() && !e.rules.is_empty(), "{}", p.id);
        }
        assert!(starting_edit("sp-1").is_none());
    }

    #[test]
    fn sibling_groups_survive_editing_and_invalid_groups_cannot_be_saved() {
        let problem = |e: &SmartEdit| match rules(e) {
            Err(CoreError::Smart { problem, .. }) => Some(problem),
            _ => None,
        };
        let form = |tree: &Value| read(String::new(), String::new(), tree);
        let mut e = edit(vec![]);
        e.all = false;
        e.groups = vec![smart_edit_group(false), smart_edit_group(false)];
        assert_eq!(problem(&e), Some(SmartProblem::NoValue));
        e.groups[0].rules = vec![rule("genre", "is", "Rock"), rule("year", "between", "1970 1979")];
        e.groups[1].rules = vec![rule("starred", "isTrue", "")];
        let mut saved = rules(&e).unwrap();
        assert_eq!(form(&saved), Some(e.clone()));
        saved["limitMs"] = 60000.into();
        assert!(form(&saved).is_none());
        e.groups[0].rules[1].value = "1970 nope".into();
        assert_eq!(problem(&e), Some(SmartProblem::NotNumber));
        let deep = json!({"match":{"rules":[{"rules":[{"rules":[{"field":"starred","op":"isTrue"}]}]}]}});
        assert!(form(&deep).is_none());
    }

    #[test]
    fn schema_is_the_editor_tables() {
        let s = smart_edit_schema();
        assert_eq!(s.texts, ["title", "album", "artist", "genre", "suffix"]);
        assert_eq!(
            s.numbers,
            ["year", "duration", "track", "discNumber", "bitRate", "sampleRate", "bitDepth", "size", "userRating", "playCount", "skipCount", "serverPlayCount"]
        );
        assert_eq!(s.dates, ["lastPlayed", "added"]);
        assert_eq!(s.flags, ["starred", "isDownloaded", "excludedFromMixes"]);
        assert_eq!(s.sorts.len(), 1 + 5 + 12 + 2);
        assert_eq!(s.sorts[0], "random");
        assert_eq!(s.ops["genre"][0], "contains");
        assert_eq!(s.ops["added"], DATE_OPS);
        assert_eq!(s.ops["starred"], FLAG_OPS);
        assert!(smart_edit_fields().iter().eq(s.texts.iter().chain(&s.numbers).chain(&s.dates).chain(&s.flags)));
        for (field, ops) in s.ops {
            assert_eq!(smart_edit_ops(field.clone()), ops);
            assert_eq!(smart_edit_field(smart_edit_new().rules, 0, field)[0].op, ops[0]);
        }
        assert_eq!(smart_edit_ops("unknown".into()), FLAG_OPS);
    }
}
