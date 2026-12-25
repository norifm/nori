//! One library over a profile's sources: when two sources' items are one (the exact match), which copy
//! shows, and their lists merged. A wrong merge hides a song the listener has, so the match is strict:
//! anything less shows both copies, each marked with its source.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use nori_model::{Album, Artist, Playlist, SearchResult, Song};

use crate::browse::AlbumSort;

/// What a source holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SourceKind {
    /// The listener's own files on a server: a Subsonic server's library.
    Library,
    /// The listener's own files on this device. A server's copy of the same song shows over its file, so
    /// its favorites, playlists and plays stay the server's; it plays from the file (`nori_core::copies`).
    Device,
    /// A streaming service's catalog.
    Service,
}

/// One source's answer, and what the source holds.
pub struct Sourced<T> {
    pub kind: SourceKind,
    pub items: T,
}

/// Songs further apart than this in length are two recordings.
const SAME_LENGTH_S: u32 = 2;

/// An item two sources can both have.
pub trait OneItem: Clone {
    /// What this item is, from a source that holds `source`: a service's item a server only fetches
    /// (an octo-fiesta `ext-` id) is the service's.
    fn held(&self, source: SourceKind) -> SourceKind;

    /// Whether `self` and `other` are one item: the exact match.
    fn same(&self, other: &Self) -> bool;

    /// What two items that are [`OneItem::same`] by what they say (not by their file, [`file_ending`])
    /// have alike, so a long list finds the candidates at once.
    fn likeness(&self) -> String;

    /// Text keys for callers building their own index. By default these only
    /// cover tag matches. A type may also match by file or another identifier.
    fn merge_keys(&self) -> impl Iterator<Item = String> {
        std::iter::once(self.likeness())
    }

    /// Opt in only if every possible match shares a tag, recording or file
    /// key. Existing implementations may match on fields absent from likeness.
    const INDEXED: bool = false;

    fn tag_key(&self) -> Option<String> { Some(self.likeness()) }

    /// Other ways to be the same even with different tags.
    fn music_brainz(&self) -> Option<String> { None }
    fn file_key(&self) -> Option<u64> { None }

    /// Its id in its source.
    fn id(&self) -> &str;

    /// The source it comes from (None: the profile's own).
    fn source(&self) -> &Option<String>;
}

/// `text` as matches compare it: lowercase, its spaces one each and none at the ends, a typographic
/// apostrophe a plain one. Nothing more: "Song (Live)" and "Song" stay two.
pub fn plain(text: &str) -> String {
    if !text.is_ascii() {
        // Keep full-string lowercasing for contextual rules such as Greek final sigma.
        let lower = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        return if lower.contains('\u{2019}') { lower.replace('\u{2019}', "'") } else { lower };
    }
    let mut out = String::with_capacity(text.len());
    append_ascii(&mut out, text);
    out
}

/// Fold case and collapse spaces directly into a shared candidate key.
fn append_ascii(out: &mut String, text: &str) {
    let start = out.len();
    let mut space = false;
    for byte in text.bytes() {
        // str::split_whitespace includes vertical tab, unlike u8::is_ascii_whitespace.
        if matches!(byte, b' ' | b'\t'..=b'\r') {
            space = out.len() > start;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(byte.to_ascii_lowercase() as char);
        }
    }
}

fn tag_key(parts: &[&str]) -> Option<String> {
    let mut key = String::with_capacity(parts.iter().map(|p| p.len() + 1).sum());
    for part in parts {
        if !key.is_empty() {
            key.push('\0');
        }
        let start = key.len();
        if part.is_ascii() {
            append_ascii(&mut key, part);
        } else {
            key.push_str(&plain(part));
        }
        if key.len() == start {
            return None;
        }
    }
    Some(key)
}

/// Both texts say the same once [`plain`], and say something.
fn alike(a: &str, b: &str) -> bool {
    if a == b || a.eq_ignore_ascii_case(b) {
        return !a.trim_start().is_empty();
    }
    let a = plain(a);
    !a.is_empty() && a == plain(b)
}

/// Both MusicBrainz ids where both items have one: their match settles it.
fn brainz(a: &Option<String>, b: &Option<String>) -> Option<bool> {
    let a = a.as_deref()?.trim();
    let b = b.as_deref()?.trim();
    (!a.is_empty() && !b.is_empty()).then(|| a.eq_ignore_ascii_case(b))
}

/// A MusicBrainz id as [`OneItem::same`] compares it; None where there is none.
pub fn brainz_id(id: &Option<String>) -> Option<String> {
    id.as_deref().map(str::trim).filter(|i| !i.is_empty()).map(str::to_ascii_lowercase)
}

impl OneItem for Song {
    fn held(&self, source: SourceKind) -> SourceKind {
        if self.is_provider() { SourceKind::Service } else { source }
    }

    /// The same MusicBrainz recording, and never two; without one on both, one file ([`file_ending`]), or
    /// the same title, artist and album, each given, with lengths known and at most [`SAME_LENGTH_S`] apart.
    fn same(&self, other: &Song) -> bool {
        brainz(&self.music_brainz_id, &other.music_brainz_id).unwrap_or_else(|| {
            let tags = alike(&self.title, &other.title)
                && alike(&self.artist, &other.artist)
                && alike(&self.album, &other.album)
                && self.duration > 0
                && other.duration > 0
                && self.duration.abs_diff(other.duration) <= SAME_LENGTH_S;
            tags || file_ending(self, other) > 0
        })
    }

    fn likeness(&self) -> String {
        format!("{}\0{}", plain(&self.title), plain(&self.artist))
    }

    fn merge_keys(&self) -> impl Iterator<Item = String> {
        let tags = (self.duration > 0 && !self.title.trim().is_empty() && !self.artist.trim().is_empty() && !self.album.trim().is_empty()).then(|| self.likeness());
        let file = self.path.as_deref().filter(|_| self.size > 0).and_then(|path| folders(path).next()).map(|name| format!("{}\0{}", self.size, String::from_utf8_lossy(name)));
        tags.into_iter().chain(brainz_id(&self.music_brainz_id)).chain(file)
    }

    const INDEXED: bool = true;

    fn tag_key(&self) -> Option<String> {
        if self.duration == 0 { return None; }
        tag_key(&[&self.title, &self.artist, &self.album])
    }

    fn music_brainz(&self) -> Option<String> {
        brainz_id(&self.music_brainz_id)
    }

    fn file_key(&self) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if self.size == 0 {
            return None;
        }
        // Avoid comparing every pair of equal-sized files. A hash collision only
        // adds a candidate, as file_ending still checks the exact path components.
        let name = folders(self.path.as_deref()?).next()?;
        let mut key = DefaultHasher::new();
        (self.size, name).hash(&mut key);
        Some(key.finish())
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn source(&self) -> &Option<String> {
        &self.source
    }

}

/// How many folders at the end of two songs' paths, the file's name among them, are the same: a server
/// gives a path within its library, under a name of its own for the library's folder (gonic's), a device
/// the whole. 0 unless both songs say the same size and format, which one file has, and come from two
/// sources: a server that splits a CUE sheet gives each of its tracks the file's path and size.
pub fn file_ending(a: &Song, b: &Song) -> usize {
    if a.source == b.source || a.size == 0 || a.size != b.size || !a.suffix.eq_ignore_ascii_case(&b.suffix) {
        return 0;
    }
    let (Some(a), Some(b)) = (a.path.as_deref(), b.path.as_deref()) else { return 0 };
    folders(a).zip(folders(b)).take_while(|(a, b)| a == b).count()
}

fn folders(path: &str) -> impl Iterator<Item = &[u8]> {
    path.as_bytes().rsplit(|&b| b == b'/' || b == b'\\').filter(|f| !f.is_empty())
}

impl OneItem for Album {
    fn held(&self, source: SourceKind) -> SourceKind {
        if self.is_provider() { SourceKind::Service } else { source }
    }

    /// The same MusicBrainz release; without one on both, the same name and artist, and the same year
    /// and number of songs where both say them.
    fn same(&self, other: &Album) -> bool {
        let agree = |a: u32, b: u32| a == 0 || b == 0 || a == b;
        brainz(&self.music_brainz_id, &other.music_brainz_id).unwrap_or_else(|| {
            alike(&self.name, &other.name) && alike(&self.artist, &other.artist) && agree(self.year, other.year) && agree(self.song_count, other.song_count)
        })
    }

    fn likeness(&self) -> String {
        format!("{}\0{}", plain(&self.name), plain(&self.artist))
    }

    fn merge_keys(&self) -> impl Iterator<Item = String> {
        std::iter::once(self.likeness()).chain(brainz_id(&self.music_brainz_id))
    }

    const INDEXED: bool = true;

    fn tag_key(&self) -> Option<String> {
        tag_key(&[&self.name, &self.artist])
    }

    fn music_brainz(&self) -> Option<String> {
        brainz_id(&self.music_brainz_id)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn source(&self) -> &Option<String> {
        &self.source
    }

}

impl OneItem for Artist {
    fn held(&self, source: SourceKind) -> SourceKind {
        if self.is_external { SourceKind::Service } else { source }
    }

    /// The same name.
    fn same(&self, other: &Artist) -> bool {
        alike(&self.name, &other.name)
    }

    fn likeness(&self) -> String {
        plain(&self.name)
    }

    const INDEXED: bool = true;

    fn tag_key(&self) -> Option<String> {
        (!self.name.trim().is_empty()).then(|| plain(&self.name))
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn source(&self) -> &Option<String> {
        &self.source
    }

}

impl OneItem for Playlist {
    fn held(&self, source: SourceKind) -> SourceKind {
        source
    }

    /// Never: a source's playlists stay its own.
    fn same(&self, _: &Playlist) -> bool {
        false
    }

    fn likeness(&self) -> String {
        plain(&self.name)
    }

    fn merge_keys(&self) -> impl Iterator<Item = String> {
        std::iter::empty()
    }

    const INDEXED: bool = true;

    fn tag_key(&self) -> Option<String> {
        None
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn source(&self) -> &Option<String> {
        &self.source
    }

}

/// Almost every key names just one position. Allocate a list only for ties.
enum Positions {
    One(usize),
    Many(Vec<usize>),
}

impl Positions {
    fn push(&mut self, at: usize) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, at]),
            Self::Many(positions) => positions.push(at),
        }
    }

    fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(at) => std::slice::from_ref(at),
            Self::Many(positions) => positions,
        }
    }
}

/// Candidate positions for every way two items can be the same. A hit is never enough
/// on its own: the caller checks OneItem::same, including conflicting recording IDs.
#[derive(Default)]
pub struct Candidates {
    tags: HashMap<String, Positions>,
    brainz: HashMap<String, Positions>,
    files: HashMap<u64, Positions>,
}

impl Candidates {
    pub fn add<T: OneItem>(&mut self, item: &T, at: usize) {
        if !T::INDEXED {
            return;
        }
        if let Some(tags) = item.tag_key() {
            self.tags.entry(tags).and_modify(|p| p.push(at)).or_insert(Positions::One(at));
        }
        if let Some(id) = item.music_brainz() {
            self.brainz.entry(id).and_modify(|p| p.push(at)).or_insert(Positions::One(at));
        }
        if let Some(file) = item.file_key() {
            self.files.entry(file).and_modify(|p| p.push(at)).or_insert(Positions::One(at));
        }
    }

    /// A position may match several keys. Take the earliest match or deduplicate before counting.
    pub fn positions(&self, item: &impl OneItem) -> impl Iterator<Item = usize> + '_ {
        let tags = item.tag_key().and_then(|tags| self.tags.get(&tags));
        let brainz = item.music_brainz().and_then(|id| self.brainz.get(&id));
        let file = item.file_key().and_then(|file| self.files.get(&file));
        tags.into_iter().chain(brainz).chain(file).flat_map(Positions::as_slice).copied()
    }
}

/// The sources' items as one list, in the sources' order: an item another source has already listed
/// shows once, as the copy of a server's library over a device's over a service's ([`SourceKind`]),
/// else the first listed, in the place the first took.
pub fn merged<T: OneItem>(lists: Vec<Sourced<Vec<T>>>) -> Vec<T> {
    let mut result = ListMerge::new(Vec::new(), None);
    for list in lists {
        for item in list.items {
            result.show(item.held(list.kind), item);
        }
    }
    result.shown.into_iter().map(|(_, item)| item).collect()
}

/// How a list of albums in `sort`'s order compares two albums of different sources: None where only
/// each source knows its order (shuffled, recently played, favorites), so their lists take turns.
pub fn album_order(sort: AlbumSort) -> Option<fn(&Album, &Album) -> Ordering> {
    fn by_name(a: &Album, b: &Album) -> Ordering {
        nori_db::natural_cmp(&a.name, &b.name)
    }
    fn by_artist(a: &Album, b: &Album) -> Ordering {
        nori_db::natural_cmp(&a.artist, &b.artist).then_with(|| by_name(a, b))
    }
    fn newest(a: &Album, b: &Album) -> Ordering {
        b.created.cmp(&a.created)
    }
    fn most_played(a: &Album, b: &Album) -> Ordering {
        b.play_count.cmp(&a.play_count)
    }
    fn by_year(a: &Album, b: &Album) -> Ordering {
        b.year_day().cmp(&a.year_day()).then_with(|| by_name(a, b))
    }
    fn new_releases(a: &Album, b: &Album) -> Ordering {
        b.released_day().cmp(&a.released_day()).then_with(|| b.created.cmp(&a.created)).then_with(|| by_name(a, b))
    }
    match sort {
        AlbumSort::ByName | AlbumSort::ByGenre => Some(by_name),
        AlbumSort::ByArtist | AlbumSort::ArtistRows => Some(by_artist),
        AlbumSort::Newest => Some(newest),
        AlbumSort::Frequent => Some(most_played),
        AlbumSort::ByYear => Some(by_year),
        AlbumSort::NewReleases => Some(new_releases),
        AlbumSort::Recent | AlbumSort::Random | AlbumSort::Starred => None,
    }
}

/// One source's part of a [`ListMerge`]: its items read but not shown yet, the ids it gave, how many
/// it was asked for, and whether it has no more.
struct Lane<T> {
    kind: SourceKind,
    waiting: VecDeque<T>,
    given: HashSet<String>,
    asked: u32,
    ended: bool,
    /// When it could not be read, ms: it waits for [`ListMerge::again`].
    out: Option<i64>,
}

/// A list read across sources a page at a time, in the list's order: each source is read on from where
/// it stopped, and the next item shown is the first in `order` among the sources' next ones (ties to
/// the earlier source), or with no order the next source's in turn. An item one shown already is
/// ([`merged`]'s rule) shows once.
pub struct ListMerge<T> {
    lanes: Vec<Lane<T>>,
    order: Option<fn(&T, &T) -> Ordering>,
    shown: Vec<(SourceKind, T)>,
    candidates: Candidates,
    turn: usize,
}

impl<T: OneItem> ListMerge<T> {
    /// A list over sources holding `kinds`, in their order.
    pub fn new(kinds: Vec<SourceKind>, order: Option<fn(&T, &T) -> Ordering>) -> Self {
        let lanes = kinds.into_iter().map(|kind| Lane { kind, waiting: VecDeque::new(), given: HashSet::new(), asked: 0, ended: false, out: None }).collect();
        ListMerge { lanes, order, shown: Vec::new(), candidates: Candidates::default(), turn: 0 }
    }

    /// The source to read before items up to `upto` can show, and the offset to read it from; None once
    /// they show or every source has ended.
    pub fn wants(&mut self, upto: usize) -> Option<(usize, u32)> {
        loop {
            if self.shown.len() >= upto {
                return None;
            }
            if let Some(at) = self.lanes.iter().position(|l| l.waiting.is_empty() && !l.ended && l.out.is_none()) {
                return Some((at, self.lanes[at].asked));
            }
            let at = self.next()?;
            let item = self.lanes[at].waiting.pop_front().expect("next has an item");
            let held = item.held(self.lanes[at].kind);
            self.show(held, item);
        }
    }

    /// Source `at`'s items from where it was read up to, `size` asked: fewer means it has no more, and
    /// so does a page with nothing it had not given before (a server answering every offset alike).
    pub fn got(&mut self, at: usize, items: Vec<T>, size: u32) {
        let lane = &mut self.lanes[at];
        let read = items.len() as u32;
        let new: Vec<T> = items.into_iter().filter(|i| lane.given.insert(i.id().to_string())).collect();
        lane.ended = read < size || new.is_empty();
        lane.asked += read;
        lane.waiting.extend(new);
    }

    /// Source `at` could not be read at `now_ms`: the list goes on without it until [`ListMerge::again`].
    pub fn failed(&mut self, at: usize, now_ms: i64) {
        self.lanes[at].out = Some(now_ms);
    }

    /// Whether a source is left out for now: a page that comes short is not the list's end.
    pub fn away(&self) -> bool {
        self.lanes.iter().any(|l| l.out.is_some())
    }

    /// The sources that failed at `until_ms` or before are asked again as the list goes on; their items then
    /// follow those shown.
    pub fn again(&mut self, until_ms: i64) {
        self.lanes.iter_mut().filter(|l| l.out.is_some_and(|at| at <= until_ms)).for_each(|l| l.out = None);
    }

    /// Items `from..from + n`, as far as they show.
    pub fn page(&self, from: usize, n: usize) -> Vec<T> {
        self.shown.iter().skip(from).take(n).map(|(_, i)| i.clone()).collect()
    }

    /// The source whose next item shows next; None when none has one.
    fn next(&mut self) -> Option<usize> {
        let ready = |l: &Lane<T>| !l.waiting.is_empty();
        let at = match self.order {
            Some(order) => (0..self.lanes.len()).filter(|&i| ready(&self.lanes[i])).min_by(|&a, &b| order(&self.lanes[a].waiting[0], &self.lanes[b].waiting[0]).then(a.cmp(&b)))?,
            None => {
                let n = self.lanes.len();
                let at = (0..n).map(|k| (self.turn + k) % n).find(|&i| ready(&self.lanes[i]))?;
                self.turn = (at + 1) % n;
                at
            }
        };
        Some(at)
    }

    /// `item` shown after the others, unless one shown is the same: then the listener's own copy stays.
    fn show(&mut self, held: SourceKind, item: T) {
        let same = if T::INDEXED {
            self.candidates.positions(&item).filter(|&i| self.shown[i].1.same(&item)).min()
        } else {
            self.shown.iter().position(|(_, shown)| shown.same(&item))
        };
        match same {
            Some(i) if held < self.shown[i].0 => {
                // A preferred copy can have a different title or file. The old keys are
                // harmless because every candidate is checked against the current item.
                self.candidates.add(&item, i);
                self.shown[i] = (held, item);
            }
            Some(_) => {}
            None => {
                self.candidates.add(&item, self.shown.len());
                self.shown.push((held, item));
            }
        }
    }
}

/// The sources' search results as one: each kind of item [`merged`]; a source's playlists stay its own.
pub fn merged_found(found: Vec<Sourced<SearchResult>>) -> SearchResult {
    let mut parts: (Vec<_>, Vec<_>, Vec<_>) = Default::default();
    let mut playlists = Vec::new();
    for f in found {
        parts.0.push(Sourced { kind: f.kind, items: f.items.artists });
        parts.1.push(Sourced { kind: f.kind, items: f.items.albums });
        parts.2.push(Sourced { kind: f.kind, items: f.items.songs });
        playlists.extend(f.items.playlists);
    }
    SearchResult { artists: merged(parts.0), albums: merged(parts.1), songs: merged(parts.2), playlists }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::ReleaseDate;
    use SourceKind::*;

    fn song(id: &str, title: &str, artist: &str, album: &str, duration: u32) -> Song {
        Song { id: id.into(), title: title.into(), artist: artist.into(), album: album.into(), duration, ..Default::default() }
    }

    fn ids(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn tag_candidates_preserve_normalization_and_every_duplicate() {
        let local = song("a", " \tRock\u{b}  'n'\r\nRoll ", " ΟΣ\u{a0}İ ", "I’m Here", 100);
        let server = song("b", "rock 'n' roll", "ος i\u{307}", "i'm here", 101);
        assert!(local.same(&server));
        assert_eq!(local.tag_key(), server.tag_key());
        let mut candidates = Candidates::default();
        for n in 0..3 {
            candidates.add(&local, n);
            assert!(candidates.positions(&server).eq(0..=n));
        }
        let blank = song("blank", " \u{b}\t", "artist", "album", 100);
        assert!(blank.tag_key().is_none());
        assert!(!blank.same(&blank));
    }

    #[test]
    fn songs_are_one_only_on_an_exact_match() {
        let base = song("a", "Teardrop", "Massive Attack", "Mezzanine", 330);
        let brainz = |s: &Song, id: &str| Song { music_brainz_id: Some(id.into()), ..s.clone() };
        for (other, same, why) in [
            (song("b", " teardrop ", "MASSIVE  ATTACK", "mezzanine", 331), true, "case and spaces"),
            (song("b", "Teardrop", "Massive Attack", "Mezzanine", 332), true, "two seconds apart"),
            (song("b", "Teardrop", "Massive Attack", "Mezzanine", 333), false, "three seconds apart"),
            (song("b", "Teardrop", "Massive Attack", "Mezzanine", 0), false, "a length not known"),
            (song("b", "Teardrop (Live)", "Massive Attack", "Mezzanine", 330), false, "another version"),
            (song("b", "Teardrop", "Massive Attack feat. Liz Fraser", "Mezzanine", 330), false, "other artists"),
            (song("b", "Teardrop", "Massive Attack", "Mezzanine (Deluxe)", 330), false, "another album"),
            (song("b", "Teardrop", "Massive Attack", "", 330), false, "an album not known"),
        ] {
            assert_eq!(base.same(&other), same, "{why}");
            assert_eq!(other.same(&base), same, "{why}, either way");
        }
        assert!(brainz(&base, "mb-1").same(&brainz(&song("b", "Tear Drop", "Massive Attack", "", 0), "MB-1")), "one recording, whatever the tags");
        assert!(!brainz(&base, "x").same(&brainz(&base, "y")), "two recordings, whatever the tags");
        assert!(brainz(&base, "x").same(&base), "one id alone settles nothing: the tags do");
        assert!(!song("a", "", "", "", 1).same(&song("b", "", "", "", 1)), "nothing said is no match");
    }

    #[test]
    fn songs_are_one_file_by_the_end_of_their_paths() {
        let file = |path: &str, size: u64, suffix: &str| Song { path: Some(path.into()), size, suffix: suffix.into(), source: Some("local".into()), ..song("f", "Untitled", "", "", 0) };
        let server = Song { source: Some("nd".into()), ..file("Massive Attack/Mezzanine/01 Angel.flac", 1000, "flac") };
        for (other, ending, why) in [
            (file("/home/u/Music/Massive Attack/Mezzanine/01 Angel.flac", 1000, "FLAC"), 3, "its whole path"),
            (file("C:\\Music\\Massive Attack\\Mezzanine\\01 Angel.flac", 1000, "flac"), 3, "Windows' folders"),
            (file("/m/Other/Mezzanine/01 Angel.flac", 1000, "flac"), 2, "the folders at the end alone"),
            (file("/m/Big Massive Attack/Mezzanine/01 Angel.flac", 1000, "flac"), 2, "by whole folders"),
            (file("01 Angel.flac", 1000, "flac"), 1, "its name alone, either way"),
            (file("/m/Massive Attack/Mezzanine/1 Angel.flac", 1000, "flac"), 0, "another name"),
            (file("/m/Massive Attack/Mezzanine/01 Angel.flac", 1001, "flac"), 0, "another size"),
            (file("/m/Massive Attack/Mezzanine/01 Angel.flac", 1000, "mp3"), 0, "another format"),
        ] {
            assert_eq!(file_ending(&server, &other), ending, "{why}");
            assert_eq!(server.same(&other), ending > 0, "{why}");
        }
        // gonic names a library's folder its own way: "aleph" for the folder "musica".
        let gonic = Song { path: Some("aleph/unsorted/2019/Arca/08 Mother.mp3".into()), suffix: "mp3".into(), ..server.clone() };
        assert_eq!(file_ending(&gonic, &file("/home/u/sync/aleph/musica/unsorted/2019/Arca/08 Mother.mp3", 1000, "mp3")), 4);
        let recording = |id: &str, s: &Song| Song { music_brainz_id: Some(id.into()), ..s.clone() };
        let whole = file("/home/u/Music/Massive Attack/Mezzanine/01 Angel.flac", 1000, "flac");
        assert!(!recording("r1", &server).same(&recording("r2", &whole)), "two recordings, though one file");
        assert!(recording("r1", &server).same(&whole), "one file, one recording said");
        let track = |id: &str| Song { id: id.into(), ..server.clone() };
        assert!(!track("t1").same(&track("t2")), "two tracks of one source's CUE sheet");
        assert_eq!(file_ending(&Song { source: Some("nd".into()), ..file("a.flac", 0, "flac") }, &file("a.flac", 0, "flac")), 0, "a size not known");
    }

    #[test]
    fn albums_and_artists_are_one_on_an_exact_match() {
        let album = |name: &str, year: u32, songs: u32| Album { name: name.into(), artist: "Air".into(), year, song_count: songs, ..Default::default() };
        assert!(album("Moon Safari", 1998, 10).same(&album("moon safari", 0, 10)), "a year not said");
        assert!(!album("Moon Safari", 1998, 10).same(&album("Moon Safari", 2018, 10)), "a reissue");
        assert!(!album("Moon Safari", 1998, 10).same(&album("Moon Safari", 1998, 12)), "more songs");
        let artist = |name: &str| Artist { name: name.into(), ..Default::default() };
        assert!(artist("Air").same(&artist(" air")));
        assert!(!artist("Air").same(&artist("Air France")));
    }

    #[test]
    fn the_listeners_own_copy_shows_where_two_are_one() {
        let own = song("nd", "Teardrop", "Massive Attack", "Mezzanine", 330);
        let theirs = song("yt", "Teardrop", "Massive Attack", "Mezzanine", 331);
        let other = song("yt2", "Angel", "Massive Attack", "Mezzanine", 380);
        let fetched = Song { id: "ext-1".into(), ..own.clone() };
        let list = |kind, songs: &[&Song]| Sourced { kind, items: songs.iter().map(|s| (*s).clone()).collect() };
        assert_eq!(ids(&merged(vec![list(Service, &[&theirs, &other]), list(Library, &[&own])])), ["nd", "yt2"], "the library's, where the service's stood");
        assert_eq!(ids(&merged(vec![list(Library, &[&own]), list(Service, &[&theirs])])), ["nd"]);
        assert_eq!(ids(&merged(vec![list(Service, &[&theirs]), list(Service, &[&own])])), ["yt"], "alike: the first");
        assert_eq!(ids(&merged(vec![list(Service, &[&theirs]), list(Library, &[&fetched])])), ["yt"], "a server's provider song is the service's");
        let near = song("yt3", "Teardrop", "Massive Attack", "Mezzanine", 340);
        assert_eq!(ids(&merged(vec![list(Library, &[&own]), list(Service, &[&near])])), ["nd", "yt3"], "not exact: both");
        let file = song("local-1", "Teardrop", "Massive Attack", "Mezzanine", 330);
        assert_eq!(ids(&merged(vec![list(Device, &[&file]), list(Library, &[&own])])), ["nd"], "a server's over a device's");
        assert_eq!(ids(&merged(vec![list(Service, &[&theirs]), list(Device, &[&file])])), ["local-1"], "a device's over a service's");
    }

    #[test]
    fn merged_lists_find_changed_tags_and_keep_the_first_matching_position() {
        let file = Song { path: Some("home/song.flac".into()), size: 77, source: Some("files".into()), ..song("f", "File", "A", "B", 300) };
        let server = Song { source: Some("nd".into()), title: "Server".into(), id: "s".into(), music_brainz_id: Some("Recording".into()), ..file.clone() };
        let alt = Song { music_brainz_id: Some("recording".into()), ..song("a", "Different", "X", "Y", 301) };
        let other = Song { music_brainz_id: Some("other".into()), id: "b".into(), ..server.clone() };
        let songs = merged(vec![Sourced { kind: Device, items: vec![file] }, Sourced { kind: Library, items: vec![server, alt, other] }]);
        assert_eq!(ids(&songs), ["s", "b"]);
    }

    /// A list across sources is read a page at a time, each source on from where it stopped: in the list's
    /// order where both know it, else taking turns; an album both have shows once, the library's.
    #[test]
    fn lists_merge_in_order_a_page_at_a_time() {
        let album = |id: &str, name: &str| Album { id: id.into(), name: name.into(), artist: "A".into(), ..Default::default() };
        let library = [album("l1", "Alpha"), album("l2", "Delta"), album("l3", "Echo")];
        let service = [album("s1", "Bravo"), album("s2", "Delta"), album("s3", "Foxtrot")];
        let pages = |order, size: usize, n: usize| {
            let mut m = ListMerge::new(vec![Library, Service], order);
            let mut reads = Vec::new();
            let mut shown = Vec::new();
            for page in 0..n {
                let upto = (page + 1) * size;
                while let Some((at, from)) = m.wants(upto) {
                    reads.push((at, from));
                    let list = if at == 0 { &library } else { &service };
                    m.got(at, list.iter().skip(from as usize).take(size).cloned().collect(), size as u32);
                }
                shown.push(m.page(page * size, size).iter().map(|a| a.id.clone()).collect::<Vec<_>>());
            }
            (shown, reads)
        };
        let (shown, reads) = pages(album_order(AlbumSort::ByName), 2, 3);
        assert_eq!(shown, [vec!["l1", "s1"], vec!["l2", "l3"], vec!["s3"]], "Delta once, the library's");
        assert_eq!(reads, [(0, 0), (1, 0), (0, 2), (1, 2)], "each source read on from where it stopped, until a short page ends it");
        let (shown, _) = pages(album_order(AlbumSort::Random), 3, 2);
        assert_eq!(shown, [vec!["l1", "s1", "l2"], vec!["l3", "s3"]], "no order: turns, the service's Delta its library twin");
    }

    /// By year, sources merge by the whole release date (#502), one that says the year alone after those with a date.
    #[test]
    fn sources_merge_by_release_date() {
        let album = |id: &str, month: Option<u8>| Album {
            id: id.into(), name: id.into(), year: 2001, release_date: month.map(|m| ReleaseDate { year: 2001, month: Some(m), day: Some(1) }), ..Default::default()
        };
        let mut m = ListMerge::new(vec![Library, Service], album_order(AlbumSort::ByYear));
        m.got(0, vec![album("november", Some(11)), album("march", Some(3))], 3);
        m.got(1, vec![album("december", Some(12)), album("june", Some(6)), album("a year", None)], 4);
        assert!(m.wants(5).is_none());
        assert_eq!(m.page(0, 5).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["december", "november", "june", "march", "a year"]);

        let released = |id: &str, year: u32, rel: Option<(u32, Option<u8>, Option<u8>)>, orig: Option<(u32, Option<u8>, Option<u8>)>, created: &str| Album {
            id: id.into(),
            name: id.into(),
            year,
            release_date: rel.map(|(y, m, d)| ReleaseDate { year: y, month: m, day: d }),
            original_release_date: orig.map(|(y, m, d)| ReleaseDate { year: y, month: m, day: d }),
            created: Some(created.into()),
            ..Default::default()
        };
        let mut nr = ListMerge::new(vec![Library, Service], album_order(AlbumSort::NewReleases));
        nr.got(0, vec![
            released("new-lib", 2026, Some((2026, Some(3), Some(10))), None, "2026-03-10T00:00:00Z"),
            released("reissue", 2026, Some((2026, Some(5), Some(1))), Some((1973, Some(3), Some(1))), "2026-05-01T00:00:00Z"),
        ], 3);
        nr.got(1, vec![
            released("new-svc", 2026, Some((2026, Some(4), Some(1))), Some((2026, None, None)), "2026-04-01T00:00:00Z"),
            released("year-only", 2026, None, None, "2026-02-01T00:00:00Z"),
        ], 3);
        assert!(nr.wants(4).is_none());
        assert_eq!(nr.page(0, 4).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["new-svc", "new-lib", "year-only", "reissue"]);
    }

    /// A source that answers every offset with the same page ends there: the list still ends.
    #[test]
    fn a_source_repeating_its_page_ends() {
        let album = |id: &str, name: &str| Album { id: id.into(), name: name.into(), artist: "A".into(), ..Default::default() };
        let repeated = [album("r1", "Alpha"), album("r2", "Bravo")];
        let short = [album("s1", "Charlie")];
        let mut m = ListMerge::new(vec![Library, Service], album_order(AlbumSort::ByName));
        let mut reads = 0;
        while let Some((at, _)) = m.wants(4) {
            reads += 1;
            assert!(reads < 10, "still reading");
            let page: Vec<Album> = if at == 0 { repeated.to_vec() } else { short.to_vec() };
            m.got(at, page, 2);
        }
        assert_eq!(m.page(0, 4).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["r1", "r2", "s1"]);
    }

    /// [`merged`] as it was: each item compared with every one shown.
    fn merged_by_walk<T: OneItem>(lists: Vec<Sourced<Vec<T>>>) -> Vec<T> {
        let mut shown: Vec<(SourceKind, T)> = Vec::new();
        for list in lists {
            for item in list.items {
                let held = item.held(list.kind);
                match shown.iter_mut().find(|(_, s)| s.same(&item)) {
                    Some(kept) if held < kept.0 => *kept = (held, item),
                    Some(_) => {}
                    None => shown.push((held, item)),
                }
            }
        }
        shown.into_iter().map(|(_, item)| item).collect()
    }

    #[test]
    fn merging_by_keys_keeps_what_a_walk_through_all_kept() {
        fn both<T: OneItem + PartialEq + std::fmt::Debug>(lists: &[(SourceKind, Vec<T>)], why: &str) {
            let sourced = || lists.iter().map(|(kind, items)| Sourced { kind: *kind, items: items.clone() }).collect::<Vec<_>>();
            assert_eq!(merged(sourced()), merged_by_walk(sourced()), "{why}");
        }
        let brainz = |s: Song, id: &str| Song { music_brainz_id: Some(id.into()), ..s };
        let file = |s: Song, source: &str, path: &str| Song { source: Some(source.into()), path: Some(path.into()), size: 9, suffix: "flac".into(), ..s };
        let songs = [
            (Service, vec![song("s1", "Angel", "Massive Attack", "Mezzanine", 380), brainz(song("s2", "Tear Drop (Live)", "MA", "", 0), "mb-1"), song("s3", "", "", "", 1), song("s4", "", "", "", 1)]),
            (Device, vec![file(song("d1", "angel", "MASSIVE ATTACK", "mezzanine", 381), "local", "/m/A/01.flac"), song("d2", "Angel", "Massive Attack", "Mezzanine", 390)]),
            // One recording by its id though its tags differ, taking the service's place; one file under
            // other tags.
            (Library, vec![brainz(song("l1", "Teardrop", "Massive Attack", "Mezzanine", 330), "MB-1"), file(song("l2", "Untitled", "", "", 0), "nd", "A/01.flac")]),
            // Alike only the tags of the copy that took the place.
            (Service, vec![song("s5", "Teardrop", "Massive Attack", "Mezzanine", 331)]),
        ];
        both(&songs, "songs");
        assert_eq!(ids(&merged(songs.iter().map(|(kind, items)| Sourced { kind: *kind, items: items.clone() }).collect())), ["l2", "l1", "s3", "s4", "d2"], "the server's file over the device's, the recording over the service's");
        // A mix of near and exact copies from three sources.
        let mut seed = 7u64;
        let mut pick = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mixed: Vec<(SourceKind, Vec<Song>)> = [Service, Device, Library]
            .into_iter()
            .enumerate()
            .map(|(at, kind)| {
                let items = (0..150)
                    .map(|k| Song {
                        id: format!("{at}-{k}"),
                        title: ["Angel", "angel ", "Teardrop", ""][pick(4) as usize].into(),
                        artist: ["Massive Attack", "MASSIVE  ATTACK", ""][pick(3) as usize].into(),
                        album: ["Mezzanine", ""][pick(2) as usize].into(),
                        duration: [0, 330, 331, 335][pick(4) as usize],
                        music_brainz_id: [None, Some("r1"), Some("R2")][pick(3) as usize].map(Into::into),
                        source: Some(format!("source {at}")),
                        size: pick(3),
                        suffix: "flac".into(),
                        path: Some(["A/01.flac", "/m/A/01.flac", "B/02.flac"][pick(3) as usize].into()),
                        ..Default::default()
                    })
                    .collect();
                (kind, items)
            })
            .collect();
        both(&mixed, "a mix of copies");
        let album = |id: &str, name: &str, year: u32| Album { id: id.into(), name: name.into(), artist: "Air".into(), year, ..Default::default() };
        let brainz_album = |a: Album, id: &str| Album { music_brainz_id: Some(id.into()), ..a };
        both(&[(Service, vec![album("s1", "Moon Safari", 1998), album("s2", "Talkie Walkie", 0)]), (Library, vec![brainz_album(album("l1", "Moon Safari (Deluxe)", 2018), "r1"), album("l2", "moon safari", 0), album("l3", "Moon Safari", 2018)]), (Service, vec![brainz_album(album("s3", "Other", 1), "R1")])], "albums");
        let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
        both(&[(Service, vec![artist("s1", "Air"), artist("s2", ""), artist("s3", "")]), (Device, vec![artist("d1", " air "), artist("d2", "Air France")]), (Library, vec![artist("l1", "AIR"), artist("l2", "")])], "artists");
    }

    #[test]
    fn file_matches_without_shared_tags_still_work_for_custom_items() {
        #[derive(Clone)]
        struct Track {
            title: &'static str,
            file: &'static str,
        }
        impl OneItem for Track {
            fn held(&self, source: SourceKind) -> SourceKind { source }
            fn same(&self, other: &Self) -> bool { self.file == other.file }
            fn likeness(&self) -> String { self.title.to_owned() }
            fn id(&self) -> &str { self.title }
            fn source(&self) -> &Option<String> { &None }
        }
        let lists = vec![
            Sourced { kind: Device, items: vec![Track { title: "Local", file: "01.flac" }] },
            Sourced { kind: Library, items: vec![Track { title: "Server", file: "01.flac" }] },
        ];
        let result = merged(lists);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].title, "Server");
    }

    #[test]
    fn a_long_list_merges_without_comparing_every_pair() {
        // A library's artists from two sources: comparing each with all those before took minutes.
        thread_local!(static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
        #[derive(Clone)]
        struct Counted(Artist);
        impl OneItem for Counted {
            fn held(&self, source: SourceKind) -> SourceKind {
                self.0.held(source)
            }
            fn same(&self, other: &Self) -> bool {
                COMPARED.set(COMPARED.get() + 1);
                self.0.same(&other.0)
            }
            const INDEXED: bool = true;
            fn likeness(&self) -> String {
                self.0.likeness()
            }
            fn id(&self) -> &str {
                self.0.id()
            }
            fn source(&self) -> &Option<String> {
                self.0.source()
            }
        }
        let artists = |source: &str, from: usize| (from..from + 2000).map(|k| Counted(Artist { id: format!("{source}{k}"), name: format!("Artist {k}"), ..Default::default() })).collect();
        let v = merged(vec![Sourced { kind: Library, items: artists("l", 0) }, Sourced { kind: Device, items: artists("d", 1000) }]);
        assert_eq!(v.len(), 3000);
        assert_eq!(COMPARED.get(), 1000, "only the artists both have");
    }

    #[test]
    fn merged_finds_the_first_match_and_tracks_the_current_copy() {
        let first = Song { music_brainz_id: Some(" MB-1 ".into()), ..song("a", "One", "A", "B", 300) };
        let second = song("b", "Two", "A", "B", 300);
        // The device copy matches the second song by tags but the first by recording.
        let device = Song {
            source: Some("local".into()), music_brainz_id: Some("mb-1".into()), path: Some(r"C:\Music\01.flac".into()), size: 100, suffix: "FLAC".into(),
            ..song("file", "Two", "A", "B", 300)
        };
        // Its file is now a match, and once the server replaces it the old recording no longer is.
        let server = Song { path: Some("Music/01.flac".into()), size: 100, suffix: "flac".into(), ..song("server", "", "", "", 0) };
        let again = Song { id: "again".into(), ..first.clone() };
        let result = merged(vec![
            Sourced { kind: Service, items: vec![first, second] },
            Sourced { kind: Device, items: vec![device] },
            Sourced { kind: Library, items: vec![server, again] },
        ]);
        assert_eq!(ids(&result), ["server", "b", "again"]);
    }

    #[test]
    fn merged_albums_find_releases_even_with_different_names() {
        let release = |name: &str, id: &str| Album { name: name.into(), artist: "Air".into(), music_brainz_id: Some(id.into()), ..Default::default() };
        let result = merged(vec![
            Sourced { kind: Service, items: vec![release("Moon Safari", "A"), release("Moon Safari", "B")] },
            Sourced { kind: Library, items: vec![release("Moon Safari (Deluxe)", " a ")] },
        ]);
        assert_eq!(result.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Moon Safari (Deluxe)", "Moon Safari"]);
    }

    #[test]
    fn search_results_merge_by_kind_and_keep_each_sources_playlists() {
        let found = |song: Song, playlist: &str| SearchResult { songs: vec![song], playlists: vec![nori_model::Playlist { id: playlist.into(), ..Default::default() }], ..Default::default() };
        let one = merged_found(vec![
            Sourced { kind: Service, items: found(song("yt", "Angel", "Massive Attack", "Mezzanine", 380), "p1") },
            Sourced { kind: Library, items: found(song("nd", "Angel", "Massive Attack", "Mezzanine", 379), "p2") },
        ]);
        assert_eq!(ids(&one.songs), ["nd"]);
        assert_eq!(one.playlists.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p1", "p2"]);
    }
}
