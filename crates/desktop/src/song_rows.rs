//! The songs a list shows, each row's words made only when the list draws it: a list draws the few in sight,
//! however many it holds.

use std::cell::{Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use nori_core::Song;
use slint::{Model, ModelNotify, ModelTracker, SharedString};

use crate::app::row;
use crate::SongRow;

/// Songs by their place in a list, shared with whoever else holds it.
#[derive(Clone)]
pub enum Songs {
    Listed(Rc<Vec<Song>>),
    Queued(Arc<[Arc<Song>]>),
}

impl Default for Songs {
    fn default() -> Songs {
        Songs::Listed(Rc::default())
    }
}

impl Songs {
    fn get(&self, i: usize) -> Option<&Song> {
        match self {
            Songs::Listed(s) => s.get(i),
            Songs::Queued(s) => s.get(i).map(|s| &**s),
        }
    }
}

/// What a row says beside its song.
#[derive(Clone, Default, PartialEq)]
pub struct Mark {
    /// The song's place in the list, which a click plays or jumps to.
    pub index: u32,
    pub playing: bool,
    pub played: bool,
    pub leaving: bool,
    pub fresh: bool,
    pub sealed: bool,
    pub new: bool,
    /// Its download mark ([`SongRow::mark`]).
    pub mark: u8,
    pub shift: i32,
    pub by: SharedString,
}

/// A list as it is to be shown.
#[derive(Clone, Default)]
pub struct Rows {
    pub songs: Songs,
    pub marks: Vec<Mark>,
}

impl Rows {
    /// The song of the row at `at`.
    fn song(&self, at: usize) -> Option<&Song> {
        self.songs.get(self.marks.get(at)?.index as usize)
    }

    fn row(&self, at: usize) -> Option<SongRow> {
        let (m, s) = (self.marks.get(at)?, self.song(at)?);
        Some(SongRow {
            playing: m.playing,
            played: m.played,
            leaving: m.leaving,
            fresh: m.fresh,
            sealed: m.sealed,
            new: m.new,
            mark: m.mark.into(),
            shift: m.shift,
            by: m.by.clone(),
            ..row(s, m.index as usize, m.playing)
        })
    }

    /// Whether the row at `at` looks as `old`'s at `was`.
    fn same(&self, at: usize, old: &Rows, was: usize) -> bool {
        self.marks.get(at) == old.marks.get(was)
            && match (self.song(at), old.song(was)) {
                (Some(a), Some(b)) => std::ptr::eq(a, b) || looks_as(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

/// Whether two records of a song make the same row (`app::row`).
fn looks_as(a: &Song, b: &Song) -> bool {
    a.id == b.id
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.artist_id == b.artist_id
        && a.album_id == b.album_id
        && a.duration == b.duration
        && a.cover_art == b.cover_art
        && a.source == b.source
        && a.is_external == b.is_external
        && a.artists == b.artists
}

/// More rows than this coming or going at once (a clear, a long list enqueued, another queue) replace the list
/// in one change rather than opening and folding one by one: the list takes each row added or removed as a
/// change of its own, and adding 20,000 songs or clearing them held the window for seconds.
pub const MANY: usize = 50;

/// The model of such a list.
#[derive(Default)]
pub struct SongRows {
    rows: RefCell<Rows>,
    notify: ModelNotify,
}

impl SongRows {
    pub fn new(rows: Rows) -> Rc<SongRows> {
        Rc::new(SongRows { rows: RefCell::new(rows), notify: ModelNotify::default() })
    }

    /// Whether these are rows of `songs`.
    pub fn lists(&self, songs: &Rc<Vec<Song>>) -> bool {
        matches!(&self.rows.borrow().songs, Songs::Listed(s) if Rc::ptr_eq(s, songs))
    }

    /// Changes `songs`, the list these rows show, in place: they let go of it meanwhile, or a page added to a
    /// long list would copy all of it.
    pub fn grow(&self, songs: &mut Rc<Vec<Song>>, change: impl FnOnce(&mut Vec<Song>)) {
        self.rows.borrow_mut().songs = Songs::default();
        change(Rc::make_mut(songs));
        self.rows.borrow_mut().songs = Songs::Listed(songs.clone());
    }

    /// Shows the rows `more` holds under those shown.
    pub fn more(&self, more: Rows) {
        let mut rows = self.rows.borrow_mut();
        let (had, came) = (rows.marks.len(), more.marks.len());
        rows.songs = more.songs;
        rows.marks.extend(more.marks);
        drop(rows);
        if came > 0 {
            self.notify.row_added(had, came);
        }
    }

    pub fn marks(&self) -> Ref<'_, [Mark]> {
        Ref::map(self.rows.borrow(), |r| &r.marks[..])
    }

    /// Shows `rows`, telling only of the rows that look different when there are as many.
    pub fn renew(&self, rows: Rows) {
        let old = self.rows.replace(rows);
        let now = self.rows.borrow();
        if old.marks.len() != now.marks.len() {
            drop(now);
            return self.notify.reset();
        }
        let changed: Vec<usize> = (0..now.marks.len()).filter(|&i| !now.same(i, &old, i)).collect();
        drop(now);
        changed.into_iter().for_each(|i| self.notify.row_changed(i));
    }

    /// Shows `rows`, the rows both lists have kept as they are drawn and the rest added or dropped at the end.
    pub fn put(&self, rows: Rows) {
        let old = self.rows.replace(rows);
        let now = self.rows.borrow();
        let (had, has) = (old.marks.len(), now.marks.len());
        let changed: Vec<usize> = (0..had.min(has)).filter(|&i| !now.same(i, &old, i)).collect();
        drop(now);
        changed.into_iter().for_each(|i| self.notify.row_changed(i));
        match has.checked_sub(had) {
            Some(0) => {}
            Some(more) => self.notify.row_added(had, more),
            None => self.notify.row_removed(has, had - has),
        }
    }

    /// Shows `rows` in the list's place: the rows of songs not in it go, new ones come in marked fresh (they
    /// animate open) and the rest stay. A reorder, or more than [`MANY`] rows coming or going, replaces the
    /// whole list.
    pub fn settle(&self, mut rows: Rows) {
        let old = self.rows.take();
        let keep: HashSet<u32> = rows.marks.iter().map(|r| r.index).collect();
        let shown: HashMap<u32, usize> = old.marks.iter().enumerate().map(|(at, r)| (r.index, at)).collect();
        let gone: Vec<usize> = (0..old.marks.len()).filter(|&i| !keep.contains(&old.marks[i].index)).collect();
        let come = rows.marks.iter().filter(|r| !shown.contains_key(&r.index)).count();
        let whole = |rows: Rows| {
            self.rows.replace(rows);
            self.notify.reset();
        };
        if gone.len() + come > MANY {
            for r in &mut rows.marks {
                r.fresh = shown.get(&r.index).is_some_and(|&at| old.marks[at].fresh);
            }
            return whole(rows);
        }
        if gone.len() == old.marks.len() {
            return whole(rows);
        }
        // The rows both have, as they stood and as they are to stand.
        let stayed = old.marks.iter().map(|r| r.index).filter(|i| keep.contains(i));
        if !stayed.eq(rows.marks.iter().map(|r| r.index).filter(|i| shown.contains_key(i))) {
            // Keep visible delegates alive for a shuffle. A model reset recreates them at their
            // destination, and animating at creation would replay the shuffle as the list scrolls.
            if gone.is_empty() && come == 0 && rows.marks.iter().any(|r| r.shift != 0) {
                self.rows.replace(old);
                return self.renew(rows);
            }
            return whole(rows);
        }
        let mut changed = Vec::new();
        let mut added = Vec::new();
        for at in 0..rows.marks.len() {
            match shown.get(&rows.marks[at].index) {
                Some(&was) => {
                    rows.marks[at].fresh = old.marks[was].fresh;
                    if !rows.same(at, &old, was) {
                        changed.push(at);
                    }
                }
                None => {
                    rows.marks[at].fresh = true;
                    added.push(at);
                }
            }
        }
        self.rows.replace(rows);
        gone.into_iter().rev().for_each(|i| self.notify.row_removed(i, 1));
        added.into_iter().for_each(|i| self.notify.row_added(i, 1));
        changed.into_iter().for_each(|i| self.notify.row_changed(i));
    }

    /// Marks the rows at `gone` as leaving: they fold away.
    pub fn leave(&self, gone: &[usize]) {
        for &i in gone {
            if let Some(m) = self.rows.borrow_mut().marks.get_mut(i) {
                m.leaving = true;
            }
            self.notify.row_changed(i);
        }
    }

    /// The rows have arrived: one drawn from now on (scrolled into sight) stands where it is at once.
    pub fn arrived(&self) {
        for m in &mut self.rows.borrow_mut().marks {
            (m.shift, m.new) = (0, false);
        }
    }
}

impl Model for SongRows {
    type Data = SongRow;

    fn row_count(&self) -> usize {
        self.rows.borrow().marks.len()
    }

    fn row_data(&self, at: usize) -> Option<SongRow> {
        self.rows.borrow().row(at)
    }

    /// Takes what a row says beside its song: the list notes when a fresh row has opened.
    fn set_row_data(&self, at: usize, row: SongRow) {
        if let Some(m) = self.rows.borrow_mut().marks.get_mut(at) {
            *m = Mark {
                index: m.index,
                playing: row.playing,
                played: row.played,
                leaving: row.leaving,
                fresh: row.fresh,
                sealed: row.sealed,
                new: row.new,
                mark: row.mark as u8,
                shift: row.shift,
                by: row.by,
            };
        }
        self.notify.row_changed(at);
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page added to the list shown moves no song already in it: each keeps its words where they are.
    #[test]
    fn a_list_grows_without_copying_its_songs() {
        let song = |id: &str| Song { id: id.into(), title: format!("Song {id}"), ..Default::default() };
        let mark = |index| Mark { index, ..Default::default() };
        let mut songs = Rc::new(vec![song("a"), song("b")]);
        let shown = SongRows::new(Rows { songs: Songs::Listed(songs.clone()), marks: vec![mark(0), mark(1)] });
        assert!(shown.lists(&songs) && !shown.lists(&Rc::new(vec![song("a"), song("b")])));
        let words = songs[1].title.as_ptr();
        shown.grow(&mut songs, |s| s.push(song("c")));
        shown.more(Rows { songs: Songs::Listed(songs.clone()), marks: vec![mark(2)] });
        assert_eq!((songs[1].title.as_ptr(), songs.len()), (words, 3));
        assert!(shown.lists(&songs));
        assert_eq!((shown.row_count(), shown.row_data(1).unwrap().title, shown.row_data(2).unwrap().title), (3, "Song b".into(), "Song c".into()));
    }
}
