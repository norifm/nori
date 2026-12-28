//! Which of an answer's songs, albums and artists are what was searched for, and which only share a word
//! with it. Sources disagree on it: a server lists whatever holds the words, a provider pads its answer.

use std::cmp::Reverse;
use std::collections::HashSet;

use nori_model::letters::{is_filler, misspelled, song_words, telling_words, words};
use nori_model::{Album, Artist, SearchResult, Song};

/// Words in what a title adds that make it another take on the song.
const TAKES: [&str; 18] = ["8d", "acapella", "acoustic", "bootleg", "cover", "demo", "instrumental", "karaoke", "live", "mashup", "nightcore", "remix", "reverb", "rework", "slowed", "sped", "tribute", "vip"];

/// Words in what a title adds that make it someone else's copy of the song.
const COPIES: [&str; 7] = ["cover", "famous", "karaoke", "originally", "parody", "style", "tribute"];

/// Fewer songs than this holding a query's many words are no list of their own.
const FEW: usize = 5;

/// A typed word shorter than this is the start of too many names to stand for one.
const PREFIX: usize = 3;

/// A search's telling words, folded.
pub(crate) struct Query {
    words: Vec<String>,
    /// A slip of the finger in a word counts as the word.
    loose: bool,
}

impl Query {
    pub fn new(query: &str) -> Self {
        Query { words: telling_words(query), loose: false }
    }

    /// Whether every word is in `text`, the last perhaps half typed, or run together or apart ("acdc",
    /// "AC/DC").
    fn within(&self, text: &[String]) -> bool {
        let joined = |a: &str, b: &str, whole: &str| whole.strip_prefix(a).is_some_and(|rest| rest == b);
        let mut i = 0;
        while let Some(q) = self.words.get(i) {
            if text.iter().any(|w| self.same(i, w)) || text.windows(2).any(|w| joined(&w[0], &w[1], q)) {
                i += 1;
            } else if self.words.get(i + 1).is_some_and(|next| text.iter().any(|w| joined(q, next, w))) {
                i += 2;
            } else {
                return false;
            }
        }
        !self.words.is_empty()
    }

    /// Whether `w` is, or starts with, the query's word at `i`; scripts without spaces run words together.
    fn same(&self, i: usize, w: &str) -> bool {
        let q = self.words[i].as_str();
        let last = i + 1 == self.words.len();
        w.starts_with(q) || (!q.is_ascii() && w.contains(q)) || (self.loose && misspelled(q, w, last).is_some())
    }

    /// Whether the query says all of `name`.
    fn says(&self, name: &[String]) -> bool {
        let mut telling = name.iter().filter(|w| !is_filler(w)).peekable();
        telling.peek().is_some() && telling.all(|w| (0..self.words.len()).any(|i| self.words[i] == *w || (self.words[i].chars().count() >= PREFIX && self.same(i, w))))
    }

    /// Whether the query is a song's or an album's name and, if it says more, its artist: "sleepless pan-pot".
    pub fn names(&self, name: &str, artist: &str) -> bool {
        self.says(&parted(name).0) && self.within(&[words(name), words(artist)].concat())
    }

    /// Whether `name` is all the query says, give or take a filler.
    fn is(&self, name: &[String]) -> bool {
        self.says(name) && self.within(name)
    }

    fn asks_for(&self, kinds: &[&str]) -> bool {
        self.words.iter().any(|w| kinds.contains(&w.as_str()))
    }
}

/// `title` without what it adds in brackets or after " - ", and what it adds.
fn parted(title: &str) -> (Vec<String>, Vec<String>) {
    let (name, after) = title.split_once(" - ").filter(|(name, _)| !name.trim().is_empty()).unwrap_or((title, ""));
    let (mut bare, mut added, mut depth) = (String::new(), String::new(), 0u32);
    for c in name.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => bare.push(c),
            _ => added.push(c),
        }
    }
    added.push(' ');
    added.push_str(after);
    let bare = words(&bare);
    if bare.is_empty() { (words(title), Vec::new()) } else { (bare, words(&added)) }
}

/// A song in the words a query is held against.
struct Row {
    /// The title, bare, and what it adds.
    title: Vec<String>,
    added: Vec<String>,
    /// The title and the artist's line.
    whole: Vec<String>,
    album: Vec<String>,
    /// Each artist it credits.
    artists: Vec<Vec<String>>,
    /// In the library, not a provider's.
    owned: bool,
}

fn owned(external: bool, created: &Option<String>) -> bool {
    !external && created.is_some()
}

impl Row {
    fn of(s: &Song) -> Self {
        let (title, added) = parted(&s.title);
        let line = words(&s.artist);
        let mut whole = words(&s.title);
        whole.extend(line.iter().cloned());
        let mut artists: Vec<Vec<String>> = s.artists.iter().map(|a| words(&a.name)).collect();
        if artists.is_empty() {
            artists.push(line);
        }
        Row { title, added, whole, album: parted(&s.album).0, artists, owned: owned(s.is_external, &s.created) || s.path.is_some() }
    }

    fn by(&self, names: &HashSet<Vec<String>>) -> bool {
        self.artists.iter().any(|a| names.contains(a))
    }

    fn adds(&self, kinds: &[&str]) -> bool {
        self.added.iter().any(|w| kinds.contains(&w.as_str()))
    }
}

/// Where a song stands in the answer, first to last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// Its title and artist are what was asked for, or it is on the album that was.
    Asked,
    /// Another take on what was asked for: a remix, a live recording.
    Take,
    /// On an album the query names.
    Album,
    /// More by the artist the query names.
    Artist,
    /// Nothing in it says why it was found.
    Other,
}

/// What the songs that answer a query say of its albums and artists.
pub(crate) struct Answered {
    query: Query,
    /// The artists the query names.
    named: HashSet<Vec<String>>,
    /// Whether the top song is called what was asked for.
    titled: bool,
    /// Whether a provider's rows that answer nothing go, as others answer.
    prunes: bool,
    /// The albums and artists of the songs kept.
    albums: HashSet<(Option<String>, String)>,
    artists: HashSet<Vec<String>>,
    /// Whether anything found is in the library.
    library: bool,
}

/// `found`'s songs with those that answer `query` first: by title and artist, whatever the order of the
/// words, the song itself before other takes on it and the named artist's own before others'; then those on
/// an album it names, then more by the artist. Among equals, in a library, one called just that leads, then
/// the most played; a provider's keep its order, which is by popularity. What answers nothing goes last, and
/// a provider's goes altogether where others answer; a library's row stays, as its server may know why it
/// answers (a composer, a sort name). Without an answer as typed, one with a slip of the finger counts.
pub(crate) fn arrange(found: &mut SearchResult, query: &str) -> Answered {
    let mut q = Query::new(query);
    let mut rows: Vec<(Row, Song)> = std::mem::take(&mut found.songs).into_iter().map(|s| (Row::of(&s), s)).collect();
    let on_album = |q: &Query, r: &Row| q.says(&r.album) && q.within(&[&r.whole[..], &r.album[..]].concat());
    let answers = |q: &Query, r: &Row| q.within(&r.whole) || on_album(q, r);
    let library = rows.iter().any(|(r, _)| r.owned) || found.albums.iter().any(|a| owned(a.is_external, &a.created));
    if !rows.iter().any(|(r, _)| answers(&q, r)) {
        q.loose = true;
        if !rows.iter().any(|(r, _)| answers(&q, r)) {
            q.words = song_words(query);
        }
    }
    let answering = |q: &Query| rows.iter().filter(|(r, _)| q.within(&r.whole)).map(|(r, _)| r).collect::<Vec<_>>();
    let mut named: HashSet<Vec<String>> = rows.iter().filter(|(r, _)| answers(&q, r)).flat_map(|(r, _)| &r.artists).filter(|a| q.says(a)).cloned().collect();
    // A word that is one artist's name and many songs' title ("Sleepless") names no artist.
    let own = answering(&q).iter().filter(|r| r.by(&named)).count();
    if own < answering(&q).iter().filter(|r| !r.adds(&COPIES)).count().saturating_sub(own) {
        named.clear();
    }
    // An album is called so and its artist has no song that is: the album is meant, and its songs answer as
    // well as someone's song called like it.
    let meant = found.albums.iter().map(|a| (parted(&a.name).0, words(&a.artist))).find(|(name, artist)| {
        q.says(name) && q.within(&[&name[..], &artist[..]].concat()) && !answering(&q).iter().any(|r| r.artists.contains(artist))
    });
    if let Some((_, artist)) = &meant {
        named.insert(artist.clone());
    }
    let on_meant = |r: &Row| meant.as_ref().is_some_and(|(name, artist)| r.artists.contains(artist) && (r.album.is_empty() || r.album == *name));
    // The artist's own song is there: a provider's karaoke version or tribute is not wanted too.
    let whole = !q.asks_for(&COPIES) && rows.iter().any(|(r, _)| r.by(&named) && q.within(&r.whole));
    let place = |r: &Row| match () {
        _ if on_meant(r) => Place::Asked,
        _ if whole && !r.owned && !r.by(&named) && (r.adds(&COPIES) || !q.within(&r.whole)) => Place::Other,
        _ if q.within(&r.whole) && r.adds(&TAKES) && !r.added.iter().any(|w| q.words.contains(w)) => Place::Take,
        _ if q.within(&r.whole) => Place::Asked,
        _ if on_album(&q, r) => Place::Album,
        _ if r.by(&named) => Place::Artist,
        _ => Place::Other,
    };
    // Many words that few titles hold, with no artist, album or version among them, may be a mood.
    let mood = named.is_empty() && meant.is_none() && !q.asks_for(&TAKES) && q.words.len() > 2 && answering(&q).len() < FEW;
    // A letter or two do not tell yet what is wanted.
    let typing = q.words.len() == 1 && q.words[0].is_ascii() && q.words[0].len() < PREFIX;
    let prunes = !mood && !typing && rows.iter().any(|(r, _)| place(r) != Place::Other);
    if prunes {
        rows.retain(|(r, _)| r.owned || place(r) != Place::Other);
    }
    rows.sort_by_cached_key(|(r, s)| {
        let place = place(r);
        let others = place != Place::Other && !r.by(&named) && !on_meant(r);
        (place, others, library && place != Place::Other && !q.says(&r.title), Reverse(s.play_count))
    });
    let titled = rows.first().is_some_and(|(r, _)| q.within(&r.whole) && q.says(&r.title));
    let albums = rows.iter().filter_map(|(_, s)| Some((s.source.clone(), s.album_id.clone()?))).collect();
    let artists = rows.iter().flat_map(|(r, _)| r.artists.iter().cloned()).collect();
    found.songs = rows.into_iter().map(|(_, s)| s).collect();
    Answered { query: q, named, titled, prunes, albums, artists, library }
}

/// Drops from a later `page` of `query`'s answer what [`arrange`] would have, had it come with what is `shown`.
pub(crate) fn prune_page(page: &mut SearchResult, shown: &SearchResult, query: &str) {
    let mut whole = SearchResult {
        songs: shown.songs.iter().chain(&page.songs).cloned().collect(),
        albums: shown.albums.iter().chain(&page.albums).cloned().collect(),
        artists: shown.artists.iter().chain(&page.artists).cloned().collect(),
        ..Default::default()
    };
    arrange(&mut whole, query).prune(&mut whole);
    fn keep<T: crate::merged::OneItem>(page: &mut Vec<T>, whole: &[T]) {
        let kept: HashSet<(&Option<String>, &str)> = whole.iter().map(|i| (i.source(), i.id())).collect();
        page.retain(|i| kept.contains(&(i.source(), i.id())));
    }
    keep(&mut page.songs, &whole.songs);
    keep(&mut page.albums, &whole.albums);
    keep(&mut page.artists, &whole.artists);
}

impl Answered {
    /// Whether the album is what was asked for, by its name or its name and artist.
    pub fn is_album(&self, a: &Album) -> bool {
        !self.titled && self.query.names(&a.name, &a.artist)
    }

    /// Whether the album's name and artist hold the query's words.
    pub fn in_album(&self, a: &Album) -> bool {
        self.query.within(&[words(&a.name), words(&a.artist)].concat())
    }

    /// Whether the artist is the one asked for: the query names them, and is no song's title.
    pub fn is_artist(&self, a: &Artist) -> bool {
        let name = words(&a.name);
        self.named.contains(&name) || (self.named.is_empty() && !self.titled && self.query.is(&name))
    }

    pub fn in_artist(&self, a: &Artist) -> bool {
        self.query.within(&words(&a.name))
    }

    /// Drops a provider's albums and artists that neither answer nor made a song that does.
    pub fn prune(&self, found: &mut SearchResult) {
        if !self.prunes {
            return;
        }
        let by_named = |line: &str| self.named.contains(&words(line));
        found.albums.retain(|a| owned(a.is_external, &a.created) || self.in_album(a) || by_named(&a.artist) || self.albums.contains(&(a.source.clone(), a.id.clone())));
        found.artists.retain(|a| (self.library && !a.is_external) || self.is_artist(a) || self.in_artist(a) || self.artists.contains(&words(&a.name)));
    }
}

#[cfg(test)]
mod tests {
    use crate::search::{ranked, search_layout, SearchKind};
    use nori_model::{Album, Artist, ArtistRef, SearchResult, Song};

    /// A provider's song.
    fn song(title: &str, artist: &str) -> Song {
        let artists = artist.split(" & ").map(|name| ArtistRef { id: name.into(), name: name.into() }).collect();
        Song { id: format!("{title}/{artist}"), title: title.into(), artist: artist.into(), artist_id: Some(artist.into()), artists, ..Default::default() }
    }

    fn mine(title: &str, artist: &str, album: &str, play_count: u32) -> Song {
        Song { album: album.into(), album_id: Some(album.into()), play_count, created: Some("2025".into()), ..song(title, artist) }
    }

    fn album(name: &str, artist: &str) -> Album {
        Album { id: name.into(), name: name.into(), artist: artist.into(), artist_id: Some(artist.into()), ..Default::default() }
    }

    fn artist(name: &str) -> Artist {
        Artist { id: name.into(), name: name.into(), ..Default::default() }
    }

    fn titles(query: &str, songs: &[Song]) -> Vec<String> {
        ranked(SearchResult { songs: songs.to_vec(), ..Default::default() }, query).songs.into_iter().map(|s| s.title).collect()
    }

    #[test]
    fn either_order_fillers_accents_and_slips_name_the_same_song() {
        let songs = [song("Gdzie jesteś", "Someone"), song("Sleepless (Remix)", "Pan-Pot"), song("Sleepless", "Pan-Pot"), song("Sleepless Nights", "Another"), song("Małomiasteczkowy", "Dawid Podsiadło")];
        for query in ["Sleepless Pan-Pot", "pan-pot sleepless", "Pan-Pot - Sleepless (Original Mix)", "sleepless by panpot", "slepless pan pot", "sleepless pan pot official video"] {
            assert_eq!(titles(query, &songs), ["Sleepless", "Sleepless (Remix)"], "{query}");
        }
        assert_eq!(titles("sleepless pan-pot remix", &songs), ["Sleepless (Remix)", "Sleepless"]);
        assert_eq!(titles("Sleepless - Remastered 2011 Pan-Pot", &songs), ["Sleepless", "Sleepless (Remix)"]);
        for query in ["malomiasteczkowy podsiadlo", "Dawid Podsiadło małomiasteczkowy", "malomiasteczkwy"] {
            assert_eq!(titles(query, &songs), ["Małomiasteczkowy"], "{query}");
        }
        assert_eq!(titles("no such thing here", &songs).len(), songs.len(), "nothing answers: all stay");
    }

    #[test]
    fn the_named_artist_leads_and_copies_go() {
        let songs = [song("Numb (Linkin Park Cover)", "Marpha"), song("Numb", "Linkin Park"), song("In the End", "Linkin Park"), song("Numb", "Someone")];
        assert_eq!(titles("numb linkin park", &songs), ["Numb", "In the End"]);
        assert_eq!(titles("linkin park", &songs), ["Numb", "In the End"]);
        assert_eq!(titles("numb linkin park cover", &songs), ["Numb (Linkin Park Cover)"]);
        // One artist's name, many songs' title.
        let songs = [song("Lost", "Sleepless"), song("Sleepless", "A"), song("Sleepless", "B"), song("Sleepless", "C")];
        assert_eq!(titles("sleepless", &songs).len(), 4);
        // Words of a mood say what is wanted, not the title.
        let songs = [song("Songs to Fall Asleep To", "Rain"), song("Weightless", "Marconi Union"), song("Nocturne", "Chopin")];
        assert_eq!(titles("songs to fall asleep to", &songs).len(), 3);
    }

    #[test]
    fn a_library_keeps_every_row_and_leads_with_what_is_played() {
        let songs = [mine("Hello Goodbye", "The Beatles", "1", 0), mine("Hello", "Adele", "25", 0), mine("Kashmir", "Hello Composer's Band", "x", 0), mine("Kashmir", "Led Zeppelin", "y", 90)];
        assert_eq!(titles("hello", &songs), ["Hello", "Hello Goodbye", "Kashmir", "Kashmir"], "the title asked for, then titles with it; a row the server found by something else stays, last");
        let songs = [mine("Queen of Hearts", "Juice Newton", "q", 9), mine("Bicycle Race", "Queen", "Jazz", 1), mine("Bohemian Rhapsody", "Queen", "Opera", 7), mine("Innuendo", "Queen", "Innuendo", 0)];
        let r = ranked(SearchResult { songs: songs.to_vec(), artists: vec![artist("Queensrÿche"), artist("Queen")], ..Default::default() }, "queen");
        assert_eq!(r.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Bohemian Rhapsody", "Bicycle Race", "Innuendo", "Queen of Hearts"]);
        assert_eq!(r.artists[0].name, "Queen");
    }

    #[test]
    fn an_albums_name_brings_up_the_album_and_its_songs() {
        let songs = [song("Giorgio by Moroder", "Daft Punk"), song("Random Access Memories", "Somebody"), song("Instant Crush", "Daft Punk"), song("Unrelated", "Else")];
        let r = ranked(SearchResult { songs: songs.to_vec(), albums: vec![album("Homework", "Daft Punk"), album("Random Access Memories (10th Anniversary Edition)", "Daft Punk"), album("Else", "Nobody")], ..Default::default() }, "random access memories");
        assert_eq!(r.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Giorgio by Moroder", "Instant Crush", "Random Access Memories"], "the album's before one called like it");
        assert_eq!(r.albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Random Access Memories (10th Anniversary Edition)", "Homework"]);
        let fans = vec![artist("Random Access Memories"), artist("Daft Punk")];
        let r = ranked(SearchResult { songs: songs.to_vec(), albums: vec![album("Random Access Memories", "Daft Punk")], artists: fans, ..Default::default() }, "random access memories");
        assert_eq!(r.artists[0].name, "Daft Punk", "the album's artist before a fan called like it");
        // In a library the songs say their album.
        let songs = [mine("Come Together", "The Beatles", "Abbey Road", 3), mine("Abbey Road Medley", "Tribute", "Covers", 0), mine("Something", "The Beatles", "Abbey Road", 8)];
        let r = ranked(SearchResult { songs: songs.to_vec(), albums: vec![album("Covers", "Tribute"), album("Abbey Road", "The Beatles")], ..Default::default() }, "abbey road beatles");
        assert_eq!(r.songs[0].title, "Something");
        assert_eq!(r.albums[0].name, "Abbey Road");
        assert_eq!(search_layout(&r, "abbey road").top.map(|t| (t.kind, t.at)), Some((SearchKind::Albums, 0)));
        // A title track leads its album.
        let songs = [song("Beat It", "Michael Jackson"), song("Thriller", "Michael Jackson")];
        assert_eq!(ranked(SearchResult { songs: songs.to_vec(), albums: vec![album("Thriller", "Michael Jackson")], ..Default::default() }, "thriller").songs[0].title, "Thriller");
    }
}
