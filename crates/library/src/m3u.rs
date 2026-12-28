//! M3U import: reads whatever is out there (BOM, CRLF, no `#EXTINF` at all, Windows paths) and
//! resolves entries against the local index, since a Subsonic server has no paths to match.

use nori_db as db;
use nori_model::model::*;
use rusqlite::{params, Connection};

/// Only file-backed lists have paths a player on this device can open.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn local_playlist_id(id: String) -> bool {
    id.starts_with("local-new-") || id.starts_with("local-pl-")
}

/// UTF-8 extended M3U. Keep duplicate entries and never let a tag introduce a path.
pub fn export(playlist: &Playlist, songs: &[Song]) -> Option<String> {
    use std::fmt::Write;
    if playlist.mixed || !local_playlist_id(playlist.id.clone()) {
        return None;
    }
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let mut text = format!("#EXTM3U\n#PLAYLIST:{}\n", one_line(&playlist.name));
    for song in songs {
        let path = song.path.as_deref()?;
        if path.trim().is_empty() || path.contains(['\r', '\n']) || path.starts_with('#') {
            return None;
        }
        writeln!(text, "#EXTINF:{},{} - {}\n{path}", song.duration, one_line(&song.artist), one_line(&song.title)).ok()?;
    }
    Some(text)
}

#[cfg(feature = "ffi")]
#[uniffi::export]
pub fn playlist_m3u(playlist: Playlist, songs: Vec<Song>) -> Option<String> {
    export(&playlist, &songs)
}

/// The name an imported file's playlist gets: the file's own name without its folders or extension,
/// "Imported" when the picker said nothing about it.
fn m3u_playlist_name(file: Option<String>) -> String {
    let Some(f) = file else { return "Imported".into() };
    let base = f.rsplit('/').next().unwrap_or(&f);
    base.rsplit_once('.').map_or(base, |(stem, _)| stem).to_string()
}

/// A list of songs to import, as a file or link names them.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ImportList {
    /// None: the account's liked songs, in a Spotify data export.
    pub name: Option<String>,
    pub songs: Vec<M3uEntry>,
}

/// What one song of a list under review became.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[allow(clippy::large_enum_variant, reason = "a review holds one per song of its list; uniffi takes no Box")]
pub enum ImportPick {
    /// Still looked for.
    Looking,
    /// The song of the profile's standing for it: found, or chosen.
    Found { song: Song },
    Missing,
    LeftOut,
}

/// A list under review before it is made a playlist: what each of its songs became.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportReview {
    pub list: ImportList,
    pub picks: Vec<ImportPick>,
    /// Spotify gave only part of the list.
    pub cut: bool,
}

impl ImportReview {
    pub fn new(list: ImportList, cut: bool) -> Self {
        ImportReview { picks: vec![ImportPick::Looking; list.songs.len()], list, cut }
    }

    /// The songs found for the page of the list from `from` on.
    pub fn matched(&mut self, from: u32, found: Vec<Option<Song>>) {
        for (pick, song) in self.picks.iter_mut().skip(from as usize).zip(found) {
            *pick = song.map_or(ImportPick::Missing, |song| ImportPick::Found { song });
        }
    }

    /// Looking for the songs ended early: those not looked for yet are as good as not found, to be chosen by
    /// hand or found as the playlist is synced.
    pub fn cut_short(&mut self) {
        self.picks.iter_mut().filter(|p| **p == ImportPick::Looking).for_each(|p| *p = ImportPick::Missing);
    }

    /// Song `i` takes `song`, or is left out.
    pub fn choose(&mut self, i: usize, song: Option<Song>) {
        if let Some(pick) = self.picks.get_mut(i) {
            *pick = song.map_or(ImportPick::LeftOut, |song| ImportPick::Found { song });
        }
    }

    pub fn chosen(&self) -> Vec<Song> {
        self.picks.iter().filter_map(|p| if let ImportPick::Found { song } = p { Some(song.clone()) } else { None }).collect()
    }

    /// How many songs were looked for, found or not.
    pub fn looked(&self) -> usize {
        self.picks.iter().filter(|p| **p != ImportPick::Looking).count()
    }

    pub fn found(&self) -> usize {
        self.picks.iter().filter(|p| matches!(p, ImportPick::Found { .. })).count()
    }

    /// Every song was looked for and one stands: it may be made a playlist.
    pub fn ready(&self) -> bool {
        !self.picks.contains(&ImportPick::Looking) && self.found() > 0
    }
}

/// About how many seconds looking for the rest of a list's songs takes, at the pace so far: `looked` of
/// `total` in `spent_ms`. None before the first was looked for and once all were.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn import_seconds_left(looked: u32, total: u32, spent_ms: u64) -> Option<u32> {
    if looked == 0 || looked >= total {
        return None;
    }
    let left_ms = u128::from(spent_ms) * u128::from(total - looked) / u128::from(looked);
    Some(left_ms.div_ceil(1000) as u32)
}

/// The text of a playlist file: UTF-8, or the Windows-1252 older players write their lists in.
pub fn playlist_text(bytes: Vec<u8>) -> String {
    /// What 0x80 to 0x9F stand for, where Windows-1252 is not Latin-1.
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    String::from_utf8(bytes).unwrap_or_else(|e| {
        let letter = |b: &u8| match b {
            0x80..=0x9f => HIGH[usize::from(b - 0x80)],
            b => char::from(*b),
        };
        e.as_bytes().iter().map(letter).collect()
    })
}

/// The lists in a picked file `file`: an M3U's one, or a Spotify data export's (zip or JSON). Empty
/// when it holds none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_file_read(file: Option<String>, bytes: Vec<u8>) -> Vec<ImportList> {
    if let Some(lists) = crate::spotify::export_lists(&bytes) {
        return lists;
    }
    // A picture or another file holds no text.
    if bytes.contains(&0) {
        return Vec::new();
    }
    let songs = m3u_parse(playlist_text(bytes));
    if songs.is_empty() {
        return Vec::new();
    }
    vec![ImportList { name: Some(m3u_playlist_name(file)), songs }]
}

/// "Artist - Title" when there is a separator, else a title only.
fn split_label(label: &str) -> (String, String) {
    match label.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => (a.trim().into(), t.trim().into()),
        _ => (String::new(), label.trim().into()),
    }
}

/// What a path says when there was no EXTINF: `artist/album/03 - title.flac`, or just a file name.
fn from_path(path: &str) -> (String, String) {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let file = parts.last().copied().unwrap_or("");
    let stem = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 5 => stem,
        _ => file,
    };
    // "03 - title", "03. title", "1-03 title". A bare "99 Luftballons.mp3" keeps its number: only a file inside
    // a folder, a leading zero or a disc-track pair make "NN title" a track number.
    let rest = stem.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
    let number = &stem[..stem.len() - rest.len()];
    let numbered = !number.is_empty() && (rest.starts_with(" - ") || rest.starts_with(['.', '_']) || (rest.starts_with(' ') && (parts.len() > 1 || number.starts_with('0') || number.contains('-'))));
    let title = if numbered { rest.trim_start_matches([' ', '.', '_', '-']) } else { stem };
    let title = if title.is_empty() { stem } else { title };
    let (artist, title) = split_label(title);
    if artist.is_empty() && parts.len() >= 3 && !path.contains("://") {
        return (parts[parts.len() - 3].to_string(), title);
    }
    (artist, title)
}

pub fn m3u_parse(text: String) -> Vec<M3uEntry> {
    let mut out = Vec::new();
    let mut info: Option<(Option<u32>, String)> = None;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let l = raw.trim();
        if l.is_empty() {
            continue;
        }
        if let Some(rest) = l.strip_prefix("#EXTINF:") {
            // "#EXTINF:123,Artist - Title", the duration may be a float, -1, or carry attributes ("123 tvg-id=..")
            let (head, label) = rest.split_once(',').unwrap_or((rest, ""));
            let secs = head.split_whitespace().next().and_then(|d| d.parse::<f64>().ok()).filter(|d| *d >= 0.0 && d.is_finite());
            info = Some((secs.map(|d| d.round().min(u32::MAX as f64) as u32), label.trim().to_string()));
        } else if !l.starts_with('#') {
            let (duration_s, label) = info.take().unwrap_or((None, String::new()));
            let (artist, title) = if label.is_empty() { from_path(l) } else { split_label(&label) };
            out.push(M3uEntry { duration_s, artist, title, path: l.to_string() });
        }
    }
    out
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Every word must be present, as a whole word: import should not guess.
fn words(text: &str) -> Option<String> {
    let w: Vec<String> = text.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(|t| format!("\"{t}\"")).collect();
    (!w.is_empty()).then(|| w.join(" "))
}

fn candidates(c: &Connection, query: Option<String>) -> rusqlite::Result<Vec<Song>> {
    let Some(q) = query else { return Ok(Vec::new()) };
    let mut st = c.prepare_cached(&format!("SELECT {} FROM fts JOIN items i ON i.rowid = fts.rowid WHERE fts MATCH ?1 AND i.server = sid() AND i.kind = ?2 ORDER BY rank LIMIT 25", db::items::SONG))?;
    let rows = st.query_map(params![q, db::ItemKind::Song], |r| db::items::song(r, 0))?;
    db::decoded(rows, "playlist matches")
}

/// The indexed song an M3U entry names, if the index has one ([`pick`]): among the songs holding every
/// word of its bare title and artist, else of its bare title alone.
pub fn resolve(c: &Connection, e: &M3uEntry) -> rusqlite::Result<Option<Song>> {
    let title = bare_title(&e.title);
    if words_of(&title).is_empty() {
        return Ok(None);
    }
    // The index has no (artist, title) key, but FTS narrows to a handful of rows to pick from.
    if let Some(found) = pick(candidates(c, words(&format!("{title} {}", e.artist)))?, e) {
        return Ok(Some(found));
    }
    Ok(pick(candidates(c, words(&title))?, e))
}

/// A title as both a library and a store name the song: without what either adds after " - " or in
/// brackets (a version, a guest, a session). "Kids With Guns (featuring Neneh Cherry)" and "Rio - 2009
/// Remaster" are "Kids With Guns" and "Rio"; a title that is all brackets stays whole.
pub fn bare_title(title: &str) -> String {
    let title = match title.trim().split_once(" - ") {
        Some((name, _)) if !name.trim().is_empty() => name,
        _ => title,
    };
    let mut depth = 0u32;
    let bare: String = title
        .chars()
        .filter(|&c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect();
    let bare = bare.split_whitespace().collect::<Vec<_>>().join(" ");
    if words_of(&bare).is_empty() { title.trim().to_string() } else { bare }
}

/// What a title adds that names a remix: "Boris Brejcha Remix" of "In This World - Boris Brejcha Remix".
fn remix(title: &str) -> Option<&str> {
    let added = title.split_once(" - ").map(|(_, after)| after).or_else(|| title.split_once(['(', '[']).map(|(_, after)| after.trim_end_matches([')', ']'])))?;
    words_of(added).split(' ').any(|w| w == "remix").then_some(added)
}

/// What to search for an entry's song: its artist and bare title, and the remix it is, if one. The artist
/// first: YouTube Music finds a rare name more surely so.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn import_query(entry: M3uEntry) -> String {
    format!("{} {} {}", entry.artist, bare_title(&entry.title), remix(&entry.title).unwrap_or_default()).trim().to_string()
}

/// How a song's length may differ from an entry's for it to name it by an artist spelled another way
/// ([`alike`]).
const LENGTH_SLACK_S: i64 = 3;

/// Lowercase words without their accents, every other character a break.
fn words_of(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(crate::search::folded).collect::<Vec<_>>().join(" ")
}

/// [`bare_title`] in lowercase words: what two names of one song share.
pub(crate) fn core_title(title: &str) -> String {
    words_of(&bare_title(title))
}

/// The names a song's artist line holds: the whole line, and each artist it parts with a comma, "&",
/// "feat." and the like.
fn artist_names(s: &Song) -> Vec<String> {
    let mut line = format!(" {} ", s.artist.to_lowercase());
    for apart in [",", "&", ";", " feat. ", " feat ", " ft. ", " ft ", " featuring ", " with ", " x ", " and "] {
        line = line.replace(apart, "|");
    }
    let mut names = vec![artist_words(&s.artist)];
    names.extend(line.split('|').map(artist_words).filter(|n| !n.is_empty()));
    names.extend(s.artists.iter().map(|a| artist_words(&a.name)));
    names
}

/// An artist's name in lowercase words, without a leading "the": "The Beatles" is "beatles".
fn artist_words(name: &str) -> String {
    let words = words_of(name);
    match words.strip_prefix("the ") {
        Some(rest) => rest.to_string(),
        None => words,
    }
}

/// Whether `artist` is the song's, or one of its artists. A name holding it is not: a tribute band, or
/// "a string quartet plays" it.
fn by(s: &Song, artist: &str) -> bool {
    let artist = artist_words(artist);
    artist_names(s).contains(&artist)
}

/// How alike two spellings of a name are: one less the share of their letters an edit changes.
fn spelled_alike(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().filter(|c| !c.is_whitespace()).collect(), b.chars().filter(|c| !c.is_whitespace()).collect());
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 0.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != cb)).min(row[j] + 1).min(above + 1);
            diagonal = above;
        }
    }
    1.0 - row[b.len()] as f32 / longest as f32
}

/// Whether `artist` is one of the song's spelled another way ("Thirty Seconds To Mars", "30 Seconds To
/// Mars"; "Pink Floid"): as many words, more than half of them shared, or a few letters apart. A name
/// with words added ("Linkin Park Tribute") is another artist's.
fn alike(s: &Song, artist: &str) -> bool {
    let artist = artist_words(artist);
    let words: Vec<&str> = artist.split(' ').collect();
    artist_names(s).iter().any(|n| {
        let theirs: Vec<&str> = n.split(' ').collect();
        let shared = words.iter().filter(|w| theirs.contains(w)).count();
        (words.len() == theirs.len() && shared * 2 > words.len()) || spelled_alike(&artist, n) >= ALIKE
    })
}

/// How alike two spellings of an artist's name must be to be taken as one ([`spelled_alike`]).
const ALIKE: f32 = 0.75;

/// How surely a song is the one an entry names, surest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// Its title and artist.
    Exact,
    /// Its title but for what either adds to it ([`core_title`]), and its artist.
    Title,
    /// That title and the entry's length, by an artist spelled another way ([`alike`]).
    Length,
    /// Someone's upload called by its artist and title, of the entry's length ([`uploaded`]).
    Upload,
}

/// The artist and the title in an upload's name: "Kaufmann - Thank You Evan".
fn uploaded(title: &str) -> Option<(&str, &str)> {
    [" - ", " – ", " — "].iter().find_map(|apart| title.split_once(apart))
}

/// Whether `s` is an upload called by the entry's artist and title.
fn uploads(s: &Song, e: &M3uEntry) -> bool {
    uploaded(&s.title).is_some_and(|(artist, title)| {
        core_title(title) == core_title(&e.title) && alike(&Song { artist: artist.into(), ..Default::default() }, &e.artist)
    })
}

fn fit(s: &Song, e: &M3uEntry) -> Option<Fit> {
    let close = |d: u32| (s.duration as i64 - d as i64).abs() <= LENGTH_SLACK_S;
    if core_title(&s.title) != core_title(&e.title) {
        return e.duration_s.filter(|&d| close(d) && uploads(s, e)).map(|_| Fit::Upload);
    }
    match (e.artist.trim().is_empty() || by(s, &e.artist), e.duration_s) {
        (true, _) if same(&s.title, &e.title) => Some(Fit::Exact),
        (true, _) => Some(Fit::Title),
        (false, Some(d)) if close(d) && alike(s, &e.artist) => Some(Fit::Length),
        _ => None,
    }
}

/// Whether `s` is the song entry `e` names.
pub(crate) fn fits(s: &Song, e: &M3uEntry) -> bool {
    fit(s, e).is_some()
}

/// Whether a title names a live recording.
fn live(title: &str) -> bool {
    words_of(title).split(' ').any(|w| w == "live")
}

/// A search's songs for an entry, best first: those it names, the surest ([`Fit`]), live as the entry
/// is, the library's own before a provider's, then the closest length; the others after them in the
/// search's order.
pub fn ranked(found: Vec<Song>, e: &M3uEntry) -> Vec<Song> {
    let mut l: Vec<(Option<Fit>, Song)> = found.into_iter().map(|s| (fit(&s, e), s)).collect();
    l.sort_by_key(|(fit, s)| (fit.is_none(), fit.map(|f| (f, live(&s.title) != live(&e.title), s.is_external, e.duration_s.map_or(0, |d| (s.duration as i64 - d as i64).abs())))));
    l.into_iter().map(|(_, s)| s).collect()
}

/// Of a search's songs, the one an entry names ([`ranked`] first); None when none is.
pub fn pick(found: Vec<Song>, e: &M3uEntry) -> Option<Song> {
    ranked(found, e).into_iter().next().filter(|s| fit(s, e).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_keeps_entries_on_their_own_lines() {
        let p = Playlist { id: "local-new-1".into(), name: "One\nTwo".into(), ..Default::default() };
        let mut s = Song { path: Some("/music/01.flac".into()), title: "title\r\n/extra".into(), ..Default::default() };
        let text = export(&p, &[s.clone(), s.clone()]).unwrap();
        assert_eq!(text.lines().nth(1), Some("#PLAYLIST:One Two"));
        assert_eq!(m3u_parse(text).into_iter().map(|e| e.path).collect::<Vec<_>>(), ["/music/01.flac", "/music/01.flac"]);
        s.path = Some("/music/01.flac\n/extra".into());
        assert!(export(&p, &[s]).is_none());
    }

    #[test]
    fn parses_m3u() {
        let text = "\u{feff}#EXTM3U\r\n# a comment\r\n\r\n#EXTINF:215,Björk - Jóga\r\nC:\\Music\\Björk\\Homogenic\\03 - Jóga.flac\r\n\
                    #EXTINF:-1 tvg-id=\"x\",Just A Title\r\nhttp://host/stream.mp3\r\n\
                    #EXTINF:61.6,A - B - C\r\n#EXTVLCOPT:network-caching=1000\r\nfile.ogg\r\n\
                    #EXTINF:garbage\r\nx.mp3\r\n";
        let l = m3u_parse(text.into());
        assert_eq!(l.len(), 4);
        assert_eq!(l[0], M3uEntry { duration_s: Some(215), artist: "Björk".into(), title: "Jóga".into(), path: "C:\\Music\\Björk\\Homogenic\\03 - Jóga.flac".into() });
        assert_eq!((l[1].duration_s, l[1].artist.as_str(), l[1].title.as_str()), (None, "", "Just A Title"));
        assert_eq!((l[2].duration_s, l[2].artist.as_str(), l[2].title.as_str()), (Some(62), "A", "B - C"));
        assert_eq!((l[3].duration_s, l[3].artist.as_str(), l[3].title.as_str()), (None, "", "x"));
        assert!(m3u_parse(String::new()).is_empty());
        assert!(m3u_parse("#EXTM3U\n#EXTINF:1,dangling".into()).is_empty());

        // Plain m3u reads names from paths.
        let l = m3u_parse("Pink Floyd/Animals/02 - Dogs.flac\n/mnt/music/Miles Davis/Kind of Blue/1-01 So What.mp3\nBjörk - Jóga.mp3\n07. Hunter.ogg\n1999.mp3\n99 Luftballons.mp3\n05 Pigs.mp3\nhttp://radio.example/live\n".into());
        let got: Vec<(&str, &str)> = l.iter().map(|e| (e.artist.as_str(), e.title.as_str())).collect();
        assert_eq!(got, [("Pink Floyd", "Dogs"), ("Miles Davis", "So What"), ("Björk", "Jóga"), ("", "Hunter"), ("", "1999"), ("", "99 Luftballons"), ("", "Pigs"), ("", "live")]);
        assert!(l.iter().all(|e| e.duration_s.is_none()));

        // An imported file names its playlist.
        assert_eq!(m3u_playlist_name(Some("primary:Music/Road trip.m3u8".into())), "Road trip");
        assert_eq!(m3u_playlist_name(Some("a.b.m3u".into())), "a.b");
        assert_eq!(m3u_playlist_name(Some("plain".into())), "plain");
        assert_eq!(m3u_playlist_name(None), "Imported");
    }

    #[test]
    fn the_time_left_follows_the_pace_so_far() {
        assert_eq!(import_seconds_left(0, 200, 0), None, "nothing looked for yet");
        assert_eq!(import_seconds_left(24, 200, 30_000), Some(220), "176 more at 1.25 s each");
        assert_eq!(import_seconds_left(199, 200, 1_000), Some(1), "part of a second reads as one");
        assert_eq!(import_seconds_left(200, 200, 30_000), None, "all looked for");
    }

    #[test]
    fn bare_titles_drop_what_a_store_or_library_adds() {
        for (title, bare) in [
            ("Rio - 2009 Remaster", "Rio"),
            ("Holding Out for a Hero - From \"Footloose\" Soundtrack", "Holding Out for a Hero"),
            ("Paranoid - 2012 - Remaster", "Paranoid"),
            ("Wonderwall (Remastered)", "Wonderwall"),
            ("Smooth Operator (Single Version)", "Smooth Operator"),
            ("Lose Control (feat. Someone)", "Lose Control"),
            ("Flower (feat. A, B) [From GTAVI: Original Score]", "Flower"),
            ("Song [Live]", "Song"),
            ("Six Shooter (Album Version (Explicit))", "Six Shooter"),
            ("Be Quiet and Drive  (Far Away   LP Version)", "Be Quiet and Drive"),
            ("My Iron Lung (2 Meter Session)", "My Iron Lung"),
            ("Sweet Dreams (Are Made of This) - 2005 Remaster", "Sweet Dreams"),
            ("(I Just) Died In Your Arms", "Died In Your Arms"),
            ("(Untitled)", "(Untitled)"),
            ("- Intro", "- Intro"),
        ] {
            assert_eq!(bare_title(title), bare, "{title}");
        }
    }

    #[test]
    fn picks_the_searched_song_an_entry_names() {
        let song = |id: &str, title: &str, artist: &str, duration: u32, is_external: bool| Song { id: id.into(), title: title.into(), artist: artist.into(), duration, is_external, ..Default::default() };
        let entry = |title: &str, artist: &str, duration_s: Option<u32>| M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() };
        let found = vec![
            song("live", "Rio (Live)", "Duran Duran", 300, false),
            song("other", "Rio", "Someone Else", 333, false),
            song("ext", "Rio", "Duran Duran", 333, true),
            song("long", "Rio", "Duran Duran", 400, false),
            song("lib", "Rio - 2009 Remaster", "Duran Duran", 335, false),
        ];
        let picked = |e: M3uEntry| pick(found.clone(), &e).map(|s| s.id);
        assert_eq!(picked(entry("Rio - 2009 Remaster", "Duran Duran", Some(333))).as_deref(), Some("lib"), "the library's own, closest in length");
        assert_eq!(picked(entry("rio", "duran duran", None)).as_deref(), Some("long"), "any length: the library's first");
        assert_eq!(picked(entry("Rio", "Nobody", None)), None, "another artist's");
        assert_eq!(picked(entry("Planet Earth", "Duran Duran", None)), None, "another title");
        let ext_only = vec![song("ext", "Rio", "Duran Duran", 333, true)];
        assert_eq!(pick(ext_only, &entry("Rio", "Duran Duran", None)).map(|s| s.id).as_deref(), Some("ext"), "a provider's when the library has none");
        let joint = Song { artists: vec![ArtistRef { id: "a".into(), name: "Annie Lennox".into() }], ..song("joint", "Why", "Eurythmics & Annie Lennox", 290, false) };
        assert_eq!(pick(vec![joint], &entry("Why", "Annie Lennox", None)).map(|s| s.id).as_deref(), Some("joint"), "one artist of several");
        let order: Vec<String> = ranked(found.clone(), &entry("Rio - 2009 Remaster", "Duran Duran", Some(333))).into_iter().map(|s| s.id).collect();
        assert_eq!(order, ["lib", "long", "ext", "live", "other"], "named ones best first, then the rest as searched");
        for (title, artist, query) in [
            ("Rio - 2009 Remaster", "Duran Duran", "Duran Duran Rio"),
            ("In This World - Boris Brejcha Remix", "Moby", "Moby In This World Boris Brejcha Remix"),
            ("Phobos (Pan-Pot Remix)", "Stephan Bodzin", "Stephan Bodzin Phobos Pan-Pot Remix"),
            ("Rio", "", "Rio"),
        ] {
            assert_eq!(import_query(entry(title, artist, None)), query);
        }

        // A library names a song with what the store leaves out, and the other way round.
        for (title, artist, duration, library_title, library_artist) in [
            ("Kids with Guns", "Gorillaz", 225, "Kids With Guns (featuring Neneh Cherry)", "Gorillaz"),
            ("Ace of Spades", "Motörhead", 167, "Ace of Spades (40th Anniversary Master)", "Motörhead"),
            ("Feel Good Inc.", "Gorillaz", 222, "Feel Good Inc (featuring De La Soul)", "Gorillaz"),
            ("Six Shooter", "Queens of the Stone Age", 79, "Six Shooter (Album Version (Explicit))", "Queens Of The Stone Age"),
            ("Plug In Baby - XX Anniversary RemiXX", "Muse", 219, "Plug In Baby (XX Anniversary RemiXX)", "Muse"),
            ("A Beautiful Lie", "Thirty Seconds To Mars", 246, "A Beautiful Lie", "30 Seconds To Mars"),
        ] {
            let found = vec![song("other", "Kids", artist, duration, false), song("it", library_title, library_artist, duration, false)];
            assert_eq!(pick(found, &entry(title, artist, Some(duration))).map(|s| s.id).as_deref(), Some("it"), "{title}");
        }
        let elsewhere = vec![song("it", "A Beautiful Lie", "30 Seconds To Mars", 300, false)];
        assert_eq!(pick(elsewhere, &entry("A Beautiful Lie", "Thirty Seconds To Mars", Some(246))), None, "another artist's, another length");
        // Another artist's take on the song, as long as the original: a cover, a tribute, is not it.
        for (title, artist, cover_title, cover_artist) in [
            ("Heavy Is the Crown", "Linkin Park", "Heavy Is the Crown", "Marpha"),
            ("Heavy Is the Crown", "Linkin Park", "Heavy Is the Crown (Linkin Park Cover)", "Marpha"),
            ("Numb", "Linkin Park", "Numb", "Linkin Park Tribute Band"),
            ("Numb", "Linkin Park", "Numb", "Vitamin String Quartet & Linkin Park Tribute"),
        ] {
            let found = vec![song("cover", cover_title, cover_artist, 200, false)];
            assert_eq!(pick(found, &entry(title, artist, Some(200))), None, "{cover_artist}");
        }
        for (artist, theirs) in [("Pink Floid", "Pink Floyd"), ("P!nk", "Pink"), ("Linkin Park", "Linkin Park feat. JAY-Z"), ("Linkin Park", "JAY-Z & Linkin Park"), ("Beatles", "The Beatles")] {
            let found = vec![song("it", "Numb", theirs, 200, false)];
            assert_eq!(pick(found, &entry("Numb", artist, Some(200))).map(|s| s.id).as_deref(), Some("it"), "{artist} as {theirs}");
        }
        // A label's or a fan's upload carries the artist in its title; one of another length is a mix or a clip.
        for (title, duration, is) in [("Kaufmann - Thank You Evan", 269, true), ("Kaufmann (DE) – Thank You Evan (Original Mix)", 268, true), ("Kaufmann - Thank You Evan", 90, false), ("Someone - Thank You Evan", 268, false)] {
            let found = vec![song("up", title, "Spectrum", duration, false)];
            assert_eq!(pick(found, &entry("Thank You Evan", "Kaufmann (DE)", Some(268))).is_some(), is, "{title}");
        }
        let versions = vec![song("live", "Dogs (Live)", "Pink Floyd", 1000, false), song("studio", "Dogs", "Pink Floyd", 1000, false)];
        assert_eq!(pick(versions.clone(), &entry("Dogs - Live at Wembley", "Pink Floyd", None)).map(|s| s.id).as_deref(), Some("live"), "live as the entry is");
        assert_eq!(pick(versions, &entry("Dogs - Remastered", "Pink Floyd", None)).map(|s| s.id).as_deref(), Some("studio"));
    }

    #[test]
    fn a_picked_file_is_an_m3u_or_a_spotify_export() {
        let m3u = playlist_file_read(Some("/x/Mix.m3u".into()), b"#EXTM3U\n#EXTINF:1,Duran Duran - Rio\nrio.mp3\n".to_vec());
        assert_eq!(m3u.iter().map(|l| (l.name.clone(), l.songs.len())).collect::<Vec<_>>(), [(Some("Mix".into()), 1)]);
        let export = playlist_file_read(None, br#"{"tracks":[{"artist":"Duran Duran","track":"Rio"}]}"#.to_vec());
        assert_eq!(export.iter().map(|l| (l.name.clone(), l.songs.len())).collect::<Vec<_>>(), [(None, 1)]);
        assert!(playlist_file_read(None, vec![0xff, 0xd8, 0xff, 0x00, b'\n', b'x']).is_empty(), "a picture");
        let winamp = playlist_file_read(None, b"#EXTM3U\n#EXTINF:1,Bj\xf6rk - J\xf3ga\nBj\xf6rk\\J\xf3ga.mp3\n#EXTINF:1,X \x96 Y\nz.mp3\n".to_vec());
        assert_eq!((winamp[0].songs[0].artist.as_str(), winamp[0].songs[0].title.as_str(), winamp[0].songs[1].title.as_str()), ("Björk", "Jóga", "X – Y"), "Windows-1252");
        assert!(playlist_file_read(None, br#"{"settings":true}"#.to_vec()).is_empty(), "some other JSON");
    }

    #[test]
    fn a_review_is_ready_once_every_song_was_looked_for_and_one_stands() {
        let entry = |title: &str| M3uEntry { title: title.into(), ..Default::default() };
        let rio = Song { id: "rio".into(), ..Default::default() };
        let mut r = ImportReview::new(ImportList { name: None, songs: vec![entry("Rio"), entry("Nowhere"), entry("Late")] }, false);
        r.matched(0, vec![Some(rio.clone()), None]);
        assert_eq!((r.ready(), r.looked()), (false, 2), "one still looked for");
        r.matched(2, vec![None]);
        assert_eq!((r.ready(), r.found()), (true, 1));
        assert_eq!(r.picks, [ImportPick::Found { song: rio.clone() }, ImportPick::Missing, ImportPick::Missing]);
        r.choose(0, None);
        assert!(!r.ready(), "none stands");
        r.choose(1, Some(rio.clone()));
        assert_eq!(r.chosen(), [rio]);
    }
}
