//! A page's data laid out once when read: an album's discs, an artist's releases by kind, a list's
//! filter and index letters, the big buttons, and the detail pages.

use nori_model::model::{Album, Artist, DiscTitle, OriginKind, PageOrigin, Playlist, ReleaseDate, Song};

/// One disc of an album and the positions of its songs.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DiscGroup {
    pub disc: u32,
    /// False for a single-disc album.
    pub headed: bool,
    /// The disc's own name (OpenSubsonic `discTitles`); empty when it has none.
    pub title: String,
    pub songs: Vec<u32>,
    /// Each song's second line, without the album's own artist ([`nori_model::lines::song_line`]).
    pub lines: Vec<String>,
}

/// An album's songs by disc, in disc order (no disc number is disc 1).
pub fn album_discs(album: &Album, songs: &[Song], disc_titles: &[DiscTitle]) -> Vec<DiscGroup> {
    let mut discs: Vec<DiscGroup> = Vec::new();
    for (i, s) in songs.iter().enumerate() {
        let disc = s.disc_number.max(1);
        let line = nori_model::lines::song_line(s.explicit_status, &s.artist, Some(&album.artist));
        match discs.iter_mut().find(|d| d.disc == disc) {
            Some(d) => {
                d.songs.push(i as u32);
                d.lines.push(line);
            }
            None => discs.push(DiscGroup { disc, headed: false, title: String::new(), songs: vec![i as u32], lines: vec![line] }),
        }
    }
    discs.sort_by_key(|d| d.disc);
    if discs.len() > 1 {
        for d in &mut discs {
            let title = disc_titles.iter().find(|t| t.disc == d.disc).map(|t| t.title.as_str());
            d.headed = true;
            if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
                d.title = t.to_string();
            }
        }
    }
    discs
}

/// A shelf of an artist's page, in page order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum ReleaseKind {
    Album,
    Ep,
    Single,
    Live,
    Compilation,
    Soundtrack,
    Remix,
    Other,
}

/// The known kinds by their type name, read in any case.
const RELEASE_NAMES: [(&str, ReleaseKind); 8] = [
    ("Album", ReleaseKind::Album),
    ("EP", ReleaseKind::Ep),
    ("Single", ReleaseKind::Single),
    ("Live", ReleaseKind::Live),
    ("Compilation", ReleaseKind::Compilation),
    ("Soundtrack", ReleaseKind::Soundtrack),
    ("Remix", ReleaseKind::Remix),
    ("Other", ReleaseKind::Other),
];

/// An album's kind: its first known type other than "album", else "album"; with no known type (a
/// tagger's own words: "Normal release", "WEB"), a compilation or an album.
fn release_kind(a: &Album) -> ReleaseKind {
    let known = || a.release_types.iter().filter_map(|t| RELEASE_NAMES.iter().find(|(k, _)| k.eq_ignore_ascii_case(t)).map(|(_, kind)| *kind));
    known()
        .find(|k| *k != ReleaseKind::Album)
        .or(known().next())
        .unwrap_or(if a.is_compilation { ReleaseKind::Compilation } else { ReleaseKind::Album })
}

/// One shelf of an artist's page and the positions of its releases.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ReleaseGroup {
    pub kind: ReleaseKind,
    pub albums: Vec<u32>,
}

/// An artist's releases by kind in [`ReleaseKind`] order, newest first within each by
/// [`Album::released`], else by year; equal dates in the server's order.
pub fn release_groups(albums: &[Album]) -> Vec<ReleaseGroup> {
    let released = |a: &Album| a.released().unwrap_or(ReleaseDate { year: a.year, month: None, day: None });
    let mut order: Vec<usize> = (0..albums.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(released(&albums[i])));
    let mut groups: Vec<ReleaseGroup> = Vec::new();
    for i in order {
        let kind = release_kind(&albums[i]);
        match groups.iter_mut().find(|g| g.kind == kind) {
            Some(g) => g.albums.push(i as u32),
            None => groups.push(ReleaseGroup { kind, albums: vec![i as u32] }),
        }
    }
    groups.sort_by_key(|g| g.kind);
    groups
}

// Fold the needle once per edit. Upper- and lowercase also match independently
// (e.g. the two lowercase forms of sigma have the same uppercase).
struct Letter {
    folded: char,
    upper: char,
    lower: char,
}

impl Letter {
    fn new(c: char) -> Self {
        Self { folded: crate::search::fold(c), upper: upper(c), lower: lower(c) }
    }

    fn matches(&self, c: char) -> bool {
        if c.is_ascii() {
            let lower = c.to_ascii_lowercase();
            lower == self.folded || lower == self.lower || c.to_ascii_uppercase() == self.upper
        } else {
            crate::search::fold(c) == self.folded || upper(c) == self.upper || lower(c) == self.lower
        }
    }
}

/// Java's `Character.toUpperCase`: single-character case mapping only ('ß' stays).
fn upper(c: char) -> char {
    single(c.to_uppercase()).unwrap_or(c)
}

fn lower(c: char) -> char {
    single(c.to_lowercase()).unwrap_or(c)
}

fn single(mut mapped: impl Iterator<Item = char>) -> Option<char> {
    mapped.next().filter(|_| mapped.next().is_none())
}

/// A letter down the side of a long list and the first row that starts with it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct IndexLetter {
    pub letter: String,
    pub row: u32,
}

/// What a filter keeps of a list (positions in the whole list), and its letters.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct IndexView {
    pub rows: Vec<u32>,
    /// Each initial's first kept row, by letter; '#' for a non-letter.
    pub letters: Vec<IndexLetter>,
    /// More than [`INDEX_FROM`] letters.
    pub show_letters: bool,
}

/// Find text typed over a list: a row is kept when any of its fields contains it, ignoring case and accents; blank
/// text keeps every row.
pub struct Find {
    query: Vec<Letter>,
}

impl Find {
    // A card or settings row can contain direction isolates around a name. Search
    // across them as if the visible text had been typed, including pasted queries.
    fn visible(text: &str) -> impl Iterator<Item = char> + Clone + '_ {
        text.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
    }

    pub fn new(query: &str) -> Find {
        Find { query: if query.trim().is_empty() { Vec::new() } else { Self::visible(query).map(Letter::new).collect() } }
    }

    fn contains(&self, field: &str) -> bool {
        let Some((first, rest)) = self.query.split_first() else { return true };
        let mut chars = Self::visible(field);
        while let Some(c) = chars.next() {
            if first.matches(c) {
                let mut tail = chars.clone();
                if rest.iter().all(|letter| tail.next().is_some_and(|c| letter.matches(c))) {
                    return true;
                }
            }
        }
        false
    }

    pub fn keeps<S: AsRef<str>>(&self, fields: &[S]) -> bool {
        self.query.is_empty() || fields.iter().any(|f| self.contains(f.as_ref()))
    }

    pub fn keeps_song(&self, s: &Song) -> bool {
        self.keeps(&song_fields(s))
    }
}

/// Order siblings together, leaving song order and the parent-child hierarchy intact.
pub fn order_folders(folders: &mut [Artist], descending: bool) {
    folders.sort_by(|a, b| {
        let order = nori_db::natural_cmp(&a.name, &b.name);
        if descending { order.reverse() } else { order }
    });
}

/// A folder opens in the source's order. Sorting by artist or album keeps its
/// track sequence within each group, even when the groups run backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FolderSort {
    Original,
    Title,
    Artist,
    Album,
    Longest,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn folder_song_order(songs: Vec<Song>, sort: FolderSort, reversed: bool) -> Vec<u32> {
    let mut rows: Vec<_> = (0..songs.len() as u32).collect();
    rows.sort_by(|&left, &right| {
        let a = &songs[left as usize];
        let b = &songs[right as usize];
        let order = match sort {
            FolderSort::Original => left.cmp(&right),
            FolderSort::Title => nori_db::natural_cmp(&a.title, &b.title),
            FolderSort::Artist => nori_db::natural_cmp(&a.artist, &b.artist),
            FolderSort::Album => nori_db::natural_cmp(&a.album, &b.album),
            FolderSort::Longest => b.duration.cmp(&a.duration),
        };
        if reversed { order.reverse() } else { order }
    });
    rows
}

/// What a song is found by in a list's filter.
fn song_fields(s: &Song) -> [&str; 2] {
    [&s.title, &s.artist]
}

/// A [`TextIndex`] over songs, by the fields [`Find`] reads.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_index(songs: Vec<Song>) -> std::sync::Arc<TextIndex> {
    TextIndex::new(songs.iter().map(|s| song_fields(s).map(String::from).to_vec()).collect())
}

/// A list with this many initials or fewer gets no index.
const INDEX_FROM: usize = 3;

/// A list's text held for the page's life, so a filter sends only what was typed. A row (one or more
/// fields) is kept when any field contains the filter, ignoring case and accents.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct TextIndex {
    rows: Vec<Vec<String>>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl TextIndex {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(rows: Vec<Vec<String>>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { rows })
    }

    /// A search: rows whose first field contains `query`, then those where only a later one does.
    pub fn ranked(&self, query: String) -> Vec<u32> {
        let find = Find::new(&query);
        if find.query.is_empty() {
            return Vec::new();
        }
        let mut names = Vec::new();
        let mut others = Vec::new();
        for (i, fields) in self.rows.iter().enumerate() {
            let Some((name, rest)) = fields.split_first() else { continue };
            if find.contains(name) {
                names.push(i as u32);
            } else if find.keeps(rest) {
                others.push(i as u32);
            }
        }
        names.extend(others);
        names
    }

    /// The rows `filter` keeps (all of them for a blank one), and the letters of the first field.
    pub fn view(&self, filter: String) -> IndexView {
        let rows = self.matching(&filter);
        let mut letters: Vec<(char, u32)> = Vec::new();
        for (at, &i) in rows.iter().enumerate() {
            let first = self.rows[i as usize].first().and_then(|f| f.chars().next());
            let c = first.map(upper).filter(|c| c.is_alphabetic()).unwrap_or('#');
            if !letters.iter().any(|l| l.0 == c) {
                letters.push((c, at as u32));
            }
        }
        letters.sort_by_key(|l| l.0);
        let show_letters = letters.len() > INDEX_FROM;
        IndexView { rows, letters: letters.into_iter().map(|(c, row)| IndexLetter { letter: c.to_string(), row }).collect(), show_letters }
    }
}

impl TextIndex {
    /// Matching positions for clients without a letter rail.
    pub fn matching(&self, filter: &str) -> Vec<u32> {
        let find = Find::new(filter);
        (0..self.rows.len())
            .filter(|&i| find.keeps(&self.rows[i]))
            .map(|i| i as u32)
            .collect()
    }
}

/// The origin a queue started from this page carries, held for the page's life. A page is "playing"
/// only when the queue was started from it, not when the song playing merely is one of its songs.
#[derive(Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct PageQueue {
    origin: PageOrigin,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl PageQueue {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(origin: PageOrigin) -> std::sync::Arc<Self> {
        std::sync::Arc::new(PageQueue { origin })
    }

    pub fn origin(&self) -> PageOrigin {
        self.origin.clone()
    }
}

impl PageQueue {
    pub(crate) fn of(kind: OriginKind, id: &str, source: Option<String>) -> std::sync::Arc<Self> {
        PageQueue::new(PageOrigin::of(kind, id, source))
    }

    pub fn origin_ref(&self) -> &PageOrigin {
        &self.origin
    }
}

/// A page not read yet: an empty id is never playing.
impl Default for PageQueue {
    fn default() -> Self {
        PageQueue { origin: PageOrigin::new(OriginKind::Album, "") }
    }
}

/// What the page's two big buttons press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HeroPress {
    /// Start this page's songs (played or freshly shuffled).
    Start,
    /// Pause or resume the queue this page started.
    Toggle,
}

/// A page's Shuffle and Play as they stand.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HeroButtons {
    /// Shuffle lit: always false, as a page's Shuffle always starts a fresh shuffled queue.
    pub shuffle_lit: bool,
    pub shuffle_enabled: bool,
    pub shuffle_press: HeroPress,
    /// This page's queue sounds: Play is Pause.
    pub pausing: bool,
    pub play_enabled: bool,
    pub play_press: HeroPress,
}

/// The big buttons for the page's own queue (`here`): Play toggles it, while Shuffle always starts a
/// fresh shuffled queue when `can_shuffle` (the player's own Shuffle button keeps the toggle). Away from
/// it, both start the page's songs when `can_play` / `can_shuffle`.
pub fn hero_buttons(here: bool, playing: bool, buffering: bool, can_play: bool, can_shuffle: bool) -> HeroButtons {
    let pausing = here && (playing || buffering);
    HeroButtons {
        shuffle_lit: false,
        shuffle_enabled: can_shuffle,
        shuffle_press: HeroPress::Start,
        pausing,
        play_enabled: here || can_play,
        play_press: if here { HeroPress::Toggle } else { HeroPress::Start },
    }
}

impl HeroButtons {
    /// The buttons packed for JNI (`CoverLook.heroButtons`): bit 0 Shuffle lit, 1 Shuffle enabled, 2
    /// pausing, 3 Play enabled, bits 4-5 Shuffle's press and 6-7 Play's (0 start, 1 toggle).
    pub fn pack(&self) -> i32 {
        self.shuffle_lit as i32
            | (self.shuffle_enabled as i32) << 1
            | (self.pausing as i32) << 2
            | (self.play_enabled as i32) << 3
            | (self.shuffle_press as i32) << 4
            | (self.play_press as i32) << 6
    }
}

/// Whether a list offers a filter: when long, or while one is typed.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn filter_offered(songs: u32, filtering: bool) -> bool {
    songs > FILTER_FROM || filtering
}

const FILTER_FROM: u32 = 12;

/// The similar artists the server can open (last.fm names some it does not have), each once: Navidrome
/// lists one artist twice when two of last.fm's names match it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn similar_artists(similar: Vec<nori_model::Artist>) -> Vec<nori_model::Artist> {
    let mut seen = std::collections::HashSet::new();
    similar.into_iter().filter(|a| !a.id.is_empty() && seen.insert((a.source.clone(), a.id.clone()))).collect()
}

/// Provider tiles use their comment for attribution. Only seed a header from a library note.
pub fn playlist_header_note(playlist: &Playlist, show: bool) -> Option<String> {
    if !show || nori_model::is_provider_id(&playlist.id) {
        return None;
    }
    playlist_description(playlist.comment.clone(), show)
}

/// A playlist's note as shown: none when `show` is off, or when it is only Navidrome's import note.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_description(comment: Option<String>, show: bool) -> Option<String> {
    if !show { return None; }
    let text = comment.filter(|c| !c.trim().is_empty())?;
    if is_import_note(&text) {
        return None;
    }
    Some(text)
}

/// Exactly Navidrome's `Auto-imported from '<file>'` note.
fn is_import_note(text: &str) -> bool {
    let t = text.trim();
    t.strip_prefix("Auto-imported from '").is_some_and(|rest| rest.ends_with('\'') && !rest.contains('\n'))
}

/// An artist's biography without the link the server appends.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn biography(text: String) -> String {
    match text.find("<a ") {
        Some(i) => text[..i].to_string(),
        None => text,
    }
}

/// An artist's MusicBrainz page.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn musicbrainz_artist_url(id: String) -> String {
    format!("https://musicbrainz.org/artist/{id}")
}

/// An artist page's about part as every client shows it, under the releases: the biography, the pages
/// to read more on, and the similar artists the source can open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtistAbout {
    /// Without the link the server appends ([`biography`]); none when empty.
    pub biography: Option<String>,
    pub last_fm: Option<String>,
    pub musicbrainz: Option<String>,
    /// [`similar_artists`].
    pub similar: Vec<Artist>,
}

impl ArtistAbout {
    pub fn of(info: nori_model::model::ArtistInfo) -> ArtistAbout {
        ArtistAbout {
            biography: info.biography.map(biography).map(|b| b.trim().to_string()).filter(|b| !b.is_empty()),
            last_fm: info.last_fm_url.filter(|u| !u.is_empty()),
            musicbrainz: info.music_brainz_id.filter(|m| !m.is_empty()).map(musicbrainz_artist_url),
            similar: similar_artists(info.similar),
        }
    }

    /// Whether there is anything to show.
    pub fn is_empty(&self) -> bool {
        self.biography.is_none() && self.last_fm.is_none() && self.musicbrainz.is_none() && self.similar.is_empty()
    }
}

// ---- the detail pages, laid out once when read ----

/// The summed length of `songs`, in seconds.
pub fn total_seconds(songs: &[Song]) -> u64 {
    songs.iter().map(|s| s.duration as u64).sum()
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct AlbumDetail {
    pub album: Album,
    pub songs: Vec<Song>,
    /// Names of discs that have one (OpenSubsonic `discTitles`).
    pub disc_titles: Vec<DiscTitle>,
    /// [`album_discs`].
    #[serde(skip)]
    pub discs: Vec<DiscGroup>,
    /// The songs' summed length in seconds.
    #[serde(skip)]
    pub seconds: u64,
    #[serde(skip)]
    pub queue: std::sync::Arc<PageQueue>,
}

/// Octo-fiesta can replace a provider id while its stream is still in the queue. Only bridge
/// that change for one unambiguous track on the same album. Never change the stream's key.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn album_playing_row(songs: &[Song], current: &Song, playing_from_album: bool) -> Option<u32> {
    if let Some(i) = songs.iter().position(|s| s.source == current.source && s.id == current.id) {
        return Some(i as u32);
    }
    if current.track == 0 || current.album_id.as_deref().is_none_or(str::is_empty) || current.title.is_empty() || current.artist.is_empty() {
        return None;
    }
    let provider = current.is_provider();
    let mut matches = songs.iter().enumerate().filter(|(_, s)| {
        s.source == current.source
            // Mixed albums can give the provider row its own album id until the scan.
            && (s.album_id == current.album_id || (playing_from_album && !current.album.is_empty() && s.album == current.album))
            && s.track == current.track
            && s.disc_number.max(1) == current.disc_number.max(1)
            && s.title == current.title
            && s.artist == current.artist
            && s.is_provider() != provider
    });
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index as u32)
}

impl AlbumDetail {
    pub fn new(album: Album, songs: Vec<Song>, disc_titles: Vec<DiscTitle>) -> Self {
        let discs = album_discs(&album, &songs, &disc_titles);
        let seconds = total_seconds(&songs);
        let queue = PageQueue::of(OriginKind::Album, &album.id, album.source.clone());
        AlbumDetail { album, songs, disc_titles, discs, seconds, queue }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ArtistDetail {
    pub artist: Artist,
    pub albums: Vec<Album>,
    /// The artist's songs as its provider shows them (YouTube Music's top songs); a Subsonic server
    /// shows none.
    pub songs: Vec<Song>,
    /// [`release_groups`].
    #[serde(skip)]
    pub groups: Vec<ReleaseGroup>,
    /// How many songs its releases hold; None when one of them does not say (a service's often does
    /// not), so a part is never shown as the whole.
    #[serde(skip)]
    pub release_songs: Option<u32>,
    #[serde(skip)]
    pub queue: std::sync::Arc<PageQueue>,
    /// What this device knows of the artist, shown while the source answers, which may add releases: no
    /// count of them stands yet.
    pub filling: bool,
}

impl ArtistDetail {
    pub fn new(artist: Artist, mut albums: Vec<Album>, songs: Vec<Song>) -> Self {
        // Each release once: a server may list one twice (#264), and its songs would count twice.
        let mut seen = std::collections::HashSet::new();
        albums.retain(|a| a.id.is_empty() || seen.insert((a.source.clone(), a.id.clone())));
        // On the artist's own page the cards show only the year.
        for a in &mut albums {
            a.subtitle = nori_model::lines::album_subtitle("", a.year);
        }
        let groups = release_groups(&albums);
        let release_songs = albums.iter().try_fold(0u32, |n, a| (a.song_count > 0).then(|| n.saturating_add(a.song_count)));
        let queue = PageQueue::of(OriginKind::Artist, &artist.id, artist.source.clone());
        ArtistDetail { artist, albums, songs, groups, release_songs, queue, filling: false }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaylistDetail {
    pub playlist: Playlist,
    pub songs: Vec<Song>,
    /// The songs' summed length in seconds.
    #[serde(skip)]
    pub seconds: u64,
    #[serde(skip)]
    pub queue: std::sync::Arc<PageQueue>,
    /// More of its songs are on their way: the source showed its first pages before the whole. A queue
    /// started from it takes the rest when they come.
    pub filling: bool,
    /// How many songs it has: those shown, or as many as its source says where that is more (still on
    /// their way while it fills; YouTube counts songs it no longer plays), so the count holds as it fills.
    pub total: u32,
    /// Made from a link it follows ([`crate::imported`]): the page offers to sync it.
    pub imported: bool,
    /// Only its downloaded songs: a row's place here is not its place in the playlist, and the songs left
    /// out would go with a move, which writes the whole list. Its rows are not moved or taken out here.
    pub downloaded: bool,
}

impl PlaylistDetail {
    pub fn new(playlist: Playlist, songs: Vec<Song>) -> Self {
        let seconds = total_seconds(&songs);
        let queue = PageQueue::of(OriginKind::Playlist, &playlist.id, playlist.source.clone());
        let total = playlist.song_count.unwrap_or(0).max(songs.len() as u32);
        PlaylistDetail { playlist, songs, seconds, queue, filling: false, total, imported: false, downloaded: false }
    }
}

// ---- a page's newer answer replacing what it showed ----

/// A key for each of a page's items, `ids`, that a newer answer of the page gives the same item: its id,
/// and from its second time on the page, which time (`a`, `b`, `a#2`). Rows keyed so move to their new
/// places, come and go.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn row_keys(ids: Vec<String>) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    ids.into_iter()
        .map(|id| {
            let n = seen.entry(id.clone()).or_default();
            *n += 1;
            if *n == 1 { id } else { format!("{id}#{n}") }
        })
        .collect()
}

/// Where each of `fresh`, a page's newer answer, stood in `shown`, the answer it replaces (matched by
/// [`row_keys`]); None for an item new to the page.
pub fn newer_places(shown: Vec<String>, fresh: Vec<String>) -> Vec<Option<u32>> {
    let was: std::collections::HashMap<String, u32> = row_keys(shown).into_iter().zip(0..).collect();
    row_keys(fresh).into_iter().map(|k| was.get(&k).copied()).collect()
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Starred {
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub songs: Vec<Song>,
    /// Starred songs in the library (a starred provider song is still being fetched).
    pub library_songs: u32,
    /// Others' playlists saved to the account's library, where the source keeps such (a plugin's).
    pub playlists: Vec<Playlist>,
}

impl Starred {
    pub fn new(artists: Vec<Artist>, albums: Vec<Album>, songs: Vec<Song>) -> Self {
        let library_songs = songs.iter().filter(|s| !s.is_provider()).count() as u32;
        Starred { artists, albums, songs, library_songs, playlists: Vec::new() }
    }

    /// These favourites with `playlists` saved too.
    pub fn with_playlists(self, playlists: Vec<Playlist>) -> Self {
        Starred { playlists, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::model::{DiscTitle, Song};

    #[test]
    fn folders_follow_natural_name_order_in_both_directions() {
        let mut folders = ["Disc 10", "Disc 2", "Disc 1"].map(|name| Artist { name: name.into(), ..Default::default() });
        order_folders(&mut folders, false);
        assert_eq!(folders.each_ref().map(|f| f.name.as_str()), ["Disc 1", "Disc 2", "Disc 10"]);
        order_folders(&mut folders, true);
        assert_eq!(folders.each_ref().map(|f| f.name.as_str()), ["Disc 10", "Disc 2", "Disc 1"]);
    }

    #[test]
    fn folder_order_keeps_track_positions_within_groups() {
        let track = |title: &str, artist: &str, duration| Song { id: "same".into(), title: title.into(), artist: artist.into(), duration, ..Default::default() };
        let songs = vec![track("Part 10", "Björk", 20), track("Intro", "Air", 30), track("part 2", "Björk", 10)];
        let order = |sort, reversed| folder_song_order(songs.clone(), sort, reversed);
        assert_eq!(order(FolderSort::Original, false), [0, 1, 2]);
        assert_eq!(order(FolderSort::Original, true), [2, 1, 0]);
        assert_eq!(order(FolderSort::Title, false), [1, 2, 0]);
        assert_eq!(order(FolderSort::Artist, true), [0, 2, 1]);
        assert_eq!(order(FolderSort::Album, true), [0, 1, 2]);
        assert_eq!(order(FolderSort::Longest, false), [1, 0, 2]);
    }

    fn song(disc: u32) -> Song {
        Song { disc_number: disc, ..Default::default() }
    }

    /// A playlist counts what its source says when that is more than it lists (YouTube's songs it no
    /// longer plays), so the count it showed while filling holds once the whole has come.
    #[test]
    fn a_playlist_counts_what_its_source_says_where_that_is_more() {
        let count = |said: u32, listed: usize| PlaylistDetail::new(Playlist { song_count: Some(said), ..Default::default() }, vec![song(1); listed]).total;
        assert_eq!((count(248, 244), count(0, 3), count(2, 3)), (248, 3, 3));
    }

    /// An artist's releases count their songs only when every one says how many it holds: a service's
    /// album that does not leaves the count unsaid, not short.
    #[test]
    fn an_artists_songs_are_counted_only_when_every_release_says() {
        let album = |id: &str, songs: u32| Album { id: id.into(), song_count: songs, ..Album::default() };
        let count = |albums: Vec<Album>| ArtistDetail::new(Artist::default(), albums, Vec::new()).release_songs;
        assert_eq!(count(vec![album("a", 10), album("b", 3)]), Some(13));
        assert_eq!(count(vec![album("a", 1), album("b", 0), album("c", 0)]), None, "a merged page of a library's album and a service's");
        assert_eq!(count(Vec::new()), Some(0));
        assert_eq!(count(vec![album("a", u32::MAX), album("b", 1)]), Some(u32::MAX), "a service's counts past the type's end stop at it");
    }

    /// A release the server lists twice (issue #264) is on the page once, on one shelf, counted once.
    #[test]
    fn an_artists_release_listed_twice_is_shown_once() {
        let album = |id: &str, source: Option<&str>| Album { id: id.into(), source: source.map(Into::into), song_count: 4, year: 2001, ..Album::default() };
        let d = ArtistDetail::new(Artist::default(), vec![album("x", None), album("y", None), album("x", None), album("x", Some("ext"))], Vec::new());
        assert_eq!(d.albums.iter().map(|a| (a.id.as_str(), a.source.as_deref())).collect::<Vec<_>>(), [("x", None), ("y", None), ("x", Some("ext"))]);
        assert_eq!(d.groups.iter().map(|g| g.albums.len()).sum::<usize>(), 3);
        assert_eq!(d.release_songs, Some(12));
    }

    #[test]
    fn album_playing_row_survives_a_provider_download() {
        let local = Song {
            id: "local".into(),
            album_id: Some("album".into()),
            album: "Drum And Bass And Waltz".into(),
            artist: "artist".into(),
            title: "Drum And Bass And Waltz (Just Raw)".into(),
            track: 2,
            ..Default::default()
        };
        let remote = Song { id: "ext-deezer-song-2".into(), is_external: true, disc_number: 1, ..local.clone() };
        let first = Song { id: "first".into(), title: "Drum And Bass And Waltz".into(), track: 1, ..local.clone() };
        let refreshed = [first, local.clone()];
        assert_eq!(album_playing_row(&refreshed, &remote, false), Some(1));
        assert_eq!(album_playing_row(std::slice::from_ref(&remote), &local, false), Some(0));
        assert_eq!(album_playing_row(&[remote.clone(), local.clone()], &local, false), Some(1));
        assert_eq!(album_playing_row(&[local.clone(), local.clone()], &remote, false), None);
        let external = Song { album_id: Some("ext-applemusic-album-617283921".into()), ..remote.clone() };
        assert_eq!(album_playing_row(&refreshed, &external, false), None);
        assert_eq!(album_playing_row(&refreshed, &external, true), Some(1));
        assert_eq!(album_playing_row(&refreshed, &Song { album: "Another release".into(), ..external }, true), None);
        for other in [
            Song { source: Some("other".into()), ..local.clone() },
            Song { album_id: Some("other".into()), ..local.clone() },
            Song { disc_number: 2, ..local.clone() },
            Song { title: "Drum And Bass And Waltz".into(), ..local.clone() },
            Song { track: 1, ..local.clone() },
        ] {
            assert_eq!(album_playing_row(&[other], &remote, false), None);
        }
        assert_eq!(album_playing_row(&refreshed, &Song { id: "another".into(), ..local }, false), None);
    }

    #[test]
    fn album_pages() {
        let album = Album { artist: "Björk".into(), ..Default::default() };
        let songs = vec![song(2), song(0), song(1), song(2)];
        let titles = vec![DiscTitle { disc: 2, title: "Bonus".into() }, DiscTitle { disc: 1, title: " ".into() }];
        let g = album_discs(&album, &songs, &titles);
        assert_eq!(g.iter().map(|x| (x.disc, x.headed, x.title.as_str(), x.songs.clone())).collect::<Vec<_>>(), [(1, true, "", vec![1, 2]), (2, true, "Bonus", vec![0, 3])]);
        let one = album_discs(&album, &[song(1), song(1)], &[]);
        assert_eq!((one.len(), one[0].headed), (1, false));

        // Album rows omit album artist.
        let album = Album { artist: "Björk".into(), ..Default::default() };
        let by = |artist: &str, explicit_status| Song { artist: artist.into(), explicit_status, ..Default::default() };
        let d = AlbumDetail::new(album, vec![by("BJÖRK", nori_model::ExplicitStatus::Unmarked), by("Björk", nori_model::ExplicitStatus::Explicit), by("Thom Yorke", nori_model::ExplicitStatus::Clean)], vec![]);
        assert_eq!(d.discs[0].lines, ["", "🅴 ", "Thom Yorke"]);
        assert_eq!(d.seconds, 0);
    }

    #[test]
    fn artist_pages() {
        let artist = Artist { name: "Björk".into(), ..Default::default() };
        let album = |artist: &str, year: u32| Album { artist: artist.into(), year, ..Default::default() };
        let d = ArtistDetail::new(artist, vec![album("björk", 1997), album("Björk & Thom Yorke", 2001), album("Björk", 0)], Vec::new());
        assert_eq!(d.albums.iter().map(|a| a.subtitle.as_str()).collect::<Vec<_>>(), ["1997", "2001", ""]);

        // Releases by kind newest first.
        let a = |year: u32, types: &[&str], comp: bool| Album { year, release_types: types.iter().map(|t| t.to_string()).collect(), is_compilation: comp, ..Default::default() };
        let albums = vec![a(2001, &[], false), a(2010, &["album", "live"], false), a(2005, &["single"], false), a(2003, &["ep"], false), a(2020, &[], false), a(1999, &[], true)];
        let g = release_groups(&albums);
        let got: Vec<(ReleaseKind, Vec<u32>)> = g.iter().map(|x| (x.kind, x.albums.clone())).collect();
        assert_eq!(
            got,
            [
                (ReleaseKind::Album, vec![4, 0]),
                (ReleaseKind::Ep, vec![3]),
                (ReleaseKind::Single, vec![2]),
                (ReleaseKind::Live, vec![1]),
                (ReleaseKind::Compilation, vec![5]),
            ]
        );
    }

    /// Taggers write their own words; a type nori doesn't know is no shelf of its own.
    #[test]
    fn a_release_goes_on_the_shelf_of_its_first_known_type() {
        for (types, compilation, kind) in [
            (&["EP"][..], false, ReleaseKind::Ep),
            (&["ep", "remix"][..], false, ReleaseKind::Ep),
            (&["Album", "Live"][..], false, ReleaseKind::Live),
            (&["LP", "Album"][..], false, ReleaseKind::Album),
            (&["Remastered", "EP"][..], false, ReleaseKind::Ep),
            (&["Normal release"][..], false, ReleaseKind::Album),
            (&["ELEAS"][..], false, ReleaseKind::Album),
            (&["WEB"][..], true, ReleaseKind::Compilation),
            (&["Album"][..], true, ReleaseKind::Album),
        ] {
            let album = Album { release_types: types.iter().map(|t| t.to_string()).collect(), is_compilation: compilation, ..Default::default() };
            assert_eq!(release_kind(&album), kind, "{types:?}");
        }
    }

    #[test]
    fn releases_go_newest_first_by_date_then_year() {
        let date = |year, month, day| Some(ReleaseDate { year, month, day });
        let a = |year: u32, release_date, original_release_date| Album { year, release_date, original_release_date, ..Default::default() };
        for (k, (albums, order)) in [
            (vec![a(2026, date(2026, Some(1), Some(9)), None), a(2026, date(2026, Some(3), Some(20)), None), a(2026, date(2026, Some(6), Some(5)), None)], vec![2, 1, 0]),
            (vec![a(2026, date(2026, Some(6), Some(5)), None), a(2026, date(2026, Some(6), Some(12)), None), a(2026, date(2026, Some(6), None), None)], vec![1, 0, 2]),
            (vec![a(2011, date(2011, Some(5), Some(2)), date(1997, Some(9), None)), a(2003, None, None)], vec![1, 0]),
            (vec![a(2020, None, None), a(2026, None, None), a(2020, None, None), a(2026, date(2026, Some(2), None), None)], vec![3, 1, 0, 2]),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(release_groups(&albums)[0].albums, order, "case {k}");
        }
    }

    #[test]
    fn songs_are_found_by_title_and_artist() {
        let s = Song { title: "Jóga".into(), artist: "Björk".into(), album: "Homogenic".into(), ..Default::default() };
        let found = |q: &str| Find::new(q).keeps_song(&s);
        assert_eq!([found("JÓG"), found("bjö"), found("homogenic"), found(" ")], [true, true, false, true]);
        assert_eq!(song_index(vec![s.clone()]).view("homogenic".into()).rows, Vec::<u32>::new());
    }

    #[test]
    fn search_keeps_non_ascii_case_matches_and_each_row_once() {
        let index = TextIndex::new(vec![
            vec![],
            vec!["B-side".into(), "Lódź".into()],
            vec!["ŁÓDŹ".into(), "Lodz".into()],
            vec!["LODZ".into()],
            vec!["Σίγμα".into(), "夜".into()],
        ]);
        assert_eq!(index.ranked("lodz".into()), [2, 3, 1]);
        assert_eq!(index.view("łódź".into()).rows, [1, 2, 3]);
        assert_eq!(index.ranked("ς".into()), [4], "final sigma matches by uppercase");
        assert_eq!(index.ranked("夜".into()), [4]);
        assert!(index.ranked("lodz ".into()).is_empty());
    }

    #[test]
    fn filters_and_search() {
        let idx = TextIndex::new(vec![vec!["abba".into()], vec!["Björk".into()], vec!["!!!".into()], vec!["Beck".into(), "x".into()], vec!["ßuper".into()]]);
        let all = idx.view("  ".into());
        assert_eq!(all.rows, [0, 1, 2, 3, 4]);
        let l: Vec<(&str, u32)> = all.letters.iter().map(|x| (x.letter.as_str(), x.row)).collect();
        assert_eq!(l, [("#", 2), ("A", 0), ("B", 1), ("ß", 4)]);
        assert!(all.show_letters);
        assert!(!idx.view("b".into()).show_letters, "three letters or fewer");
        assert_eq!(idx.view("BJÖ".into()).rows, [1]);
        assert_eq!(idx.view("bjo".into()).rows, [1], "a letter without its accent");
        assert_eq!(idx.view("X".into()).rows, [3]);
        assert_eq!(biography("Hello <a href=x>more</a>".into()), "Hello ");
        let info = |bio: &str, mbid: &str| nori_model::model::ArtistInfo {
            biography: Some(bio.into()),
            music_brainz_id: Some(mbid.into()),
            last_fm_url: Some(String::new()),
            similar: vec![Artist { id: "ar2".into(), ..Default::default() }, Artist { name: "Not here".into(), ..Default::default() }],
            ..Default::default()
        };
        let about = ArtistAbout::of(info(" Hello <a href=x>Read more on Last.fm</a>", "mb1"));
        assert_eq!((about.biography.as_deref(), about.last_fm, about.musicbrainz.as_deref()), (Some("Hello"), None, Some("https://musicbrainz.org/artist/mb1")));
        assert_eq!(about.similar.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["ar2"], "only those the source can open");
        let bare = ArtistAbout::of(nori_model::model::ArtistInfo { biography: Some("<a href=x>more</a>".into()), ..Default::default() });
        assert!(bare.is_empty(), "a biography that is only the server's link is none");

        // Filter.
        assert_eq!((filter_offered(12, false), filter_offered(13, false), filter_offered(3, true)), (false, true, true));
        let a = |id: &str| nori_model::Artist { id: id.into(), ..Default::default() };
        assert_eq!(similar_artists(vec![a(""), a("x")]).len(), 1);
        let ids = |v: Vec<nori_model::Artist>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(similar_artists(vec![a("x"), a("y"), a("x")])), ["x", "y"], "an artist the server names twice is listed once");
        let other = nori_model::Artist { source: Some("ext".into()), ..a("x") };
        assert_eq!(similar_artists(vec![a("x"), other]).len(), 2, "one id from two sources is two artists");

        // A search puts names before descriptions.
        let idx = TextIndex::new(vec![
            vec!["Keep albums gapless".into(), "No mixing".into()],
            vec!["AMOLED black".into(), "Pixels off".into()],
            vec!["Crossfade".into(), "Songs fade, gapless otherwise".into()],
            vec!["Gapless".into(), "".into()],
        ]);
        assert_eq!(idx.ranked("gapless".into()), [0, 3, 2]);
        assert_eq!(idx.ranked("OLED".into()), [1]);
        assert!(idx.ranked(" ".into()).is_empty());
    }

    #[test]
    fn a_newer_answer_keeps_each_items_key() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(row_keys(ids(&["a", "b", "a", "a"])), ["a", "b", "a#2", "a#3"]);
        // `b` moved up, the second `a` went, `c` came.
        assert_eq!(newer_places(ids(&["a", "x", "a", "b"]), ids(&["b", "a", "x", "c"])), [Some(3), Some(0), Some(1), None]);
        assert_eq!(newer_places(ids(&["a", "b"]), ids(&["a", "b", "c"])), [Some(0), Some(1), None], "a filled-in page adds at its end");
    }

    #[test]
    fn page_queue() {
        let album = AlbumDetail::new(Album { id: "al".into(), ..Default::default() }, vec![], vec![]);
        assert_eq!(album.queue.origin(), PageOrigin::new(OriginKind::Album, "al"));
        let artist = ArtistDetail::new(Artist { id: "ar".into(), ..Default::default() }, vec![Album { id: "al".into(), ..Default::default() }], Vec::new());
        assert_eq!(artist.queue.origin(), PageOrigin::new(OriginKind::Artist, "ar"), "the artist, not its albums");
        let playlist = PlaylistDetail::new(Playlist { id: "pl".into(), ..Default::default() }, vec![]);
        assert_eq!(playlist.queue.origin_ref(), &PageOrigin::new(OriginKind::Playlist, "pl"));

        // Hero buttons follow own queue.
        // Another page's queue playing and shuffling: this page shows Play and Shuffle, and both start its own.
        let away = hero_buttons(false, true, false, true, true);
        assert_eq!((away.shuffle_lit, away.pausing, away.play_press, away.shuffle_press), (false, false, HeroPress::Start, HeroPress::Start));
        assert!(away.play_enabled && away.shuffle_enabled);
        assert_eq!(away.pack() & 0b100, 0, "Play, not Pause");
        let here = hero_buttons(true, false, true, true, true);
        assert_eq!((here.shuffle_lit, here.pausing, here.play_press, here.shuffle_press), (false, true, HeroPress::Toggle, HeroPress::Start));
        let unshuffled = hero_buttons(true, true, false, false, false);
        assert!(unshuffled.pausing, "playing pauses too");
        assert_eq!((unshuffled.shuffle_lit, unshuffled.shuffle_enabled, unshuffled.shuffle_press), (false, false, HeroPress::Start), "shuffle always starts a fresh shuffled queue");
        let waiting = hero_buttons(false, false, false, false, false);
        assert!(!waiting.play_enabled && !waiting.shuffle_enabled);
        assert!(hero_buttons(true, false, false, false, false).play_enabled, "its own queue can always be resumed");
        // Shuffle unlit, enabled, pausing, Play enabled, Shuffle starts fresh (0), Play toggles (1).
        assert_eq!(here.pack(), 0b10 | 0b100 | 0b1000 | 1 << 6);
        assert_eq!(waiting.pack(), 0);
    }

    #[test]
    fn playlist_header_uses_only_visible_library_notes() {
        let note = |id: &str, text: &str, show| playlist_header_note(&Playlist {
            id: id.into(), comment: Some(text.into()), ..Default::default()
        }, show);
        assert_eq!(note("pl", "Road trip", true).as_deref(), Some("Road trip"));
        assert_eq!(note("pl", "Road trip", false), None);
        assert_eq!(note("ext-123", "Channel", true), None);
        assert_eq!(note("pl", "  ", true), None);
        assert_eq!(note("pl", "Auto-imported from 'mix.m3u'", true), None);
    }

    #[test]
    fn description_hides_import_note() {
        let d = |c: &str, show| playlist_description(Some(c.into()), show);
        assert_eq!(d("Late night driving", true).as_deref(), Some("Late night driving"));
        assert_eq!(d("Auto-imported from 'Glitch.m3u8'", true), None);
        assert_eq!(d("Auto-imported from 'x.m3u' plus my own notes", true).as_deref(), Some("Auto-imported from 'x.m3u' plus my own notes"));
        assert_eq!(d("Late night driving", false), None);
        assert_eq!((d("  ", true), playlist_description(None, true)), (None, None));
    }

}
