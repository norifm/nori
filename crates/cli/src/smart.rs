//! The smart playlist editor of the terminal: a core `SmartForm` as the rows of a popup, with a list or a
//! text box over it while one is picked from or typed in. The rules (what a row takes, when a form saves)
//! are the core's; this words and draws them.

use nori_core::smart::rules::draft::Input;
use nori_core::smart::rules::{Field, Op, SortBy};
use nori_core::smart_form::{Line, Note, SmartForm, Typed};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::Sel;
use crate::i18n_gen::tr;
use crate::text;

/// What the editor asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Stay,
    Close,
    Save,
    Delete,
}

/// What a row of the editor is, and so what pressing it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// Words only: a note, a heading, a fact.
    Info,
    Name,
    Public,
    Start,
    Match(Option<usize>),
    Field { row: usize, leaf: Option<usize> },
    Op { row: usize, leaf: Option<usize> },
    Value { row: usize, leaf: Option<usize>, which: Typed },
    Flag { row: usize, leaf: Option<usize> },
    Playlist { row: usize, leaf: Option<usize> },
    Kept { row: usize, leaf: Option<usize> },
    AddRule(Option<usize>),
    AddGroup,
    Sort(usize),
    Descending(usize),
    AddSort,
    Limit,
    Percent,
    Refresh,
    Delete,
}

/// A row as drawn: what it is, its words, its value at the end, and whether it is quiet.
pub struct Shown {
    pub row: Row,
    pub label: String,
    pub value: String,
    pub quiet: bool,
    pub indent: usize,
}

/// What the list over the editor picks.
#[derive(Clone, Copy)]
enum Picks {
    Field { row: usize, leaf: Option<usize> },
    Op { row: usize, leaf: Option<usize> },
    Playlist { row: usize, leaf: Option<usize> },
    Sort(usize),
    Template,
}

enum Choice {
    Field(Field),
    Op(Op),
    Playlist(String),
    Sort(SortBy),
    Template(usize),
}

/// What typed text is for.
#[derive(Clone, Copy)]
enum Writes {
    Name,
    Rule { row: usize, leaf: Option<usize>, which: Typed },
    Limit,
    Refresh,
}

enum Sub {
    Pick { title: String, options: Vec<String>, sel: Sel, picks: Picks, choices: Vec<Choice> },
    Text { title: String, text: String, writes: Writes },
}

/// A question the editor asks before it goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Discard,
    Delete,
}

pub struct Editor {
    pub form: SmartForm,
    pub sel: Sel,
    sub: Option<Sub>,
    pub ask: Option<Ask>,
    /// Why the last save did not happen.
    pub error: Option<String>,
    /// A save or delete is on its way.
    pub busy: bool,
    /// The account's playlists a rule can ask about: id and name.
    playlists: Vec<(String, String)>,
}

impl Editor {
    pub fn new(form: SmartForm, playlists: Vec<(String, String)>) -> Editor {
        Editor { form, sel: Sel::default(), sub: None, ask: None, error: None, busy: false, playlists }
    }

    /// The list picked from, over the rows: its title, its options and where the cursor is.
    pub fn picking(&mut self) -> Option<(&str, &[String], &mut Sel)> {
        match &mut self.sub {
            Some(Sub::Pick { title, options, sel, .. }) => Some((title, options, sel)),
            _ => None,
        }
    }

    /// The text box over the rows: what it is for, and what is typed.
    pub fn text_box(&self) -> Option<(&str, &str)> {
        match &self.sub {
            Some(Sub::Text { title, text, .. }) => Some((title, text)),
            _ => None,
        }
    }

    /// The editor's title.
    pub fn title(&self) -> &'static str {
        if self.form.id().is_none() { tr("New smart playlist") } else { tr("Smart playlist") }
    }

    /// Every row, in order.
    pub fn rows(&self) -> Vec<Shown> {
        let form = &self.form;
        let editable = form.editable();
        let mut out = Vec::new();
        macro_rules! add {
            ($row:expr, $label:expr, $value:expr, $indent:expr) => {
                out.push(Shown { row: $row, label: $label, value: $value, quiet: false, indent: $indent })
            };
        }
        match form.note() {
            Some(Note::NeedsPassword) => out.push(Shown { row: Row::Info, label: tr("Smart playlists need a password sign-in").into(), value: String::new(), quiet: true, indent: 0 }),
            Some(Note::ReadOnly) => out.push(Shown { row: Row::Info, label: tr("Only its owner or an admin can change these rules").into(), value: String::new(), quiet: true, indent: 0 }),
            None => {}
        }
        add!(Row::Name, tr("Name").into(), form.name.clone(), 0);
        if editable {
            add!(Row::Public, tr("Public").into(), text::smart_flag(form.public).into(), 0);
            if form.id().is_none() {
                add!(Row::Start, tr("Start from").into(), String::new(), 0);
            }
        } else if !form.owner().is_empty() {
            add!(Row::Info, tr("Owner").into(), form.owner().into(), 0);
        }
        add!(Row::Info, tr("Rules").into(), String::new(), 0);
        for line in form.lines() {
            match line {
                Line::Match { group, all } => {
                    let label = if all { tr("Match all") } else { tr("Match any") };
                    add!(if editable { Row::Match(group) } else { Row::Info }, label.into(), String::new(), usize::from(group.is_some()));
                }
                Line::Rule(r) => {
                    let indent = if r.leaf.is_some() { 2 } else { 1 };
                    let (row, leaf) = (r.row, r.leaf);
                    let tagged = matches!(r.field, Field::Tag(_));
                    add!(Row::Field { row, leaf }, if tagged { tr("Other tag").into() } else { text::smart_field(&r.field) }, String::new(), indent);
                    if tagged {
                        let name = if let Field::Tag(name) = &r.field { name.clone() } else { String::new() };
                        add!(Row::Value { row, leaf, which: Typed::Tag }, tr("Tag name").into(), name, indent + 1);
                    }
                    add!(Row::Op { row, leaf }, text::smart_op(r.op).into(), String::new(), indent + 1);
                    match (r.input, r.range) {
                        (Input::Flag, _) => add!(Row::Flag { row, leaf }, text::smart_flag(r.value == "true").into(), String::new(), indent + 1),
                        (Input::Playlist, _) => {
                            let name = self.playlists.iter().find(|(id, _)| *id == r.value).map(|(_, n)| n.clone()).unwrap_or_else(|| r.value.clone());
                            add!(Row::Playlist { row, leaf }, if r.value.is_empty() { tr("Choose a playlist").into() } else { name }, String::new(), indent + 1);
                        }
                        (input, true) => {
                            add!(Row::Value { row, leaf, which: Typed::Value }, tr("From").into(), shown_value(&r.value, input), indent + 1);
                            add!(Row::Value { row, leaf, which: Typed::Upper }, tr("To").into(), shown_value(&r.upper, input), indent + 1);
                        }
                        (input, false) => add!(Row::Value { row, leaf, which: Typed::Value }, shown_value(&r.value, input), String::new(), indent + 1),
                    }
                }
                Line::Kept { row, leaf, json } => out.push(Shown { row: Row::Kept { row, leaf }, label: json, value: String::new(), quiet: true, indent: if leaf.is_some() { 2 } else { 1 } }),
                Line::AddRule { group } => add!(Row::AddRule(group), tr("Add rule").into(), String::new(), usize::from(group.is_some()) + 1),
                Line::AddGroup => add!(Row::AddGroup, tr("Add group").into(), String::new(), 1),
            }
        }
        add!(Row::Info, tr("Order").into(), String::new(), 0);
        for (i, key) in form.sort().iter().enumerate() {
            add!(Row::Sort(i), tr("Sort by").into(), text::smart_sort(&key.by), 1);
            add!(Row::Descending(i), tr("Descending").into(), text::smart_flag(key.descending).into(), 2);
        }
        if editable {
            add!(Row::AddSort, tr("Add sort").into(), String::new(), 1);
        }
        let (limit, percent) = form.limit();
        add!(Row::Limit, tr("Limit").into(), if limit.is_empty() { tr("No limit").into() } else { limit.into() }, 1);
        if editable {
            add!(Row::Percent, tr("Percent").into(), text::smart_flag(percent).into(), 2);
        }
        if editable || !form.refresh().is_empty() {
            add!(Row::Refresh, tr("Refresh delay").into(), form.refresh().into(), 1);
        }
        if editable && form.id().is_some() {
            add!(Row::Delete, tr("Delete").into(), String::new(), 0);
        }
        out
    }

    /// The keys of the editor, or of what is over it.
    pub fn key(&mut self, k: KeyEvent) -> Out {
        if self.busy {
            return Out::Stay;
        }
        if let Some(ask) = self.ask {
            return match k.code {
                KeyCode::Enter if ask == Ask::Discard => Out::Close,
                KeyCode::Enter => {
                    self.ask = None;
                    self.busy = true;
                    Out::Delete
                }
                KeyCode::Esc => {
                    self.ask = None;
                    Out::Stay
                }
                _ => Out::Stay,
            };
        }
        if self.sub.is_some() {
            self.sub_key(k);
            return Out::Stay;
        }
        let rows = self.rows();
        let at = self.sel.at.min(rows.len().saturating_sub(1));
        let editable = self.form.editable();
        match k.code {
            KeyCode::Down | KeyCode::Char('j') => self.sel.by(1, rows.len()),
            KeyCode::Up | KeyCode::Char('k') => self.sel.by(-1, rows.len()),
            KeyCode::PageDown => self.sel.by(10, rows.len()),
            KeyCode::PageUp => self.sel.by(-10, rows.len()),
            KeyCode::Char('s') if editable && k.modifiers.is_empty() => return self.save(),
            KeyCode::Char('s') if editable && k.modifiers.contains(KeyModifiers::CONTROL) => return self.save(),
            KeyCode::Esc | KeyCode::Char('q') => {
                if self.form.changed() {
                    self.ask = Some(Ask::Discard);
                } else {
                    return Out::Close;
                }
            }
            KeyCode::Char('x') | KeyCode::Delete if editable => self.remove(rows.get(at).map(|r| r.row)),
            KeyCode::Enter | KeyCode::Char(' ') if editable => {
                if let Some(shown) = rows.get(at) {
                    return self.press(shown.row);
                }
            }
            _ => {}
        }
        Out::Stay
    }

    /// The wheel over the editor, or the list picked from.
    pub fn scroll(&mut self, d: isize) {
        match &mut self.sub {
            Some(Sub::Pick { sel, options, .. }) => sel.by(d * 3, options.len()),
            Some(Sub::Text { .. }) => {}
            None if self.ask.is_none() => {
                let len = self.rows().len();
                self.sel.by(d * 3, len);
            }
            None => {}
        }
    }

    /// A click on row `i` of the list in front: selects it and does what Enter does.
    pub fn click(&mut self, i: usize) -> Out {
        match &mut self.sub {
            Some(Sub::Pick { sel, options, .. }) => sel.to(i, options.len()),
            Some(Sub::Text { .. }) => return Out::Stay,
            None if self.ask.is_none() => {
                let len = self.rows().len();
                self.sel.to(i, len);
            }
            None => return Out::Stay,
        }
        self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    /// Pasted text goes into the text box, when one is open.
    pub fn paste(&mut self, pasted: &str) {
        if let Some(Sub::Text { text, .. }) = &mut self.sub {
            text.push_str(pasted);
        }
    }

    fn save(&mut self) -> Out {
        self.error = None;
        self.busy = true;
        Out::Save
    }

    fn remove(&mut self, row: Option<Row>) {
        match row {
            Some(Row::Field { row, leaf } | Row::Op { row, leaf } | Row::Value { row, leaf, .. } | Row::Flag { row, leaf } | Row::Playlist { row, leaf } | Row::Kept { row, leaf }) => match leaf {
                Some(at) => self.form.remove(Some(row), at),
                None => self.form.remove(None, row),
            },
            Some(Row::Sort(i) | Row::Descending(i)) => self.form.remove_sort(i),
            _ => {}
        }
    }

    /// Enter on a row.
    fn press(&mut self, row: Row) -> Out {
        self.error = None;
        match row {
            Row::Info | Row::Kept { .. } => {}
            Row::Name => self.typing(tr("Name"), self.form.name.clone(), Writes::Name),
            Row::Public => self.form.public = !self.form.public,
            Row::Start => self.pick(Picks::Template),
            Row::Match(group) => {
                let all = self.form.lines().iter().find_map(|l| match l {
                    Line::Match { group: g, all } if *g == group => Some(*all),
                    _ => None,
                });
                self.form.set_match(group, !all.unwrap_or(true));
            }
            Row::Field { row, leaf } => self.pick(Picks::Field { row, leaf }),
            Row::Op { row, leaf } => self.pick(Picks::Op { row, leaf }),
            Row::Playlist { row, leaf } => self.pick(Picks::Playlist { row, leaf }),
            Row::Value { row, leaf, which } => {
                let now = self.form.lines().into_iter().find_map(|l| match l {
                    Line::Rule(r) if r.row == row && r.leaf == leaf => Some(match (which, &r.field) {
                        (Typed::Value, _) => r.value,
                        (Typed::Upper, _) => r.upper,
                        (Typed::Tag, Field::Tag(name)) => name.clone(),
                        (Typed::Tag, _) => String::new(),
                    }),
                    _ => None,
                });
                self.typing(tr("Value"), now.unwrap_or_default(), Writes::Rule { row, leaf, which });
            }
            Row::Flag { row, leaf } => {
                let on = self.form.lines().iter().any(|l| matches!(l, Line::Rule(r) if r.row == row && r.leaf == leaf && r.value == "true"));
                self.form.set_text(row, leaf, Typed::Value, (!on).to_string());
            }
            Row::AddRule(group) => self.form.add_rule(group),
            Row::AddGroup => self.form.add_group(),
            Row::Sort(i) => self.pick(Picks::Sort(i)),
            Row::Descending(i) => self.form.flip_sort(i),
            Row::AddSort => self.form.add_sort(),
            Row::Limit => self.typing(tr("Limit"), self.form.limit().0.into(), Writes::Limit),
            Row::Percent => {
                let (text, percent) = (self.form.limit().0.to_string(), self.form.limit().1);
                self.form.set_limit(text, !percent);
            }
            Row::Refresh => self.typing(tr("Refresh delay"), self.form.refresh().into(), Writes::Refresh),
            Row::Delete => self.ask = Some(Ask::Delete),
        }
        Out::Stay
    }

    fn typing(&mut self, title: &str, text: String, writes: Writes) {
        self.sub = Some(Sub::Text { title: title.into(), text, writes });
    }

    /// Opens the list for `picks`.
    fn pick(&mut self, picks: Picks) {
        let lines = self.form.lines();
        let rule = |row: usize, leaf: Option<usize>| {
            lines.iter().find_map(|l| match l {
                Line::Rule(r) if r.row == row && r.leaf == leaf => Some(r.clone()),
                _ => None,
            })
        };
        let (choices, at): (Vec<(Choice, String)>, Option<usize>) = match picks {
            Picks::Field { row, leaf } => {
                let fields = SmartForm::fields();
                let mut choices: Vec<_> = fields.iter().map(|f| (Choice::Field(f.clone()), text::smart_field(f))).collect();
                choices.push((Choice::Field(Field::Tag(String::new())), tr("Other tag").into()));
                let at = rule(row, leaf).and_then(|r| fields.iter().position(|f| *f == r.field).or(Some(choices.len() - 1)));
                (choices, at)
            }
            Picks::Op { row, leaf } => match rule(row, leaf) {
                Some(r) => (r.ops.iter().map(|&o| (Choice::Op(o), text::smart_op(o).to_string())).collect(), r.ops.iter().position(|&o| o == r.op)),
                None => return,
            },
            Picks::Playlist { row, leaf } => {
                let at = rule(row, leaf).and_then(|r| self.playlists.iter().position(|(id, _)| *id == r.value));
                (self.playlists.iter().map(|(id, name)| (Choice::Playlist(id.clone()), name.clone())).collect(), at)
            }
            Picks::Sort(i) => {
                let sorts = SmartForm::sorts();
                let at = self.form.sort().get(i).and_then(|k| sorts.iter().position(|s| *s == k.by));
                (sorts.into_iter().map(|s| { let name = text::smart_sort(&s); (Choice::Sort(s), name) }).collect(), at)
            }
            Picks::Template => (SmartForm::templates().into_iter().enumerate().map(|(i, b)| (Choice::Template(i), text::smart_builtin(b).to_string())).collect(), None),
        };
        let (choices, options): (Vec<Choice>, Vec<String>) = choices.into_iter().unzip();
        self.sub = Some(Sub::Pick { title: self.title().into(), options, sel: Sel::on(at.unwrap_or(0)), picks, choices });
    }

    fn sub_key(&mut self, k: KeyEvent) {
        match self.sub.take() {
            Some(Sub::Pick { title, options, mut sel, picks, mut choices }) => match k.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    sel.by(1, options.len());
                    self.sub = Some(Sub::Pick { title, options, sel, picks, choices });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    sel.by(-1, options.len());
                    self.sub = Some(Sub::Pick { title, options, sel, picks, choices });
                }
                KeyCode::Enter if sel.at < choices.len() => {
                    let choice = choices.swap_remove(sel.at);
                    self.choose(picks, choice);
                }
                KeyCode::Esc | KeyCode::Char('q') => {}
                _ => self.sub = Some(Sub::Pick { title, options, sel, picks, choices }),
            },
            Some(Sub::Text { title, mut text, writes }) => match k.code {
                KeyCode::Enter => self.write(writes, text),
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    text.pop();
                    self.sub = Some(Sub::Text { title, text, writes });
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                    text.push(c);
                    self.sub = Some(Sub::Text { title, text, writes });
                }
                _ => self.sub = Some(Sub::Text { title, text, writes }),
            },
            None => {}
        }
    }

    fn choose(&mut self, picks: Picks, choice: Choice) {
        match (picks, choice) {
            (Picks::Field { row, leaf }, Choice::Field(field)) => self.form.set_field(row, leaf, field),
            (Picks::Op { row, leaf }, Choice::Op(op)) => self.form.set_op(row, leaf, op),
            (Picks::Playlist { row, leaf }, Choice::Playlist(id)) => self.form.set_text(row, leaf, Typed::Value, id),
            (Picks::Sort(at), Choice::Sort(by)) => self.form.set_sort(at, by),
            (Picks::Template, Choice::Template(at)) => {
                let name = SmartForm::templates().get(at).map(|&b| text::smart_builtin(b)).unwrap_or_default();
                self.form.use_template(at, name);
            }
            _ => {}
        }
    }

    fn write(&mut self, writes: Writes, typed: String) {
        match writes {
            Writes::Name => self.form.name = typed,
            Writes::Rule { row, leaf, which } => self.form.set_text(row, leaf, which, typed),
            Writes::Limit => {
                let percent = self.form.limit().1;
                self.form.set_limit(typed, percent);
            }
            Writes::Refresh => self.form.set_refresh(typed),
        }
    }
}

/// A rule's typed value as a row shows it: its words while nothing is typed.
fn shown_value(value: &str, input: Input) -> String {
    if value.is_empty() { text::smart_value(input).into() } else { value.into() }
}
