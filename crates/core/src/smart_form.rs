//! A Navidrome smart playlist's editor for the clients written in Rust (the desktop and the terminal): the
//! form as they hold it, its lines, each change, and the save. They draw the lines and word them; every
//! rule of what a line takes and when a form saves is here. Android holds the same [`Draft`] through the
//! FFI.

use nori_library::smart::rules::draft::{Draft, Input, Leaf, Row};
use nori_library::smart::rules::{smart_defaults, Field, Limit, Op, Rules, SortBy, SortKey, FIELDS};
use crate::client::Client;
use crate::model::{Smart, SmartBuiltin};
use crate::providers::{SmartChange, SmartRecord};
use crate::transport::NetError;
use crate::CoreError;

/// Which text of a rule is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// What the rule compares with; a range's lower end.
    Value,
    /// A range's upper end.
    Upper,
    /// The name of a tag the server adds.
    Tag,
}

/// One rule of the form, and what it asks for now.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleLine {
    /// Its row, and its place in that row's group; none for a rule of the top-level group.
    pub row: usize,
    pub leaf: Option<usize>,
    pub field: Field,
    pub op: Op,
    /// The operators its field takes.
    pub ops: Vec<Op>,
    pub input: Input,
    /// Both ends of a range are asked for.
    pub range: bool,
    pub value: String,
    pub upper: String,
}

/// A line of the form's rules.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// Whether every rule of the top-level group (or of the group at row `group`) must match, or any one.
    Match { group: Option<usize>, all: bool },
    Rule(RuleLine),
    /// A rule the form can't show unchanged, as the server has it; it can only be removed.
    Kept { row: usize, leaf: Option<usize>, json: String },
    AddRule { group: Option<usize> },
    AddGroup,
}

/// Why the rules show and don't edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The account's own, which the profile has no password to change.
    NeedsPassword,
    /// Another account's, kept by its owner and admins.
    ReadOnly,
}

/// Why a save did not happen.
#[derive(Debug)]
pub enum SaveError {
    /// A rule the server would not take, found before asking it.
    Rules(CoreError),
    Net(NetError),
}

/// What the form opened with, to tell what changed.
#[derive(Debug, Clone, PartialEq)]
struct Opened {
    name: String,
    public: bool,
    draft: Draft,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SmartForm {
    id: Option<String>,
    editable: bool,
    note: Option<Note>,
    owner: String,
    opened: Opened,
    pub name: String,
    pub public: bool,
    draft: Draft,
    /// The limit as typed, which may read as none.
    limit: String,
    percent: bool,
}

impl SmartForm {
    /// A new playlist's form: one rule waiting for a genre, a random order and 100 songs.
    pub fn new() -> SmartForm {
        SmartForm::with(None, true, None, String::new(), String::new(), false, Draft::default())
    }

    /// The form of `record`, read by an account that `edits_rules` (signed in with a password, not a key).
    pub fn of(record: &SmartRecord, edits_rules: bool) -> Result<SmartForm, CoreError> {
        let draft = Draft::from_rules(&Rules::from_json(&record.rules_json)?);
        let Smart { editable, .. } = record.smart;
        let note = match (editable, edits_rules) {
            (true, true) => None,
            (true, false) => Some(Note::NeedsPassword),
            (false, _) => Some(Note::ReadOnly),
        };
        Ok(SmartForm::with(Some(record.id.clone()), note.is_none(), note, record.owner.clone(), record.name.clone(), record.public, draft))
    }

    fn with(id: Option<String>, editable: bool, note: Option<Note>, owner: String, name: String, public: bool, draft: Draft) -> SmartForm {
        let (limit, percent) = limit_text(draft.limit);
        SmartForm { id, editable, note, owner, opened: Opened { name: name.clone(), public, draft: draft.clone() }, name, public, draft, limit, percent }
    }

    /// The playlist's id; none for a new one.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn editable(&self) -> bool {
        self.editable
    }

    /// Why the rules don't edit, when they don't.
    pub fn note(&self) -> Option<Note> {
        self.note
    }

    /// Who made it, for a playlist read only.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Whether anything was changed since the form opened.
    pub fn changed(&self) -> bool {
        self.name != self.opened.name || self.public != self.opened.public || self.draft != self.opened.draft
    }

    /// The top-level group's match, and the lines of every row.
    pub fn lines(&self) -> Vec<Line> {
        let mut lines = vec![Line::Match { group: None, all: self.draft.all }];
        for (row, r) in self.draft.rows.iter().enumerate() {
            match r {
                Row::Leaf(leaf) => lines.push(line_of(row, None, leaf)),
                Row::Group { all, leaves } => {
                    lines.push(Line::Match { group: Some(row), all: *all });
                    lines.extend(leaves.iter().enumerate().map(|(at, leaf)| line_of(row, Some(at), leaf)));
                    if self.editable {
                        lines.push(Line::AddRule { group: Some(row) });
                    }
                }
            }
        }
        if self.editable {
            lines.extend([Line::AddRule { group: None }, Line::AddGroup]);
        }
        lines
    }

    pub fn set_match(&mut self, group: Option<usize>, all: bool) {
        match group {
            None => self.draft.all = all,
            Some(at) => {
                if let Some(Row::Group { all: was, .. }) = self.draft.rows.get_mut(at) {
                    *was = all;
                }
            }
        }
    }

    /// The rule now looks at `field` (a tag with no field of its own as `Field::Tag` of no name).
    pub fn set_field(&mut self, row: usize, leaf: Option<usize>, field: Field) {
        if let Some(rule) = self.draft.rule(row, leaf) {
            rule.set_field(field);
        }
    }

    pub fn set_op(&mut self, row: usize, leaf: Option<usize>, op: Op) {
        if let Some(rule) = self.draft.rule(row, leaf) {
            rule.set_op(op);
        }
    }

    pub fn set_text(&mut self, row: usize, leaf: Option<usize>, which: Typed, text: String) {
        let Some(rule) = self.draft.rule(row, leaf) else { return };
        match which {
            Typed::Value => rule.value = text,
            Typed::Upper => rule.upper = text,
            Typed::Tag => rule.field = Field::Tag(text),
        }
    }

    pub fn add_rule(&mut self, group: Option<usize>) {
        self.draft.add_rule(group);
    }

    pub fn add_group(&mut self) {
        self.draft.add_group();
    }

    /// Takes away row `at`, or rule `at` of the group at row `group`.
    pub fn remove(&mut self, group: Option<usize>, at: usize) {
        self.draft.remove(group, at);
    }

    /// The sort keys, each with its own direction.
    pub fn sort(&self) -> &[SortKey] {
        &self.draft.sort
    }

    pub fn add_sort(&mut self) {
        self.draft.sort.push(SortKey { by: SortBy::Field(Field::Title), descending: false });
    }

    pub fn remove_sort(&mut self, at: usize) {
        if at < self.draft.sort.len() {
            self.draft.sort.remove(at);
        }
    }

    pub fn set_sort(&mut self, at: usize, by: SortBy) {
        if let Some(key) = self.draft.sort.get_mut(at) {
            key.by = by;
        }
    }

    pub fn flip_sort(&mut self, at: usize) {
        if let Some(key) = self.draft.sort.get_mut(at) {
            key.descending = !key.descending;
        }
    }

    /// What a rule can look at: every field with a name of its own. A tag the server adds is asked by name.
    pub fn fields() -> &'static [Field] {
        FIELDS
    }

    /// What the songs can be sorted by: every field but the playlist one, and random.
    pub fn sorts() -> Vec<SortBy> {
        FIELDS.iter().filter(|f| **f != Field::Playlist).cloned().map(SortBy::Field).chain([SortBy::Random]).collect()
    }

    /// The limit as typed and whether it counts a percent of the matches.
    pub fn limit(&self) -> (&str, bool) {
        (&self.limit, self.percent)
    }

    pub fn set_limit(&mut self, text: String, percent: bool) {
        self.draft.limit = Limit::typed(&text, percent);
        (self.limit, self.percent) = (text, percent);
    }

    /// The refresh delay as typed; empty is none.
    pub fn refresh(&self) -> &str {
        &self.draft.refresh
    }

    pub fn set_refresh(&mut self, text: String) {
        self.draft.refresh = text;
    }

    /// The ready-made playlists a new one can start from.
    pub fn templates() -> Vec<SmartBuiltin> {
        smart_defaults().into_iter().map(|(b, _)| b).collect()
    }

    /// The rules of template `at` ([`SmartForm::templates`]); the name is `name` while none was typed.
    pub fn use_template(&mut self, at: usize, name: &str) {
        let Some((_, rules)) = smart_defaults().into_iter().nth(at) else { return };
        self.draft = Draft::from_rules(&rules);
        (self.limit, self.percent) = limit_text(self.draft.limit);
        if self.name.trim().is_empty() {
            self.name = name.to_string();
        }
    }

    /// The rules the form saves, or the problem with the rule that is wrong.
    pub fn rules_json(&self) -> Result<String, CoreError> {
        Ok(self.draft.to_rules()?.to_json())
    }

    /// What of a playlist that exists changed, nothing where nothing did. `name` is what is saved when the
    /// form's is blank.
    fn change(&self, fallback_name: &str) -> Result<SmartChange, CoreError> {
        let name = self.saved_name(fallback_name);
        Ok(SmartChange {
            name: Some(name).filter(|n| *n != self.opened.name),
            comment: None,
            public: Some(self.public).filter(|p| *p != self.opened.public),
            rules_json: if self.draft != self.opened.draft { Some(self.rules_json()?) } else { None },
        })
    }

    fn saved_name(&self, fallback: &str) -> String {
        Some(self.name.trim()).filter(|n| !n.is_empty()).unwrap_or(fallback).to_string()
    }

    /// Saves the form: a new playlist, or what changed of the one opened. Returns the playlist's id. A blank
    /// name is saved as `fallback_name`.
    pub async fn save(&self, client: &Client, fallback_name: &str) -> Result<String, SaveError> {
        match &self.id {
            None => {
                let rules = self.rules_json().map_err(SaveError::Rules)?;
                client.smart_create(self.saved_name(fallback_name), String::new(), self.public, rules).await.map_err(SaveError::Net)
            }
            Some(id) => {
                let change = self.change(fallback_name).map_err(SaveError::Rules)?;
                client.smart_update(id.clone(), change).await.map_err(SaveError::Net)?;
                Ok(id.clone())
            }
        }
    }

    /// Deletes the playlist opened.
    pub async fn delete(&self, client: &Client) -> Result<(), NetError> {
        match &self.id {
            Some(id) => client.smart_delete(id.clone()).await,
            None => Ok(()),
        }
    }
}

impl Default for SmartForm {
    fn default() -> SmartForm {
        SmartForm::new()
    }
}

fn limit_text(limit: Option<Limit>) -> (String, bool) {
    match limit {
        Some(Limit::Count(n)) => (n.to_string(), false),
        Some(Limit::Percent(n)) => (n.to_string(), true),
        None => (String::new(), false),
    }
}

fn line_of(row: usize, leaf_at: Option<usize>, leaf: &Leaf) -> Line {
    match leaf {
        Leaf::Rule(r) => Line::Rule(RuleLine {
            row,
            leaf: leaf_at,
            field: r.field.clone(),
            op: r.op,
            ops: r.field.ops(),
            input: r.input(),
            range: r.is_range(),
            value: r.value.clone(),
            upper: r.upper.clone(),
        }),
        Leaf::Kept(v) => Line::Kept { row, leaf: leaf_at, json: v.to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(rules: &str, mine: bool) -> SmartRecord {
        SmartRecord {
            id: "p1".into(),
            name: "Loud".into(),
            comment: String::new(),
            public: false,
            owner: "ann".into(),
            rules_json: rules.into(),
            smart: Smart { editable: mine, unread: false },
        }
    }

    const RULES: &str = r#"{"all":[{"gt":{"rating":3}},{"any":[{"is":{"genre":"Rock"}},{"contains":{"title":"x"}}]}],"sort":"-rating","limit":50}"#;

    #[test]
    fn a_new_form_waits_for_a_genre() {
        let lines = SmartForm::new().lines();
        let Line::Rule(rule) = &lines[1] else { panic!("{lines:?}") };
        assert_eq!((rule.field.clone(), rule.input), (Field::Genre, Input::Text));
        assert_eq!(lines[0], Line::Match { group: None, all: true });
        assert_eq!(lines[2..], [Line::AddRule { group: None }, Line::AddGroup]);
    }

    #[test]
    fn rules_open_as_lines_and_save_as_they_were() {
        let form = SmartForm::of(&record(RULES, true), true).unwrap();
        let lines = form.lines();
        assert_eq!(
            lines.iter().map(|l| match l {
                Line::Match { group, .. } => format!("match {group:?}"),
                Line::Rule(r) => format!("rule {} {:?}", r.field.name(), r.leaf),
                Line::Kept { .. } => "kept".into(),
                Line::AddRule { group } => format!("add {group:?}"),
                Line::AddGroup => "group".into(),
            }).collect::<Vec<_>>(),
            ["match None", "rule rating None", "match Some(1)", "rule genre Some(0)", "rule title Some(1)", "add Some(1)", "add None", "group"],
        );
        let saved: serde_json::Value = serde_json::from_str(&form.rules_json().unwrap()).unwrap();
        assert_eq!(saved, serde_json::from_str::<serde_json::Value>(RULES).unwrap());
        assert_eq!(form.limit(), ("50", false));
        assert!(!form.changed());
    }

    #[test]
    fn a_form_not_editable_says_why_and_offers_no_additions() {
        let mine = SmartForm::of(&record(RULES, true), false).unwrap();
        let theirs = SmartForm::of(&record(RULES, false), true).unwrap();
        assert_eq!((mine.note(), mine.editable()), (Some(Note::NeedsPassword), false));
        assert_eq!((theirs.note(), theirs.editable()), (Some(Note::ReadOnly), false));
        assert!(mine.lines().iter().chain(&theirs.lines()).all(|l| !matches!(l, Line::AddRule { .. } | Line::AddGroup)));
    }

    #[test]
    fn a_change_sends_only_what_changed() {
        let mut form = SmartForm::of(&record(RULES, true), true).unwrap();
        assert_eq!(form.change("x").unwrap(), SmartChange::default());
        form.public = true;
        form.name = "  ".into();
        assert_eq!(form.change("Smart playlist").unwrap(), SmartChange { name: Some("Smart playlist".into()), public: Some(true), ..Default::default() });
        form.name = "Loud".into();
        form.set_text(0, None, Typed::Value, "4".into());
        let change = form.change("x").unwrap();
        assert_eq!((change.name, change.public), (None, Some(true)));
        assert!(change.rules_json.unwrap().contains(r#"{"gt":{"rating":4}}"#));
    }

    #[test]
    fn editing_follows_what_the_field_takes() {
        let mut form = SmartForm::new();
        form.set_field(0, None, Field::LastPlayed);
        let Line::Rule(rule) = &form.lines()[1] else { panic!() };
        assert_eq!((rule.op, rule.input), (Op::InTheLast, Input::Days));
        form.set_text(0, None, Typed::Value, "30".into());
        form.set_op(0, None, Op::Before);
        let Line::Rule(rule) = &form.lines()[1] else { panic!() };
        // What was typed goes when the row asks for another kind of value.
        assert_eq!((rule.input, rule.value.as_str()), (Input::Date, ""));
        assert!(form.changed());
        form.add_group();
        form.set_match(Some(1), false);
        assert!(form.lines().contains(&Line::Match { group: Some(1), all: false }));
    }

    #[test]
    fn a_blank_form_is_a_problem_before_the_server_is_asked() {
        let mut form = SmartForm::new();
        assert!(matches!(form.rules_json(), Err(CoreError::Smart { .. })));
        form.set_text(0, None, Typed::Value, "Rock".into());
        assert!(form.rules_json().is_ok());
        form.set_refresh("soon".into());
        assert!(matches!(form.rules_json(), Err(CoreError::Smart { .. })));
    }

    #[test]
    fn a_template_fills_the_rules_and_names_the_playlist_once() {
        let mut form = SmartForm::new();
        form.use_template(0, "Most played");
        form.use_template(1, "Recently played");
        assert_eq!(form.name, "Most played");
        assert_eq!(form.limit(), ("100", false));
        form.set_limit("20".into(), true);
        assert_eq!(form.limit(), ("20", true));
        form.set_limit("0".into(), false);
        assert!(form.draft.limit.is_none());
    }

    #[test]
    fn sorting_never_offers_the_playlist_field() {
        let sorts = SmartForm::sorts();
        assert!(!sorts.contains(&SortBy::Field(Field::Playlist)));
        assert_eq!(sorts.last(), Some(&SortBy::Random));
        let mut form = SmartForm::new();
        form.add_sort();
        form.flip_sort(1);
        form.set_sort(1, SortBy::Field(Field::Year));
        assert_eq!(form.sort()[1], SortKey { by: SortBy::Field(Field::Year), descending: true });
        form.remove_sort(0);
        assert_eq!(form.sort().len(), 1);
    }
}
