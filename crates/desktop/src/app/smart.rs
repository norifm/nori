//! The smart playlist sheet: a core `SmartForm` drawn as the window's lines, and what each of its
//! callbacks changes. The form's rules (what a line takes, when it saves) are the core's; this words and
//! draws them.

use nori_core::providers::SmartRecord;
use nori_core::smart::rules::draft::Input;
use nori_core::smart::rules::{Field, Op, SortBy};
use nori_core::smart_form::{Line, Note, SaveError, SmartForm, Typed};
use nori_core::transport::{block_on, NetError};

use super::*;
use crate::i18n_gen::tr;
use crate::words;
use crate::{SmartLine, SmartSortLine};

/// What the list shown over the sheet picks.
#[derive(Clone, Copy)]
enum Picks {
    Field { row: usize, leaf: Option<usize> },
    Op { row: usize, leaf: Option<usize> },
    Playlist { row: usize, leaf: Option<usize> },
    Sort(usize),
    Template,
}

/// What each line of that list sets.
enum Choice {
    Field(Field),
    Op(Op),
    Playlist(String),
    Sort(SortBy),
    Template(usize),
}

/// The open sheet: its form, and the list over it while one is being picked from.
pub(super) struct Sheet {
    form: SmartForm,
    picking: Option<(Picks, Vec<Choice>)>,
}

/// A window number for a place in the rules: -1 for none.
fn number(at: Option<usize>) -> i32 {
    at.map_or(-1, |i| i as i32)
}

fn place(n: i32) -> Option<usize> {
    usize::try_from(n).ok()
}

impl App {
    /// The playlists page offers a new smart playlist, or says why it cannot.
    pub(super) fn smart_offered(&self) {
        let rules = self.session.as_ref().map(|s| s.rules());
        let ui = self.ui();
        ui.set_smart_new_offered(rules.as_ref().is_some_and(|r| r.smart_playlists && r.edits_rules));
        ui.set_smart_password_note(rules.as_ref().is_some_and(|r| r.smart_playlists && !r.edits_rules));
    }

    /// What a playlist's page says of its rules: whether they edit or only show, and why it lists no songs
    /// when its owner has not read it.
    pub(super) fn smart_page(&self, smart: Option<nori_core::Smart>, songs: usize) {
        let ui = self.ui();
        ui.set_page_smart(smart.map_or(0, |s| if s.editable { 1 } else { 2 }));
        let unread = smart.is_some_and(|s| s.unread) && songs == 0;
        ui.set_page_note(if unread { tr("Its songs appear once its owner opens it") } else { "" }.into());
    }

    pub(super) fn smart_new(&mut self) {
        self.smart_show(SmartForm::new());
    }

    /// Reads smart playlist `id` for the sheet.
    pub(super) fn smart_edit(&mut self, id: String) {
        let Some(client) = self.session.as_ref().map(|s| s.client.clone()) else { return };
        let tx = self.tx.clone();
        nori_host::spawn("nori-smart-read", move || tx.send(Msg::SmartOpened(block_on(client.smart_open(id)))));
    }

    pub(super) fn smart_opened(&mut self, record: Result<SmartRecord, NetError>) {
        let edits = self.session.as_ref().is_some_and(|s| s.rules().edits_rules);
        match record {
            Ok(record) => match SmartForm::of(&record, edits) {
                Ok(form) => self.smart_show(form),
                Err(e) => self.say(&words::smart_failure(&SaveError::Rules(e)), true),
            },
            Err(e) => self.say(&words::net_error(&e), true),
        }
    }

    fn smart_show(&mut self, form: SmartForm) {
        self.smart = Some(Sheet { form, picking: None });
        let ui = self.ui();
        ui.set_smart_step(0);
        ui.set_smart_open(true);
        self.smart_drawn();
    }

    /// Every line of the sheet, from the form.
    fn smart_drawn(&self) {
        let Some(sheet) = &self.smart else { return };
        let (ui, form) = (self.ui(), &sheet.form);
        ui.set_smart_title(if form.id().is_none() { tr("New smart playlist") } else { tr("Smart playlist") }.into());
        ui.set_smart_note(
            match form.note() {
                Some(Note::NeedsPassword) => tr("Smart playlists need a password sign-in"),
                Some(Note::ReadOnly) => tr("Only its owner or an admin can change these rules"),
                None => "",
            }
            .into(),
        );
        ui.set_smart_editable(form.editable());
        ui.set_smart_existing(form.id().is_some());
        ui.set_smart_owner(form.owner().into());
        ui.set_smart_name(form.name.as_str().into());
        ui.set_smart_public(form.public);
        let lines: Vec<SmartLine> = form.lines().iter().map(|l| self.smart_line(l, form.editable())).collect();
        ui.set_smart_lines(ModelRc::new(VecModel::from(lines)));
        let sorts: Vec<SmartSortLine> = form.sort().iter().map(|k| SmartSortLine { field: words::smart_sort(&k.by).into(), descending: k.descending }).collect();
        ui.set_smart_sorts(ModelRc::new(VecModel::from(sorts)));
        let (limit, percent) = form.limit();
        ui.set_smart_limit(limit.into());
        ui.set_smart_percent(percent);
        ui.set_smart_refresh(form.refresh().into());
    }

    fn smart_line(&self, line: &Line, editable: bool) -> SmartLine {
        match line {
            Line::Match { group, all } => SmartLine { kind: 0, row: number(*group), leaf: -1, nested: group.is_some(), all: *all, ..Default::default() },
            Line::Rule(r) => {
                let on = r.value == "true";
                let playlist = self.lists.playlists.iter().find(|p| p.id == r.value).map_or_else(|| r.value.clone(), |p| p.name.clone());
                let (input, hint) = match (r.input, r.range) {
                    (Input::Flag, _) => (1, words::smart_flag(on).to_string()),
                    (Input::Playlist, _) => (2, if r.value.is_empty() { tr("Choose a playlist").to_string() } else { playlist.clone() }),
                    (input, true) => (3, words::smart_value(input).to_string()),
                    (input, false) => (0, words::smart_value(input).to_string()),
                };
                // A rule only shown: its value in words.
                let hint = match (editable, input) {
                    (true, _) => hint,
                    (false, 2) => playlist,
                    (false, 3) => format!("{} – {}", r.value, r.upper),
                    (false, 1) => hint,
                    (false, _) => r.value.clone(),
                };
                let (tagged, tag) = match &r.field {
                    Field::Tag(name) => (true, name.clone()),
                    _ => (false, String::new()),
                };
                SmartLine {
                    kind: 1,
                    row: r.row as i32,
                    leaf: number(r.leaf),
                    nested: r.leaf.is_some(),
                    field: words::smart_field(&r.field).into(),
                    op: words::smart_op(r.op).into(),
                    input,
                    value: r.value.as_str().into(),
                    upper: r.upper.as_str().into(),
                    tagged,
                    tag: tag.into(),
                    hint: hint.into(),
                    on,
                    ..Default::default()
                }
            }
            Line::Kept { row, leaf, json } => SmartLine { kind: 2, row: *row as i32, leaf: number(*leaf), nested: leaf.is_some(), hint: json.as_str().into(), ..Default::default() },
            Line::AddRule { group } => SmartLine { kind: 3, row: number(*group), leaf: -1, ..Default::default() },
            Line::AddGroup => SmartLine { kind: 4, row: -1, leaf: -1, ..Default::default() },
        }
    }

    /// Changes the form, and draws it again.
    fn smart_edited(&mut self, change: impl FnOnce(&mut SmartForm)) {
        let Some(sheet) = &mut self.smart else { return };
        change(&mut sheet.form);
        self.ui().set_smart_error("".into());
        self.smart_drawn();
    }

    /// A change of what is typed: the lines stay as they are, so the line typed in keeps the keys.
    pub(super) fn smart_typing(&mut self, change: impl FnOnce(&mut SmartForm)) {
        let Some(sheet) = &mut self.smart else { return };
        change(&mut sheet.form);
        self.ui().set_smart_error("".into());
    }

    pub(super) fn smart_named(&mut self, name: &str) {
        self.smart_typing(|f| f.name = name.to_string());
    }

    pub(super) fn smart_publicised(&mut self, public: bool) {
        self.smart_typing(|f| f.public = public);
    }

    pub(super) fn smart_matched(&mut self, row: i32, all: bool) {
        self.smart_edited(|f| f.set_match(place(row), all));
    }

    pub(super) fn smart_typed(&mut self, row: i32, leaf: i32, which: i32, text: &str) {
        let which = match which {
            1 => Typed::Upper,
            2 => Typed::Tag,
            _ => Typed::Value,
        };
        if let Some(row) = place(row) {
            self.smart_typing(|f| f.set_text(row, place(leaf), which, text.to_string()));
        }
    }

    /// A switch rule flipped.
    pub(super) fn smart_flipped(&mut self, row: i32, leaf: i32) {
        let Some(row) = place(row) else { return };
        let now = self.smart.as_ref().and_then(|s| s.form.lines().into_iter().find_map(|l| match l {
            Line::Rule(r) if r.row == row && r.leaf == place(leaf) => Some(r.value == "true"),
            _ => None,
        }));
        self.smart_edited(|f| f.set_text(row, place(leaf), Typed::Value, (!now.unwrap_or(false)).to_string()));
    }

    pub(super) fn smart_rule_added(&mut self, group: i32) {
        self.smart_edited(|f| f.add_rule(place(group)));
    }

    pub(super) fn smart_group_added(&mut self) {
        self.smart_edited(SmartForm::add_group);
    }

    pub(super) fn smart_removed(&mut self, group: i32, at: i32) {
        if let Some(at) = place(at) {
            self.smart_edited(|f| f.remove(place(group), at));
        }
    }

    pub(super) fn smart_sort_flipped(&mut self, at: i32) {
        self.smart_edited(|f| f.flip_sort(at.max(0) as usize));
    }

    pub(super) fn smart_sort_removed(&mut self, at: i32) {
        self.smart_edited(|f| f.remove_sort(at.max(0) as usize));
    }

    pub(super) fn smart_sort_added(&mut self) {
        self.smart_edited(SmartForm::add_sort);
    }

    pub(super) fn smart_limited(&mut self, text: &str, percent: bool) {
        self.smart_typing(|f| f.set_limit(text.to_string(), percent));
        self.ui().set_smart_percent(percent);
    }

    pub(super) fn smart_refreshed(&mut self, text: &str) {
        self.smart_typing(|f| f.set_refresh(text.to_string()));
    }

    /// Opens the list for `what` (0 a rule's field, 1 its comparison, 2 its playlist, 3 a sort key's field, 4 a
    /// ready-made start) at row `row` and `leaf`.
    pub(super) fn smart_pick(&mut self, what: i32, row: i32, leaf: i32) {
        let Some(sheet) = &self.smart else { return };
        let (row, leaf) = (row.max(0) as usize, place(leaf));
        let rule = sheet.form.lines().into_iter().find_map(|l| match l {
            Line::Rule(r) if r.row == row && r.leaf == leaf => Some(r),
            _ => None,
        });
        let (picks, choices, at): (Picks, Vec<(Choice, String)>, Option<usize>) = match (what, rule) {
            (0, Some(r)) => {
                let fields = SmartForm::fields();
                let mut choices: Vec<_> = fields.iter().map(|f| (Choice::Field(f.clone()), words::smart_field(f))).collect();
                choices.push((Choice::Field(Field::Tag(String::new())), tr("Other tag").to_string()));
                let at = fields.iter().position(|f| *f == r.field).or(Some(choices.len() - 1));
                (Picks::Field { row, leaf }, choices, at)
            }
            (1, Some(r)) => (Picks::Op { row, leaf }, r.ops.iter().map(|&o| (Choice::Op(o), words::smart_op(o).to_string())).collect(), r.ops.iter().position(|&o| o == r.op)),
            (2, Some(r)) => {
                let choices = self.lists.playlists.iter().map(|p| (Choice::Playlist(p.id.clone()), p.name.clone())).collect::<Vec<_>>();
                let at = self.lists.playlists.iter().position(|p| p.id == r.value);
                (Picks::Playlist { row, leaf }, choices, at)
            }
            (3, _) => {
                let sorts = SmartForm::sorts();
                let at = sheet.form.sort().get(row).and_then(|k| sorts.iter().position(|s| *s == k.by));
                (Picks::Sort(row), sorts.into_iter().map(|s| { let name = words::smart_sort(&s); (Choice::Sort(s), name) }).collect(), at)
            }
            (4, _) => (Picks::Template, SmartForm::templates().into_iter().enumerate().map(|(i, b)| (Choice::Template(i), words::smart_builtin(b).to_string())).collect(), None),
            _ => return,
        };
        let ui = self.ui();
        ui.set_smart_pick_title(ui.get_smart_title());
        ui.set_smart_picks(ModelRc::new(VecModel::from(choices.iter().map(|(_, w)| SharedString::from(w.as_str())).collect::<Vec<_>>())));
        ui.set_smart_pick_at(at.map_or(-1, |i| i as i32));
        ui.set_smart_step(1);
        if let Some(sheet) = &mut self.smart {
            sheet.picking = Some((picks, choices.into_iter().map(|(c, _)| c).collect()));
        }
    }

    /// Entry `i` of the list shown was chosen.
    pub(super) fn smart_picked(&mut self, i: i32) {
        let Some((picks, mut choices)) = self.smart.as_mut().and_then(|s| s.picking.take()) else { return };
        if i < 0 || i as usize >= choices.len() {
            return;
        }
        let choice = choices.swap_remove(i as usize);
        self.ui().set_smart_step(0);
        self.smart_edited(|f| match (picks, choice) {
            (Picks::Field { row, leaf }, Choice::Field(field)) => f.set_field(row, leaf, field),
            (Picks::Op { row, leaf }, Choice::Op(op)) => f.set_op(row, leaf, op),
            (Picks::Playlist { row, leaf }, Choice::Playlist(id)) => f.set_text(row, leaf, Typed::Value, id),
            (Picks::Sort(at), Choice::Sort(by)) => f.set_sort(at, by),
            (Picks::Template, Choice::Template(at)) => {
                let name = SmartForm::templates().get(at).map(|&b| words::smart_builtin(b)).unwrap_or_default();
                f.use_template(at, name);
            }
            _ => {}
        });
    }

    /// Save pressed: the form goes to the server, or says which rule is wrong.
    pub(super) fn smart_saved(&mut self) {
        let Some(form) = self.smart.as_ref().map(|s| s.form.clone()) else { return };
        let Some(client) = self.session.as_ref().map(|s| s.client.clone()) else { return };
        let tx = self.tx.clone();
        nori_host::spawn("nori-smart-write", move || tx.send(Msg::SmartSaved(block_on(form.save(&client, tr("Smart playlist"))))));
    }

    pub(super) fn smart_save_done(&mut self, saved: Result<String, SaveError>) {
        match saved {
            Ok(id) => {
                self.smart_close();
                self.smart_changed(&id, false);
            }
            Err(e) => self.ui().set_smart_error(words::smart_failure(&e).into()),
        }
    }

    /// Delete pressed in the sheet: the delete question is asked first, as a playlist's page asks it.
    pub(super) fn smart_asked_delete(&mut self) {
        let Some(form) = self.smart.as_ref().map(|s| &s.form) else { return };
        let ui = self.ui();
        ui.set_asked_playlist_id(form.id().unwrap_or_default().into());
        ui.set_asked_playlist_name(form.name.as_str().into());
        ui.set_delete_open(true);
    }

    /// The delete question was answered yes for playlist `id`, if the sheet holds it.
    pub(super) fn smart_delete(&mut self, id: &str, name: String) -> bool {
        let Some(form) = self.smart.as_ref().map(|s| s.form.clone()).filter(|f| f.id() == Some(id)) else { return false };
        let Some(client) = self.session.as_ref().map(|s| s.client.clone()) else { return true };
        let tx = self.tx.clone();
        nori_host::spawn("nori-smart-write", move || tx.send(Msg::SmartDeleted(block_on(form.delete(&client)).map(|()| name))));
        true
    }

    pub(super) fn smart_delete_done(&mut self, deleted: Result<String, NetError>) {
        match deleted {
            Ok(name) => {
                let id = self.smart.as_ref().and_then(|s| s.form.id().map(String::from)).unwrap_or_default();
                self.smart_close();
                self.say(&words::playlist_deleted(&name), false);
                self.smart_changed(&id, true);
            }
            Err(e) => self.ui().set_smart_error(words::net_error(&e).into()),
        }
    }

    /// The playlists, and the page of playlist `id` when it is on screen, are read again; a deleted one's page
    /// is left.
    fn smart_changed(&mut self, id: &str, deleted: bool) {
        self.on_session(|s| s.load(Req::Page(PageAsk::Playlists)));
        if self.ui().get_view() != View::Page {
            return;
        }
        let Some(Fetch::Playlist(shown, at)) = self.page_fetch.clone().filter(|f| matches!(f, Fetch::Playlist(shown, _) if shown == id)) else { return };
        if deleted {
            self.back();
        } else {
            self.load(Req::Page(PageAsk::Playlist(shown, at)));
            // Read again in place: the page stays while it comes.
            self.ui().set_loading(false);
        }
    }

    /// Dismissing the sheet asks first while it holds changes.
    pub(super) fn smart_dismissed(&mut self) {
        if self.smart.as_ref().is_some_and(|s| s.form.changed()) {
            self.ui().set_smart_discard_open(true);
        } else {
            self.smart_close();
        }
    }

    pub(super) fn smart_discarded(&mut self) {
        self.ui().set_smart_discard_open(false);
        self.smart_close();
    }

    fn smart_close(&mut self) {
        self.smart = None;
        self.ui().set_smart_open(false);
    }
}
