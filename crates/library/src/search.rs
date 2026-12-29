//! Search results ranked once per answer, and the search screen's state: which of them the Library switch
//! grays (the providers' items, `isExternal`).

use std::cmp::Reverse;
use std::collections::HashSet;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) use nori_model::letters::fold;
use nori_model::letters::{is_apostrophe, is_filler, song_words, telling_words};
use nori_model::{is_provider_id, Album, Playlist, SearchResult, Song};

/// No song, album, artist or playlist.
pub fn found_nothing(r: &SearchResult) -> bool {
    r.songs.is_empty() && r.albums.is_empty() && r.artists.is_empty() && r.playlists.is_empty()
}

/// `r` has something not in the library yet: a provider's (`isExternal`, a provider playlist's id), which
/// every client marks with the cloud.
fn has_outside_library(r: &SearchResult) -> bool {
    r.songs.iter().any(|s| s.is_external) || r.albums.iter().any(|a| a.is_external) || r.artists.iter().any(|a| a.is_external) || r.playlists.iter().any(|p| is_provider_id(&p.id))
}

/// The first of each item, told apart by `key`.
pub fn distinct<T, K: Hash + Eq>(list: impl IntoIterator<Item = T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter().filter(|x| seen.insert(key(x))).collect()
}

/// The server's answer to `query` ranked, the first of each repeated id kept (merged provider results
/// repeat ids).
pub fn search_ranked(mut result: SearchResult, query: &str) -> SearchResult {
    keep_first_of_each(&mut result);
    ranked(result, query)
}

/// Drops the repeats of an item, in place: the clients key their rows by source and id.
fn keep_first_of_each(result: &mut SearchResult) {
    // Borrow source and id until we know what to retain. No key strings to clone per row.
    fn keep_first<T: crate::merged::OneItem>(items: &mut Vec<T>) {
        let mut seen = HashSet::with_capacity(items.len());
        let keep: Vec<bool> = items.iter().map(|item| seen.insert((item.source(), item.id()))).collect();
        if seen.len() != items.len() {
            let mut keep = keep.into_iter();
            items.retain(|_| keep.next().unwrap());
        }
    }

    keep_first(&mut result.artists);
    keep_first(&mut result.albums);
    keep_first(&mut result.songs);
    keep_first(&mut result.playlists);
}

/// The answer ordered as a music app's search reads: the songs that answer first ([`relevance::arrange`]);
/// the album or artist asked for by name leads its kind; then the top song's artists and album lead the
/// others (the album added when the answer lacks it: a search for a song's title finds singles named so
/// before the record it is on), that artist's other albums next, then albums named as asked. Ties keep the
/// source's order, which a provider such as YouTube ranks by popularity itself.
pub fn ranked(mut r: SearchResult, query: &str) -> SearchResult {
    let mut q = QueryWords::new(query);
    r.playlists.sort_by_cached_key(|p| Reverse(q.playlist_score(&p.name)));
    if q.words.is_empty() {
        r.songs.sort_by_key(|s| Reverse(s.play_count));
        return r;
    }
    let answered = crate::relevance::arrange(&mut r, query);
    answered.prune(&mut r);
    let top = r.songs.first();
    let top_source = top.and_then(|s| s.source.as_deref());
    let top_album = top.and_then(|s| s.album_id.as_deref());
    let is_top_album = |a: &Album| a.source.as_deref() == top_source && top_album == Some(a.id.as_str());
    if let Some(album) = top.filter(|_| !r.albums.iter().any(is_top_album)).and_then(album_of) {
        r.albums.insert(0, album);
    }
    let by_top = |source: &Option<String>, id: &str| {
        !id.is_empty() && source.as_deref() == top_source && top.is_some_and(|s| s.artist_id.as_deref() == Some(id) || s.artists.iter().any(|a| a.id == id))
    };
    r.albums.sort_by_cached_key(|a| {
        let place = match () {
            _ if answered.is_album(a) => 0,
            _ if is_top_album(a) => 1,
            _ if a.artist_id.as_deref().is_some_and(|id| by_top(&a.source, id)) => 2,
            _ if answered.in_album(a) => 3,
            _ => 4,
        };
        (place, Reverse(a.play_count))
    });
    r.artists.sort_by_cached_key(|a| (!answered.is_artist(a), !by_top(&a.source, &a.id), !answered.in_artist(a)));
    r
}

/// `query` with only the words that tell the song, for a server that found nothing: one that wants every word
/// in its tags finds no "Bohemian Rhapsody by Queen (Official Video)". None when it says nothing else.
pub fn plainer(query: &str) -> Option<String> {
    let song = song_words(query);
    let kept: Vec<&str> = query.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']')).filter(|part| {
        let words = nori_model::letters::words(part);
        !words.is_empty() && words.iter().all(|w| song.contains(w))
    }).collect();
    (!kept.is_empty() && kept.len() < query.split_whitespace().count()).then(|| kept.join(" "))
}

/// Playlists whose name matches `query` (accent- and case-insensitive, word-prefix or substring),
/// best matches first while keeping ties in their original order.
pub fn matching_playlists(playlists: Vec<Playlist>, query: &str) -> Vec<Playlist> {
    matching_by_name(playlists, query, |p| &p.name)
}

/// [`matching_playlists`] over anything with a playlist's `name`.
pub fn matching_by_name<T>(playlists: Vec<T>, query: &str, name: impl Fn(&T) -> &str) -> Vec<T> {
    let mut q = QueryWords::new(query);
    if q.words.is_empty() {
        return Vec::new();
    }
    // Only three nonzero scores. Group in source order so each name is scored once.
    let mut exact = Vec::new();
    let mut prefixes = Vec::new();
    let mut substrings = Vec::new();
    for p in playlists {
        match q.playlist_score(name(&p)) {
            3 => exact.push(p),
            2 => prefixes.push(p),
            1 => substrings.push(p),
            _ => {}
        }
    }
    exact.extend(prefixes);
    exact.extend(substrings);
    exact
}

/// The album `song` is on, as far as the song tells it.
fn album_of(song: &Song) -> Option<Album> {
    let id = song.album_id.clone().filter(|id| !id.is_empty() && !song.album.is_empty())?;
    Some(Album {
        id,
        name: song.album.clone(),
        artist: song.artist.clone(),
        artist_id: song.artist_id.clone(),
        cover_art: song.cover_art.clone(),
        year: song.year,
        is_external: song.is_external,
        source: song.source.clone(),
        subtitle: nori_model::lines::album_subtitle(&song.artist, song.year),
        ..Default::default()
    })
}

/// Keep the folded query and reuse one buffer for every candidate on the page.
struct QueryWords {
    words: Vec<String>,
    text: String,
}

impl QueryWords {
    fn new(query: &str) -> Self {
        Self { words: telling_words(query), text: String::new() }
    }

    fn append(&mut self, text: &str) {
        if text.is_ascii() {
            self.text.extend(text.bytes().filter(|&b| !is_apostrophe(b.into())).map(|b| if b.is_ascii_alphanumeric() { b.to_ascii_lowercase() as char } else { ' ' }));
        } else {
            self.text.extend(text.chars().filter(|&c| !is_apostrophe(c)).map(|c| if c.is_alphanumeric() { fold(c) } else { ' ' }));
        }
    }

    fn prefixes(&self) -> bool {
        self.words.iter().all(|q| self.text.split_ascii_whitespace().any(|w| w.starts_with(q.as_str())))
    }

    fn matches(&mut self, title: &str, artist: &str) -> bool {
        self.text.clear();
        self.append(title);
        if !artist.is_empty() {
            self.text.push(' ');
            self.append(artist);
        }
        self.prefixes()
    }

    /// 3 for the same words, 2 for word prefixes, 0 otherwise.
    fn answering(&mut self, name: &str) -> u8 {
        if self.words.is_empty() || !self.matches(name, "") {
            0
        } else if self.text.split_ascii_whitespace().eq(self.words.iter()) || self.text.split_ascii_whitespace().filter(|w| !is_filler(w)).eq(self.words.iter()) {
            3
        } else {
            2
        }
    }

    /// A substring (e.g. "mix" in "Artistmixes") ranks below any word match.
    fn playlist_score(&mut self, name: &str) -> u8 {
        let score = self.answering(name);
        if score > 0 || self.words.is_empty() {
            return score;
        }
        // Query words cannot span punctuation. Reuse the folded words unless a Unicode
        // case conversion may differ from plain() (e.g. Greek final sigma or dotted I).
        if !name.is_ascii() && name.chars().any(|c| !c.is_ascii() && c.to_lowercase().ne([c])) {
            self.text = folded(&crate::merged::plain(name));
        }
        u8::from(self.words.iter().all(|w| self.text.contains(w.as_str())))
    }
}

/// `text` in lower case, its Latin letters without their accents ([`fold`]).
pub(crate) fn folded(text: &str) -> String {
    text.chars().map(fold).collect()
}

/// The server could not be asked and the offline answer stays; `reason` as `SearchSession::failed` gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchFallback {
    pub reason: Option<String>,
}

/// What one plugin found for the query, under its own heading below nori's results.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchGroup {
    /// The plugin's id: a search has one group of each plugin.
    pub plugin: String,
    /// The heading, as the plugin words it.
    pub title: String,
    /// Each kind in the plugin's own order, which is its relevance: never ranked by nori.
    pub result: SearchResult,
}

/// What the search screen shows now.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchView {
    /// What is in the field, as typed.
    pub text: String,
    /// The query that is asked: the text trimmed. Empty for none.
    pub query: String,
    pub answer: SearchShown,
    /// The Library switch is on: what is not in the library yet (the items with the cloud) stays in its
    /// place, grayed.
    pub library_only: bool,
    /// The Library switch is offered: the answer has items not in the library, or it is on.
    pub library_offered: bool,
    /// The kind chips after All, in their order: the kinds the answer shown has.
    pub kinds: Vec<SearchKind>,
    /// The kind chip lit; None for All.
    pub kind: Option<SearchKind>,
    /// How the results page lays out the answer shown ([`search_layout`]); empty while there is none.
    pub layout: SearchLayout,
    /// The kinds the server has another page of ([`PAGED_KINDS`]): the page with that kind's chip picked
    /// asks for it ([`Session::more_to_ask`]) once its end is in sight.
    pub more_to_load: Vec<SearchKind>,
    /// The kind whose next page is being asked: its list ends in a loading row.
    pub loading_more: Option<SearchKind>,
    /// The plugins' results, below the answer whatever its state; none of them empty. With a kind picked,
    /// what they have of it. `kinds`, `layout` and the paging are the answer's alone.
    pub groups: Vec<SearchGroup>,
    /// Higher in each view made. Views reach the screen from several threads: one made before the
    /// view shown is dropped, as it would undo what came since, such as a kind just picked.
    pub turn: u64,
}

/// Where the answer on the search screen stands.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SearchShown {
    /// No query: the recent searches show instead.
    #[default]
    Blank,
    /// The server is being asked. The index or an early provider result can already have matches.
    Asking { index: Option<SearchResult> },
    /// The server could not be asked; the index's answer stays.
    Failed { index: Option<SearchResult>, fallback: SearchFallback },
    /// The server's answer. Empty when only the plugins found something ([`SearchView::groups`]).
    Found { result: SearchResult },
    /// The server answered with nothing, and no plugin has found anything.
    NothingFound,
}

impl SearchShown {
    /// The results on screen.
    pub fn result(&self) -> Option<&SearchResult> {
        match self {
            SearchShown::Asking { index } | SearchShown::Failed { index, .. } => index.as_ref(),
            SearchShown::Found { result } => Some(result),
            SearchShown::Blank | SearchShown::NothingFound => None,
        }
    }

    /// [`SearchShown::result`], taken.
    pub fn into_result(self) -> Option<SearchResult> {
        match self {
            SearchShown::Asking { index } | SearchShown::Failed { index, .. } => index,
            SearchShown::Found { result } => Some(result),
            SearchShown::Blank | SearchShown::NothingFound => None,
        }
    }
}

/// Where the answer to the field's query stands.
#[derive(Default)]
pub enum Answer {
    /// The field is blank: the recent searches show instead.
    #[default]
    Blank,
    /// The server is being asked. The index's matches for this query show meanwhile.
    Asking(Option<SearchResult>),
    /// A source has shown matches. A late index answer must not replace them.
    Preview(SearchResult),
    /// The server could not be asked; the index's answer stays.
    Failed { index: Option<SearchResult>, fallback: SearchFallback },
    /// The server's answer, which nothing else replaces for the same query.
    Server(SearchResult),
}

impl Answer {
    /// The answer shown, taken out, leaving [`Answer::Blank`].
    pub fn take_result(&mut self) -> Option<SearchResult> {
        match std::mem::take(self) {
            Answer::Blank => None,
            Answer::Asking(r) | Answer::Failed { index: r, .. } => r,
            Answer::Preview(r) | Answer::Server(r) => Some(r),
        }
    }
}

use crate::paged::{PageState, Paged};

/// The kinds the server's answer goes on past its first page for, as Subsonic's search3 pages them.
pub const PAGED_KINDS: [SearchKind; 2] = [SearchKind::Songs, SearchKind::Albums];

/// What the search field holds and what answers it has had: the state of the core's `SearchSession`.
#[derive(Default)]
pub struct Session {
    pub text: String,
    pub answer: Answer,
    pub library_only: bool,
    /// The kind picked for the query; None for all of them.
    pub kind: Option<SearchKind>,
    /// The server's answer read further, per kind of [`PAGED_KINDS`], by offset into each source's own
    /// list; None before the server answers.
    pub paged: [Option<Paged<i32>>; 2],
    /// The shorter query that returned the server's first page, if the typed query found nothing.
    pub page_query: Option<String>,
    /// Further pages in a row that could not be read.
    pub failures: u32,
    /// What the plugins found for the query, in the order they first answered ([`Session::add_group`]).
    pub groups: Vec<SearchGroup>,
}

/// The page size of `kind` (of [`PAGED_KINDS`]): what the first search asks for.
pub fn page_size(kind: SearchKind) -> i32 {
    let sizes = crate::browse::library_sizes();
    match kind {
        SearchKind::Albums => sizes.search_albums,
        _ => sizes.search_songs,
    }
}

/// Appends the items of `page` that `list` lacks; how many it added.
fn append_new<T: crate::merged::OneItem>(list: &mut Vec<T>, page: Vec<T>) -> usize {
    let before = list.len();
    for item in page {
        if !list.iter().any(|had| had.source() == item.source() && had.id() == item.id()) {
            list.push(item);
        }
    }
    list.len() - before
}

impl Session {
    /// The field holds another query: what was picked, read and found for the last one goes.
    pub fn query_changed(&mut self) {
        self.kind = None;
        self.groups.clear();
        self.unpaged();
    }

    /// A plugin answered the query the field holds. Its group goes below those already shown, so a late one
    /// moves nothing on screen; a plugin that answers again keeps its place, or loses it with an empty answer.
    pub fn add_group(&mut self, mut group: SearchGroup) {
        keep_first_of_each(&mut group.result);
        let at = self.groups.iter().position(|g| g.plugin == group.plugin);
        match (at, found_nothing(&group.result)) {
            (Some(at), false) => self.groups[at] = group,
            (Some(at), true) => {
                self.groups.remove(at);
            }
            (None, false) => self.groups.push(group),
            (None, true) => {}
        }
    }

    fn paged_mut(&mut self, kind: SearchKind) -> Option<&mut Paged<i32>> {
        PAGED_KINDS.iter().position(|&k| k == kind).and_then(|i| self.paged[i].as_mut())
    }

    /// The server answered: `answer` shows, and each kind of [`PAGED_KINDS`] whose page came back full
    /// (`counts`, as the server sent them, before ranking) goes on from the page size.
    pub fn answered(&mut self, answer: SearchResult, counts: [usize; 2]) {
        self.answer = Answer::Server(answer);
        self.paged = std::array::from_fn(|i| {
            let size = page_size(PAGED_KINDS[i]);
            let mut p = Paged::new(0);
            p.ask();
            p.answered(&0, (counts[i] as i32 >= size).then_some(size));
            Some(p)
        });
    }

    /// Forgets the pages read, as the answer they extend is gone. The groups stay: the query may be the same
    /// one asked again ([`Session::query_changed`] drops them).
    pub fn unpaged(&mut self) {
        self.paged = Default::default();
        self.page_query = None;
        self.failures = 0;
    }

    /// The next page of `kind` to ask for, as (offset, count), now on its way; None while the answer has
    /// no more of it or a page is on its way. A page that failed is asked again.
    pub fn more_to_ask(&mut self, kind: SearchKind) -> Option<(i32, i32)> {
        if !matches!(self.answer, Answer::Server(_)) {
            return None;
        }
        Some((self.paged_mut(kind)?.ask()?, page_size(kind)))
    }

    /// The page of `kind` from `offset` came: what the answer lacks is added at its end. It goes on while
    /// a page adds something, short or not: octo-fiesta merges its library's page with its providers' and
    /// drops the provider songs it has downloaded, so a page short of the size need not be the last. The
    /// end is a page that adds nothing: an empty one, or a server that answers every offset with its
    /// first page (stock octo-fiesta) repeating it. A provider pads its later pages too: rows the first page
    /// would have dropped are not added, so a page of nothing else is also the end.
    pub fn more_found(&mut self, kind: SearchKind, offset: i32, mut page: SearchResult) {
        let size = page_size(kind);
        self.failures = 0;
        let query = self.query().to_string();
        let Answer::Server(r) = &mut self.answer else { return };
        crate::relevance::prune_page(&mut page, r, &query);
        let added = match kind {
            SearchKind::Songs => append_new(&mut r.songs, page.songs),
            SearchKind::Albums => append_new(&mut r.albums, page.albums),
            SearchKind::Artists => append_new(&mut r.artists, page.artists),
            SearchKind::Playlists => append_new(&mut r.playlists, page.playlists),
        };
        if let Some(p) = self.paged_mut(kind) {
            p.answered(&offset, (added > 0).then_some(offset + size));
        }
    }

    /// How long a page that could not be read now stays on its way before it is told ([`Session::more_failed`]):
    /// 1 s, then twice as long for each more in a row, up to 30 s. The end of the list is still in sight, where
    /// the clients ask for it again as soon as they are told.
    pub fn more_wait(&mut self) -> std::time::Duration {
        let wait = 1 << self.failures.min(5);
        self.failures = self.failures.saturating_add(1);
        std::time::Duration::from_secs(wait.min(30))
    }

    /// The page of `kind` from `offset` could not be read: the rows read stay, and the next ask asks it
    /// again.
    pub fn more_failed(&mut self, kind: SearchKind, offset: i32) {
        if let Some(p) = self.paged_mut(kind) {
            p.failed(&offset);
        }
    }

    /// The kind chip `kind` picked (None: All); the chip lit picked again is All.
    pub fn pick(&mut self, kind: Option<SearchKind>) {
        self.kind = if kind == self.kind { None } else { kind };
    }

    /// The query the field holds: its text without the spaces around it.
    pub fn query(&self) -> &str {
        self.text.trim()
    }

    /// What the screen shows now. Called with the session held, so the turns follow its changes.
    pub fn view(&self) -> SearchView {
        let groups = if matches!(self.answer, Answer::Blank) { &[][..] } else { &self.groups[..] };
        let answer = match &self.answer {
            Answer::Blank => SearchShown::Blank,
            Answer::Asking(index) => SearchShown::Asking { index: index.clone() },
            Answer::Preview(r) => SearchShown::Asking { index: Some(r.clone()) },
            Answer::Failed { index, fallback } => SearchShown::Failed { index: index.clone(), fallback: fallback.clone() },
            Answer::Server(r) if found_nothing(r) && groups.is_empty() => SearchShown::NothingFound,
            Answer::Server(r) => SearchShown::Found { result: r.clone() },
        };
        let outside = answer.result().is_some_and(has_outside_library);
        let kinds = answer.result().map(kinds_found).unwrap_or_default();
        // A kind picked that the answer lacks shows all, in the groups too: it has no chip to unpick it by.
        let kind = self.kind.filter(|k| kinds.contains(k));
        let groups = match kind {
            None => groups.to_vec(),
            Some(k) => groups
                .iter()
                .filter(|g| count_of(&g.result, k) > 0)
                .map(|g| SearchGroup { plugin: g.plugin.clone(), title: g.title.clone(), result: only_kind(&g.result, k) })
                .collect(),
        };
        let layout = answer.result().map(|r| kind.map_or_else(|| search_layout(r, self.query()), |k| whole_kind(r, k))).unwrap_or_default();
        SearchView {
            text: self.text.clone(),
            query: self.query().to_string(),
            answer,
            library_only: self.library_only,
            library_offered: outside || self.library_only,
            kinds,
            kind,
            layout,
            more_to_load: PAGED_KINDS.into_iter().zip(&self.paged).filter(|(_, p)| p.as_ref().is_some_and(|p| matches!(p.state(), PageState::More | PageState::Failed))).map(|(k, _)| k).collect(),
            loading_more: PAGED_KINDS.into_iter().zip(&self.paged).find(|(_, p)| p.as_ref().is_some_and(|p| p.state() == PageState::Reading)).map(|(k, _)| k),
            groups,
            turn: TURN.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }
}

/// A kind of result: a section of the results page, a group of the field's preview. The client names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum SearchKind {
    Songs,
    Artists,
    Albums,
    Playlists,
}

/// The kinds in the order of their chips and of the results page's sections.
pub const SEARCH_KINDS: [SearchKind; 4] = [SearchKind::Songs, SearchKind::Albums, SearchKind::Artists, SearchKind::Playlists];

/// How many of `kind` answer `r` has.
pub fn count_of(r: &SearchResult, kind: SearchKind) -> usize {
    match kind {
        SearchKind::Songs => r.songs.len(),
        SearchKind::Albums => r.albums.len(),
        SearchKind::Artists => r.artists.len(),
        SearchKind::Playlists => r.playlists.len(),
    }
}

/// What `kind`'s chip counts: the results read so far, with "+" while the server has more of them
/// ([`SearchView::has_more`]). Neither Subsonic's search nor the providers behind it say how many in all.
pub fn chip_count(r: &SearchResult, kind: SearchKind, more: bool) -> String {
    format!("{}{}", count_of(r, kind), if more { "+" } else { "" })
}

/// Numbers the views of every search, so one of a profile opened later is never the older.
static TURN: AtomicU64 = AtomicU64::new(0);

impl SearchView {
    /// Whether the server has more of `kind` than shown: a page of it to read, or on its way (the "+"
    /// stays while it reads, so the count never drops it for a moment).
    pub fn has_more(&self, kind: SearchKind) -> bool {
        self.more_to_load.contains(&kind) || self.loading_more == Some(kind)
    }
}

/// The kinds `r` has, in their chips' order.
pub fn kinds_found(r: &SearchResult) -> Vec<SearchKind> {
    SEARCH_KINDS.into_iter().filter(|&k| count_of(r, k) > 0).collect()
}

/// `r` with nothing but its `kind`, in the same order.
fn only_kind(r: &SearchResult, kind: SearchKind) -> SearchResult {
    match kind {
        SearchKind::Songs => SearchResult { songs: r.songs.clone(), ..Default::default() },
        SearchKind::Albums => SearchResult { albums: r.albums.clone(), ..Default::default() },
        SearchKind::Artists => SearchResult { artists: r.artists.clone(), ..Default::default() },
        SearchKind::Playlists => SearchResult { playlists: r.playlists.clone(), ..Default::default() },
    }
}

/// `kind`'s results in `r` whole: the page with that chip picked.
fn whole_kind(r: &SearchResult, kind: SearchKind) -> SearchLayout {
    SearchLayout { top: None, sections: vec![SearchSection { kind, items: (0..count_of(r, kind) as u32).collect(), more: false }] }
}

/// One result by its kind and its place in that kind's list of the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchItem {
    pub kind: SearchKind,
    pub at: u32,
}

/// A section of the results page: its kind's items as the page shows them, by their places in the answer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchSection {
    pub kind: SearchKind,
    pub items: Vec<u32>,
    /// Picking this kind reveals results beyond the top result and this section.
    pub more: bool,
}

/// The results page of an answer. On All: the one result that answers the query best, first and largest,
/// then a section per kind in [`SEARCH_KINDS`]' order, the top result left out of its own: the best few
/// songs beside it, then a row of each other kind. With a kind picked: that kind's results whole, alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchLayout {
    pub top: Option<SearchItem>,
    pub sections: Vec<SearchSection>,
}

/// How many songs stand beside the top result, as Spotify's: the Songs chip shows them all.
pub const SONGS_BESIDE_TOP: usize = 4;

/// The most cards a row of All holds: its kind's chip shows them all.
pub const SHELF_MOST: usize = 10;

/// The results page of `r` (ranked already, [`ranked`]) for `query`. The top result is the top song,
/// unless an artist, album or playlist answers the query better by its name than the song does by its
/// title (a song that answers only with its artist's name counts 1; a title or an album's name said together
/// with its artist is as good as the name alone): then the first that answers best,
/// artists before albums before playlists. With nothing answering it is still the top song, or the first
/// of the other kinds.
pub fn search_layout(r: &SearchResult, query: &str) -> SearchLayout {
    let mut q = QueryWords::new(query);
    let named = crate::relevance::Query::new(query);
    let song = r.songs.first().map(|s| {
        let by_title = q.answering(&s.title);
        let score = if named.names(&s.title, &s.artist) { 3 } else if by_title > 0 { by_title } else if !q.words.is_empty() && q.matches(&s.title, &s.artist) { 1 } else { 0 };
        (score, SearchItem { kind: SearchKind::Songs, at: 0 })
    });
    let mut best = |names: &mut dyn Iterator<Item = &str>| names.enumerate().map(|(i, n)| (q.answering(n), i)).max_by_key(|&(score, i)| (score, Reverse(i)));
    let others = [
        (SearchKind::Artists, best(&mut r.artists.iter().map(|a| a.name.as_str()))),
        (SearchKind::Albums, r.albums.iter().position(|a| named.names(&a.name, &a.artist)).map(|i| (3, i)).or(best(&mut r.albums.iter().map(|a| a.name.as_str())))),
        (SearchKind::Playlists, best(&mut r.playlists.iter().map(|p| p.name.as_str()))),
    ];
    let better = others
        .iter()
        .filter_map(|&(kind, found)| found.map(|(score, at)| (score, SearchItem { kind, at: at as u32 })))
        .filter(|&(score, _)| score > song.map_or(0, |(s, _)| s))
        .fold(None::<(u8, SearchItem)>, |held, next| if held.is_some_and(|h| h.0 >= next.0) { held } else { Some(next) });
    let first_of = || others.iter().find_map(|&(kind, found)| found.map(|_| SearchItem { kind, at: 0 }));
    let top = better.or(song).map(|(_, item)| item).or_else(first_of);
    let sections = SEARCH_KINDS
        .iter()
        .filter_map(|&kind| {
            let most = if kind == SearchKind::Songs { SONGS_BESIDE_TOP } else { SHELF_MOST };
            let items: Vec<u32> = (0..count_of(r, kind) as u32).filter(|&at| top != Some(SearchItem { kind, at })).take(most).collect();
            let shown = items.len() + usize::from(top.is_some_and(|t| t.kind == kind));
            (!items.is_empty()).then_some(SearchSection { kind, items, more: shown < count_of(r, kind) })
        })
        .collect();
    SearchLayout { top, sections }
}

/// A line of the search field's preview, the list under the field as it is typed in: a group's head, a
/// result by its place in the answer, or the way to the whole search page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "line", rename_all = "camelCase")]
pub enum PreviewLine {
    /// The top result's head; its line follows.
    Top,
    Head { kind: SearchKind },
    Artist { at: u32 },
    Album { at: u32 },
    Playlist { at: u32 },
    Song { at: u32 },
    All,
}

/// The preview of the results page `layout`: the top result, then the first few of each section in the
/// page's order, then the way to everything; nothing when it found nothing.
pub fn search_preview(layout: &SearchLayout) -> Vec<PreviewLine> {
    let line = |item: SearchItem| match item.kind {
        SearchKind::Songs => PreviewLine::Song { at: item.at },
        SearchKind::Artists => PreviewLine::Artist { at: item.at },
        SearchKind::Albums => PreviewLine::Album { at: item.at },
        SearchKind::Playlists => PreviewLine::Playlist { at: item.at },
    };
    let mut lines = Vec::new();
    if let Some(top) = layout.top {
        lines.extend([PreviewLine::Top, line(top)]);
    }
    for s in &layout.sections {
        let most = if s.kind == SearchKind::Songs { 3 } else { 2 };
        lines.push(PreviewLine::Head { kind: s.kind });
        lines.extend(s.items.iter().take(most).map(|&at| line(SearchItem { kind: s.kind, at })));
    }
    if !lines.is_empty() {
        lines.push(PreviewLine::All);
    }
    lines
}

/// The most of a plugin's group the preview lists.
const GROUP_PREVIEW: usize = 3;

/// What the preview lists of a plugin's group, under its title: the first of what it found, songs first, then
/// the kinds in the page's order.
pub fn group_preview(found: &SearchResult) -> Vec<PreviewLine> {
    let songs = (0..found.songs.len() as u32).map(|at| PreviewLine::Song { at });
    let albums = (0..found.albums.len() as u32).map(|at| PreviewLine::Album { at });
    let artists = (0..found.artists.len() as u32).map(|at| PreviewLine::Artist { at });
    let playlists = (0..found.playlists.len() as u32).map(|at| PreviewLine::Playlist { at });
    songs.chain(albums).chain(artists).chain(playlists).take(GROUP_PREVIEW).collect()
}

/// Shorter than this, a query is a keystroke on the way to one, not one worth remembering.
pub const REMEMBER_MIN_UTF16: usize = 2;

/// How many recent searches a profile keeps: the newest, few enough to sit above what an empty search browses.
pub const SEARCHES_KEPT: u32 = 6;

/// How long live search waits after a keystroke before asking the server, ms.
pub const LIVE_SEARCH_DELAY_MS: i64 = 150;

/// [`LIVE_SEARCH_DELAY_MS`], for the platform.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn live_search_delay_ms() -> i64 {
    LIVE_SEARCH_DELAY_MS
}

/// Live search's wait after a keystroke: none for a blank field, else `delay_ms`
/// ([`LIVE_SEARCH_DELAY_MS`]). Twin of Android's `SearchViewModel` debounce.
pub fn live_delay_ms(query: &str, delay_ms: i64) -> i64 {
    if query.chars().all(kotlin_whitespace) { 0 } else { delay_ms }
}

/// Kotlin's `Char.isWhitespace`, which differs from Rust's (U+001C-U+001F count, U+0085 does not).
pub fn kotlin_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r' | '\u{1c}'..='\u{20}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::{Artist, Playlist};

    fn named<T>(names: &[&str], make: impl Fn(String, String) -> T) -> Vec<T> {
        names.iter().enumerate().map(|(i, n)| make(format!("{i}"), n.to_string())).collect()
    }

    fn answer(songs: &[(&str, &str)], artists: &[&str], albums: &[&str], playlists: &[&str]) -> SearchResult {
        SearchResult {
            songs: songs.iter().enumerate().map(|(i, (t, a))| Song { id: format!("s{i}"), title: t.to_string(), artist: a.to_string(), ..Default::default() }).collect(),
            artists: named(artists, |id, name| Artist { id, name, ..Default::default() }),
            albums: named(albums, |id, name| Album { id, name, ..Default::default() }),
            playlists: named(playlists, |id, name| Playlist { id, name, ..Default::default() }),
        }
    }

    fn songs(from: usize, count: usize) -> SearchResult {
        SearchResult { songs: (from..from + count).map(|i| Song { id: format!("s{i}"), title: format!("Song {i}"), ..Default::default() }).collect(), ..Default::default() }
    }

    #[test]
    fn a_full_page_of_songs_is_read_on_page_by_page_until_one_adds_nothing() {
        let size = page_size(SearchKind::Songs);
        let n = size as usize;
        let mut s = Session { text: "q".into(), ..Default::default() };
        let first = songs(0, n);
        s.answered(first.clone(), [n, 3]);
        assert_eq!(s.view().more_to_load, vec![SearchKind::Songs], "a short page of albums is all there is");
        assert_eq!(s.more_to_ask(SearchKind::Albums), None);
        assert_eq!(s.more_to_ask(SearchKind::Songs), Some((size, size)), "the next page, from each source's own offset");
        assert_eq!(s.view().loading_more, Some(SearchKind::Songs));
        let r = |s: &Session| s.view().answer.result().cloned().unwrap();
        assert_eq!(chip_count(&r(&s), SearchKind::Songs, s.view().has_more(SearchKind::Songs)), format!("{n}+"), "read so far, more to come");
        assert!(!s.view().has_more(SearchKind::Albums), "a short page of albums: no +");
        assert_eq!(s.more_to_ask(SearchKind::Songs), None, "asked once at a time");
        let mut next = songs(n, n);
        next.songs.insert(0, first.songs[0].clone());
        s.more_found(SearchKind::Songs, size, next);
        let shown = s.view();
        assert_eq!(shown.answer.result().unwrap().songs.len(), 2 * n, "only what the answer lacked is added, at its end");
        assert_eq!((shown.loading_more, shown.more_to_load), (None, vec![SearchKind::Songs]));
        assert_eq!(s.more_to_ask(SearchKind::Songs), Some((2 * size, size)));
        // A server that answers every offset with its first page (stock octo-fiesta) adds nothing: it ends.
        s.more_found(SearchKind::Songs, 2 * size, songs(0, n));
        assert!(s.view().more_to_load.is_empty());
        assert_eq!(chip_count(&r(&s), SearchKind::Songs, s.view().has_more(SearchKind::Songs)), (2 * n).to_string(), "all there is");
        assert_eq!(s.view().answer.result().unwrap().songs.len(), 2 * n);
    }

    #[test]
    fn a_page_of_what_was_not_asked_for_is_the_end() {
        let size = page_size(SearchKind::Songs);
        let mut s = Session { text: "da funk daft punk".into(), ..Default::default() };
        let page = |rows: &[(&str, &str)], from: usize| SearchResult { songs: rows.iter().enumerate().map(|(i, (title, artist))| Song { id: format!("p{}", from + i), title: title.to_string(), artist: artist.to_string(), ..Default::default() }).collect(), ..Default::default() };
        s.answered(search_ranked(page(&[("Da Funk", "Daft Punk"), ("Funk", "Somebody")], 0), "da funk daft punk"), [size as usize, 0]);
        let titles = |s: &Session| s.view().answer.result().unwrap().songs.iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&s), ["Da Funk"]);
        s.more_to_ask(SearchKind::Songs);
        s.more_found(SearchKind::Songs, size, page(&[("Funky Town", "Else"), ("Da Funk (Live)", "Daft Punk")], 10));
        assert_eq!(titles(&s), ["Da Funk", "Da Funk (Live)"]);
        assert_eq!(s.more_to_ask(SearchKind::Songs), Some((2 * size, size)));
        s.more_found(SearchKind::Songs, 2 * size, page(&[("Uptown Funk", "Else")], 20));
        assert_eq!(titles(&s).len(), 2);
        assert!(s.view().more_to_load.is_empty());
    }

    #[test]
    fn an_empty_page_ends_the_paging_and_a_failed_one_is_asked_again() {
        let size = page_size(SearchKind::Songs);
        let n = size as usize;
        let mut s = Session { text: "q".into(), ..Default::default() };
        s.answered(songs(0, n), [n, 0]);
        s.more_to_ask(SearchKind::Songs);
        // Short of the size, as when octo-fiesta drops a provider song it has downloaded: read on.
        s.more_found(SearchKind::Songs, size, songs(n, 2));
        assert_eq!(s.view().more_to_load, vec![SearchKind::Songs], "a short page may not be the last");
        assert_eq!(s.more_to_ask(SearchKind::Songs), Some((2 * size, size)));
        s.more_found(SearchKind::Songs, 2 * size, SearchResult::default());
        assert!(s.view().more_to_load.is_empty(), "the last page");
        s.answered(songs(0, n), [n, 0]);
        s.more_to_ask(SearchKind::Songs);
        s.more_failed(SearchKind::Songs, size);
        let v = s.view();
        assert_eq!((v.more_to_load, v.loading_more), (vec![SearchKind::Songs], None));
        assert_eq!(v.answer.result().unwrap().songs.len(), n, "the rows read stay");
        assert_eq!(s.more_to_ask(SearchKind::Songs), Some((size, size)), "the same page again");
        s.unpaged();
        s.answer = Answer::Asking(None);
        assert_eq!(s.more_to_ask(SearchKind::Songs), None, "nothing to read on without the server's answer");
    }

    #[test]
    fn the_top_result_answers_the_query_best() {
        use SearchKind::*;
        let top = |r: &SearchResult, q: &str| search_layout(r, q).top.map(|t| (t.kind, t.at));
        let eminem = answer(&[("Rap God", "Eminem"), ("Lose Yourself", "Eminem")], &["Eminem", "Eminem Tribute"], &["Recovery"], &[]);
        assert_eq!(top(&eminem, "eminem"), Some((Artists, 0)), "the artist's name, where the songs answer only by their artist");
        assert_eq!(top(&eminem, "rap god"), Some((Songs, 0)), "the song's title");
        let rap = answer(&[("Rap God", "Eminem")], &["Rap God"], &["Rap God"], &[]);
        assert_eq!(top(&rap, "rap god"), Some((Songs, 0)), "a title as good as a name: the song");
        let side = answer(&[("Far Song One", "Nori")], &[], &["Near", "Far Side"], &["Far Side Mix"]);
        assert_eq!(top(&side, "far side"), Some((Albums, 1)), "the album named so, wherever it is in its list");
        let asked = answer(&[("Sleepless (feat. L.O.U.)", "Pan-Pot")], &["Pan-Pot"], &[], &["Pan-Pot - Sleepless and others"]);
        assert_eq!(top(&asked, "sleepless pan-pot"), Some((Songs, 0)), "the song and its artist before a playlist with the words");
        let mut album = answer(&[("Let It Happen", "Tame Impala")], &["Tame Impala"], &["The Slow Rush", "Currents"], &["Currents Tame Impala mix"]);
        album.albums[1].artist = "Tame Impala".into();
        assert_eq!(top(&album, "currents tame impala"), Some((Albums, 1)));
        let mix = answer(&[("Chill", "x")], &[], &[], &["Morning Chill", "Chill Mix"]);
        assert_eq!(top(&mix, "chill mix"), Some((Playlists, 1)));
        let fuzzy = answer(&[], &["Somebody"], &["Something"], &[]);
        assert_eq!(top(&fuzzy, "zq"), Some((Artists, 0)), "nothing answers: the first there is");
        assert_eq!(top(&SearchResult::default(), "x"), None);
        let q = "dawid podsiadło";
        let accents = ranked(answer(&[], &["Dawid Podsiadlo", "Dawid Podsiadło"], &[], &[]), q);
        assert_eq!(top(&accents, q), Some((Artists, 0)), "a letter answers as itself with or without its accent: the source's first");
        assert_eq!(accents.artists[0].name, "Dawid Podsiadlo");
    }

    #[test]
    fn all_lays_out_the_top_result_then_a_row_of_each_kind() {
        use SearchKind::*;
        let songs: Vec<(String, String)> = (0..7).map(|i| (format!("Alpha {i}"), "Alpha Waves".to_string())).collect();
        let songs: Vec<(&str, &str)> = songs.iter().map(|(t, a)| (t.as_str(), a.as_str())).collect();
        let albums: Vec<String> = (0..12).map(|i| format!("Album {i}")).collect();
        let albums: Vec<&str> = albums.iter().map(String::as_str).collect();
        let r = answer(&songs, &["Alpha Waves"], &albums, &["Alphas"]);
        let l = search_layout(&r, "alpha waves");
        assert_eq!(l.top, Some(SearchItem { kind: Artists, at: 0 }));
        let shown: Vec<(SearchKind, Vec<u32>)> = l.sections.iter().map(|s| (s.kind, s.items.clone())).collect();
        assert_eq!(
            shown,
            [(Songs, vec![0, 1, 2, 3]), (Albums, (0..SHELF_MOST as u32).collect()), (Playlists, vec![0])],
            "the best few songs, a row of albums; the artist, alone in its kind, leaves no artists' row"
        );
        assert_eq!(l.sections.iter().filter(|s| s.more).map(|s| s.kind).collect::<Vec<_>>(), [Songs, Albums]);
        // A top song is not listed again beside itself.
        let l = search_layout(&answer(&songs[..5], &[], &[], &[]), "alpha 0");
        assert_eq!(l.top, Some(SearchItem { kind: Songs, at: 0 }));
        assert_eq!(l.sections, [SearchSection { kind: Songs, items: vec![1, 2, 3, 4], more: false }]);
    }

    #[test]
    fn a_kind_picked_shows_that_kind_whole() {
        use SearchKind::*;
        let r = answer(&[("One", "A"), ("Two", "A")], &[], &(0..14).map(|_| "Album").collect::<Vec<_>>(), &[]);
        let mut s = Session { text: "a".into(), answer: Answer::Server(search_ranked(r, "a")), ..Default::default() };
        let v = s.view();
        assert_eq!((v.kinds.as_slice(), v.kind), ([Songs, Albums].as_slice(), None));
        s.pick(Some(Albums));
        let v = s.view();
        assert_eq!(v.kind, Some(Albums));
        assert_eq!(v.layout, SearchLayout { top: None, sections: vec![SearchSection { kind: Albums, items: (0..14).collect(), more: false }] });
        s.pick(Some(Albums));
        assert_eq!(s.view().kind, None, "the chip lit, picked again, is All");
        s.pick(Some(Artists));
        assert_eq!((s.view().kind, s.view().layout.top.is_some()), (None, true), "a kind the answer lacks shows all");
    }

    fn group(plugin: &str, result: SearchResult) -> SearchGroup {
        SearchGroup { plugin: plugin.into(), title: format!("From {plugin}"), result }
    }

    fn plugins(v: &SearchView) -> Vec<&str> {
        v.groups.iter().map(|g| g.plugin.as_str()).collect()
    }

    #[test]
    fn plugin_groups_keep_their_place_and_their_own_order() {
        let mut s = Session { text: "rain".into(), answer: Answer::Asking(None), ..Default::default() };
        // Nori's ranking would put the title that answers first, and the repeat would be two rows of one key.
        let mut mood = answer(&[("Umbrella", "A"), ("Rain", "B")], &[], &["Storms", "Rain"], &[]);
        mood.songs.push(mood.songs[0].clone());
        s.add_group(group("mood", mood));
        s.add_group(group("empty", SearchResult::default()));
        s.add_group(group("late", songs(0, 1)));
        let v = s.view();
        assert_eq!(plugins(&v), ["mood", "late"], "a late one goes below, an empty one nowhere");
        assert_eq!(ids(&v.groups[0].result.songs, |s| &s.title), ["Umbrella", "Rain"]);
        assert_eq!(ids(&v.groups[0].result.albums, |a| &a.name), ["Storms", "Rain"]);

        s.add_group(group("mood", songs(0, 3)));
        let v = s.view();
        assert_eq!((plugins(&v), v.groups[0].result.songs.len()), (vec!["mood", "late"], 3), "answering again, it keeps its place");
        s.add_group(group("mood", SearchResult::default()));
        assert_eq!(plugins(&s.view()), ["late"]);
    }

    #[test]
    fn plugin_groups_show_whatever_the_answer_but_only_for_their_query() {
        let mut s = Session { text: "rain".into(), answer: Answer::Server(SearchResult::default()), ..Default::default() };
        assert!(matches!(s.view().answer, SearchShown::NothingFound));
        s.add_group(group("mood", result()));
        let v = s.view();
        assert!(matches!(&v.answer, SearchShown::Found { result } if found_nothing(result)), "{:?}", v.answer);
        assert!(v.kinds.is_empty() && v.layout == SearchLayout::default(), "the chips and the layout are the answer's");
        s.answer = Answer::Failed { index: None, fallback: SearchFallback { reason: None } };
        assert_eq!(plugins(&s.view()), ["mood"]);
        // A playlist changed: the same query is asked again.
        s.answer = Answer::Asking(None);
        s.unpaged();
        assert_eq!(plugins(&s.view()), ["mood"]);

        s.answer = Answer::Blank;
        assert!(s.view().groups.is_empty(), "a blank field shows none");
        s.answer = Answer::Asking(None);
        s.pick(Some(SearchKind::Albums));
        s.query_changed();
        assert!(s.view().groups.is_empty() && s.kind.is_none(), "another query starts afresh");
    }

    #[test]
    fn a_kind_picked_narrows_the_plugin_groups_while_it_has_a_chip() {
        use SearchKind::*;
        let mut s = Session { text: "a".into(), answer: Answer::Server(answer(&[("One", "A")], &[], &["Album"], &[])), ..Default::default() };
        s.add_group(group("both", answer(&[("Two", "A")], &["Artist"], &["Other"], &[])));
        s.add_group(group("songs", songs(0, 2)));
        assert_eq!(s.view().kinds, [Songs, Albums], "a kind only a group has gets no chip");
        s.pick(Some(Albums));
        let v = s.view();
        assert_eq!(plugins(&v), ["both"]);
        assert_eq!(kinds_found(&v.groups[0].result), [Albums]);
        // The answer comes back without the kind, so without its chip: everything shows.
        s.answer = Answer::Server(SearchResult::default());
        let v = s.view();
        assert_eq!((v.kind, plugins(&v)), (None, vec!["both", "songs"]));
        assert_eq!(kinds_found(&v.groups[0].result), [Songs, Albums, Artists]);
    }

    #[test]
    fn the_preview_is_the_page_in_small() {
        let r = answer(&[("Alpha", "A"), ("Alpha 2", "A"), ("Beta", "A"), ("Gamma", "A"), ("Delta", "A")], &["Alphaville", "Alphas", "Alpha Band"], &["Alpha"], &[]);
        use PreviewLine as L;
        assert_eq!(
            search_preview(&search_layout(&r, "alpha")),
            [
                L::Top, L::Song { at: 0 },
                L::Head { kind: SearchKind::Songs }, L::Song { at: 1 }, L::Song { at: 2 }, L::Song { at: 3 },
                L::Head { kind: SearchKind::Albums }, L::Album { at: 0 },
                L::Head { kind: SearchKind::Artists }, L::Artist { at: 0 }, L::Artist { at: 1 },
                L::All,
            ]
        );
        assert!(search_preview(&search_layout(&SearchResult::default(), "x")).is_empty());
    }

    #[test]
    fn a_plugins_group_previews_its_first_three_songs_first() {
        use PreviewLine as L;
        let of = |songs: usize, artists: &[&str], albums: &[&str], playlists: &[&str]| group_preview(&answer(&vec![("t", "a"); songs], artists, albums, playlists));
        assert_eq!(of(4, &["a"], &["b"], &[]), [L::Song { at: 0 }, L::Song { at: 1 }, L::Song { at: 2 }]);
        assert_eq!(of(1, &["a"], &["b"], &["c"]), [L::Song { at: 0 }, L::Album { at: 0 }, L::Artist { at: 0 }]);
        assert_eq!(of(0, &[], &[], &["c"]), [L::Playlist { at: 0 }]);
        assert!(of(0, &[], &[], &[]).is_empty());
    }

    fn result() -> SearchResult {
        let s = |id: &str, ext: bool| Song { id: id.into(), is_external: ext, ..Default::default() };
        let a = |id: &str, ext: bool| Album { id: id.into(), is_external: ext, ..Default::default() };
        let p = |id: &str| Playlist { id: id.into(), ..Default::default() };
        SearchResult {
            artists: vec![Artist { id: "ar".into(), ..Default::default() }],
            albums: vec![a("al", false), a("ext-al", true), a("ext-al", true)],
            songs: vec![s("1", false), s("ext-2", true), s("1", false), s("3", false)],
            playlists: vec![p("yt-VLa"), p("pl-deezer-b"), p("yt-VLa")],
        }
    }

    fn ids<T>(l: &[T], id: impl Fn(&T) -> &str) -> Vec<&str> {
        l.iter().map(id).collect()
    }

    #[test]
    fn server_answers() {
        let r = search_ranked(result(), "");
        assert_eq!(ids(&r.songs, |s| &s.id), ["1", "ext-2", "3"]);
        assert_eq!(ids(&r.albums, |a| &a.id), ["al", "ext-al"]);
        assert_eq!(ids(&r.playlists, |p| &p.id), ["yt-VLa", "pl-deezer-b"]);
    }

    /// The Library switch leaves the answer as it is (the clients gray what has the cloud); it is offered
    /// only when there is such a thing, or while it is on.
    #[test]
    fn the_library_switch_keeps_every_result_in_place() {
        let mut s = Session { text: "a".into(), answer: Answer::Server(search_ranked(result(), "a")), ..Default::default() };
        let off = s.view();
        assert!(off.library_offered && !off.library_only);
        s.library_only = true;
        let on = s.view();
        assert!(on.library_only);
        let songs = |v: &SearchView| v.answer.result().map(|r| r.songs.len());
        assert_eq!(songs(&on), songs(&off), "nothing leaves the page");
        assert_eq!(on.layout, off.layout, "nothing moves");

        let mut r = result();
        r.songs.retain(|s| !s.is_external);
        r.albums.retain(|a| !a.is_external);
        r.playlists.retain(|p| !is_provider_id(&p.id));
        s.answer = Answer::Server(search_ranked(r, "a"));
        assert!(s.view().library_offered, "on, it stays offered to be turned off");
        s.library_only = false;
        assert!(!s.view().library_offered, "a library-only answer has nothing to gray");
    }

    #[test]
    fn ranked_around_the_top_song() {
        let song = |id: &str, title: &str, artist: (&str, &str), album: &str, plays: u32| Song {
            id: id.into(),
            title: title.into(),
            artist: artist.1.into(),
            artist_id: Some(artist.0.into()),
            album_id: Some(album.into()),
            play_count: plays,
            created: Some("2025".into()),
            ..Default::default()
        };
        let album = |id: &str, name: &str, artist: &str, plays: u32| Album { id: id.into(), name: name.into(), artist_id: Some(artist.into()), play_count: plays, created: Some("2025".into()), ..Default::default() };
        let artist = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), ..Default::default() };
        let eminem = ("em", "Eminem");
        let r = SearchResult {
            songs: vec![
                song("by-album", "Berzerk", eminem, "mmlp2", 90),
                song("cover", "Rap God (Cover)", ("nobody", "Nobody"), "cover-single", 0),
                song("real", "Rap God", eminem, "mmlp2", 3),
            ],
            albums: vec![
                album("cover-single", "Rap God", "nobody", 0),
                album("other", "Something", "x", 50),
                album("recovery", "Recovery", "em", 0),
                album("mmlp2", "The Marshall Mathers LP2", "em", 0),
            ],
            artists: vec![artist("profile", "Rap God"), artist("x", "X"), artist("em", "Eminem")],
            ..Default::default()
        };
        let r = ranked(r, "rap god");
        assert_eq!(ids(&r.songs, |s| &s.id), ["real", "cover", "by-album"], "the most played answer leads");
        assert_eq!(ids(&r.albums, |a| &a.id), ["mmlp2", "recovery", "cover-single", "other"]);
        assert_eq!(ids(&r.artists, |a| &a.id), ["em", "profile", "x"]);

        // The top song's album leads even where the answer lacks it.
        let mut real = song("real", "Rap God", eminem, "mmlp2", 0);
        real.album = "The Marshall Mathers LP2".into();
        let r = ranked(SearchResult { songs: vec![real.clone()], albums: vec![album("cover-single", "Rap God", "nobody", 0)], ..Default::default() }, "rap god");
        assert_eq!(r.albums.iter().map(|a| (a.id.as_str(), a.name.as_str())).collect::<Vec<_>>(), [("mmlp2", "The Marshall Mathers LP2"), ("cover-single", "Rap God")]);
        assert_eq!(r.albums[0].artist_id.as_deref(), Some("em"));

        // The top song's album and artist are those of its own source: another source's of the same id
        // are two others.
        let theirs = |mut s: Song| {
            s.source = Some("yt".into());
            s
        };
        let r = ranked(
            SearchResult {
                songs: vec![theirs(real.clone())],
                albums: vec![album("mmlp2", "Other", "x", 0)],
                artists: vec![artist("em", "Eminem"), Artist { source: Some("yt".into()), ..artist("em", "Eminem") }],
                ..Default::default()
            },
            "rap god",
        );
        assert_eq!(r.albums.iter().map(|a| (a.id.as_str(), a.source.as_deref())).collect::<Vec<_>>(), [("mmlp2", Some("yt")), ("mmlp2", None)]);
        assert_eq!(r.artists.iter().map(|a| a.source.as_deref()).collect::<Vec<_>>(), [Some("yt"), None]);
        let one = search_ranked(SearchResult { songs: vec![real.clone(), theirs(real.clone()), real.clone()], ..Default::default() }, "");
        assert_eq!(one.songs.len(), 2, "one of each source's");

        // A query naming the artist and the song finds it by both.
        let r = ranked(SearchResult { songs: vec![song("cover", "Eminem Rap God karaoke", ("k", "Karaoke"), "k", 0), song("real", "Rap God", eminem, "mmlp2", 0)], ..Default::default() }, "eminem rap god");
        assert_eq!(ids(&r.songs, |s| &s.id), ["real", "cover"], "the named artist's own first");
    }

    #[test]
    fn a_plainer_query_keeps_what_tells_the_song() {
        assert_eq!(plainer("Bohemian Rhapsody by Queen (Official Video)").as_deref(), Some("Bohemian Rhapsody Queen"));
        assert_eq!(plainer("Don't Stop Me Now - Remastered 2011").as_deref(), Some("Don't Stop Me Now"));
        assert_eq!(plainer("dawid podsiadło"), None);
        assert_eq!(plainer("the"), None);
    }

    #[test]
    fn playlist_scores_keep_ties_and_unicode_substrings() {
        let list = named(&["Mixology", "Artistmixes", "Mix!", "Mi-X", "Night Mix", "MIX", "ΟΔΟΣ", "xİx", "xix"], |id, name| Playlist { id, name, ..Default::default() });
        let found = |q: &str| matching_playlists(list.clone(), q).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(found("mix"), ["Mix!", "MIX", "Mixology", "Night Mix", "Artistmixes"], "no match across punctuation");
        assert_eq!(found("mi mi"), ["Mixology", "Mix!", "Mi-X", "Night Mix", "MIX", "Artistmixes"], "a prefix may match the same word twice");
        assert_eq!(found("ος"), ["ΟΔΟΣ"], "a final sigma lowercases in context");
        assert_eq!(found("ix"), ["Mixology", "Artistmixes", "Mix!", "Night Mix", "MIX", "xix"], "a lowercased dotted I keeps its dot");
    }

    #[test]
    fn playlists_match_by_words_substrings_and_accents() {
        let list = named(&["Rock ’n’ Roll", "Artistmixes", "Mix", "Evening Mix", "Białas Mix", "Unrelated"], |id, name| Playlist { id, name, ..Default::default() });
        let found = |q: &str| matching_playlists(list.clone(), q).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(found("mix"), ["Mix", "Evening Mix", "Białas Mix", "Artistmixes"], "exact, then word prefix, then substring");
        assert_eq!(found("artist"), ["Artistmixes"]);
        assert_eq!(found("bialas"), ["Białas Mix"]);
        assert_eq!(found("rock 'n'"), ["Rock ’n’ Roll"]);
        assert!(found("   ").is_empty());
    }
}
