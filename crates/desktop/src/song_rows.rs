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
    Queued(Arc<[Arc<Song>]>, Arc<Vec<u64>>),
}

impl Default for Songs {
    fn default() -> Songs {
        Songs::Listed(Rc::default())
    }
}

impl Songs {
    // Removing a song renumbers every later index, including in shuffled play order.
    fn entry(&self, mark: &Mark) -> Entry {
        if let Songs::Queued(_, seqs) = self {
            return Entry::Sequence(seqs[mark.index as usize]);
        }
        Entry::Index(mark.index)
    }

    fn get(&self, i: usize) -> Option<&Song> {
        match self {
            Songs::Listed(s) => s.get(i),
            Songs::Queued(s, _) => s.get(i).map(|s| &**s),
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

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Entry {
    Sequence(u64),
    Index(u32),
}

impl Rows {
    fn entries(&self) -> impl Iterator<Item = Entry> + '_ {
        self.marks.iter().map(|m| self.songs.entry(m))
    }

    fn gone(&self, keep: &HashSet<Entry>) -> Vec<usize> {
        self.entries().enumerate().filter_map(|(i, entry)| (!keep.contains(&entry)).then_some(i)).collect()
    }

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

/// A short run of rows removed, with everything else still in order. Don't slide
/// unrelated results into place on a sort, a new search or a bulk replacement.
pub fn removed(had: usize, has: usize, same: impl Fn(usize, usize) -> bool) -> Option<std::ops::Range<usize>> {
    let count = had.checked_sub(has)?;
    if !(1..=3).contains(&count) {
        return None;
    }
    let at = (0..has).find(|&i| !same(i, i))?;
    (at..has).all(|i| same(i + count, i)).then_some(at..at + count)
}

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

    /// Reuse the displayed slots when rows move. The queue handles removals separately
    /// by folding the departing entries before it changes the indexes.
    pub fn put(&self, mut rows: Rows) {
        if let Songs::Listed(songs) = &rows.songs {
            let old = self.rows.borrow();
            let same_list = matches!(&old.songs, Songs::Listed(was) if Rc::ptr_eq(was, songs));
            let same = |was: usize, at: usize| {
                if same_list {
                    old.marks[was].index == rows.marks[at].index
                } else {
                    old.song(was).zip(rows.song(at)).is_some_and(|(a, b)| a.id == b.id && a.source == b.source)
                }
            };
            if let Some(gone) = removed(old.marks.len(), rows.marks.len(), same) {
                for mark in &mut rows.marks[gone.start..] {
                    mark.shift = gone.len() as i32;
                }
            }
        }
        let old = self.rows.replace(rows);
        let now = self.rows.borrow();
        let (had, has) = (old.marks.len(), now.marks.len());
        // A whole library can arrive at once, or disappear when Find narrows it.
        // Don't make a change notification for every item in a bulk replacement.
        if (had == 0 && has > MANY) || had > has + MANY {
            drop(now);
            return self.notify.reset();
        }
        let changed: Vec<usize> = (0..had.min(has)).filter(|&i| !now.same(i, &old, i)).collect();
        drop(now);
        changed.into_iter().for_each(|i| self.notify.row_changed(i));
        match has.checked_sub(had) {
            Some(0) => {}
            Some(more) => self.notify.row_added(had, more),
            None => self.notify.row_removed(has, had - has),
        }
    }

    /// The UI can still show the old indexes while a removal folds.
    pub fn index_after(&self, index: usize, next: &Rows) -> Option<usize> {
        let old = self.rows.borrow();
        let Songs::Queued(_, previous) = &old.songs else { return None };
        let Songs::Queued(_, current) = &next.songs else { return None };
        let sequence = previous.get(index)?;
        current.iter().position(|s| s == sequence)
    }

    pub fn leaving(&self, next: &Rows) -> Vec<usize> {
        self.rows.borrow().gone(&next.entries().collect())
    }

    /// Shows `rows` in the list's place: the rows of songs not in it go, new ones come in marked fresh (they
    /// animate open) and the rest stay. A reorder, or more than [`MANY`] rows coming or going, replaces the
    /// whole list.
    pub fn settle(&self, mut rows: Rows) {
        let old = self.rows.take();
        let keep = rows.entries().collect();
        let shown: HashMap<_, _> = old.entries().enumerate().map(|(at, entry)| (entry, at)).collect();
        let gone = old.gone(&keep);
        let come = rows.entries().filter(|entry| !shown.contains_key(entry)).count();
        let whole = |rows: Rows| {
            self.rows.replace(rows);
            self.notify.reset();
        };
        if gone.len() + come > MANY {
            for r in &mut rows.marks {
                r.fresh = shown.get(&rows.songs.entry(r)).is_some_and(|&at| old.marks[at].fresh);
            }
            return whole(rows);
        }
        if gone.len() == old.marks.len() {
            return whole(rows);
        }
        // The rows both have, as they stood and as they are to stand.
        let stayed = old.entries().filter(|i| keep.contains(i));
        if !stayed.eq(rows.entries().filter(|i| shown.contains_key(i))) {
            // Keep visible delegates alive for a shuffle. A model reset recreates them at their
            // destination, and animating at creation would replay the shuffle as the list scrolls.
            if gone.is_empty() && come == 0 && rows.marks.iter().any(|r| r.shift != 0) {
                self.rows.replace(old);
                return self.put(rows);
            }
            return whole(rows);
        }
        let mut changed = Vec::new();
        let mut added = Vec::new();
        for at in 0..rows.marks.len() {
            match shown.get(&rows.songs.entry(&rows.marks[at])) {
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

    #[test]
    fn only_the_removed_copy_folds_and_reopens_in_a_shuffled_queue() {
        let session = nori_core::queue::Session::default();
        session.set(vec![nori_core::ItemKey::own("same"); 8], Some(0), true, None);
        let rows = || {
            let snapshot = session.view_shared(u64::MAX);
            let marks = snapshot.view.order.into_iter().map(|index| Mark { index, ..Default::default() }).collect();
            Rows { songs: Songs::Queued(snapshot.songs.unwrap().into(), snapshot.seqs), marks }
        };
        let queue = SongRows::new(rows());
        let index = queue.marks()[3].index;
        session.remove(index, index + 1);
        let next = rows();
        assert_eq!(queue.leaving(&next), [3]);
        queue.leave(&[3]);
        assert_eq!(queue.index_after(index as usize, &next), None);
        let following = queue.marks()[4].index;
        assert_eq!(queue.index_after(following as usize, &next), Some(next.marks[3].index as usize));
        queue.settle(next);
        assert!(queue.marks().iter().all(|m| !m.leaving && !m.fresh));

        session.restore_all();
        queue.settle(rows());
        assert_eq!(queue.marks().iter().filter(|m| m.fresh).map(|m| m.index).collect::<Vec<_>>(), [index]);
    }

    #[test]
    fn a_removal_matches_the_surviving_suffix_including_repeated_ids() {
        let rows = |songs: &[(&str, &str)]| {
            let marks = (0..songs.len()).map(|i| Mark { index: i as u32, ..Default::default() }).collect();
            let songs = songs.iter().map(|&(source, id)| Song { source: Some(source.into()), id: id.into(), ..Default::default() });
            Rows { songs: Songs::Listed(Rc::new(songs.collect())), marks }
        };
        let (a, b, other) = (("one", "a"), ("one", "b"), ("two", "a"));
        let shown = SongRows::new(rows(&[other, a, b, a]));
        let shifts = || shown.marks().iter().map(|m| m.shift).collect::<Vec<_>>();
        shown.put(rows(&[other, b, a]));
        assert_eq!(shifts(), [0, 1, 1]);
        shown.put(rows(&[other, b, a]));
        assert_eq!(shifts(), [0, 0, 0]);
        shown.put(rows(&[a, b]));
        assert_eq!(shifts(), [0, 0], "a replacement is not a removal");
    }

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
