//! M3U import: reads whatever is out there (BOM, CRLF, no `#EXTINF` at all, Windows paths) and
//! resolves entries against the local index, since a Subsonic server has no paths to match.

use nori_db as db;
use nori_model::model::*;
use rusqlite::{params, Connection};

/// The name an imported file's playlist gets: the file's own name without its folders or extension,
/// "Imported" when the picker said nothing about it.
fn m3u_playlist_name(file: Option<String>) -> String {
    let Some(f) = file else { return "Imported".into() };
    let base = f.rsplit('/').next().unwrap_or(&f);
    base.rsplit_once('.').map_or(base, |(stem, _)| stem).to_string()
}

/// A list of songs to import, as a file or link names them.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ImportList {
    /// None: the account's liked songs, in a Spotify data export.
    pub name: Option<String>,
    pub songs: Vec<M3uEntry>,
}

/// What one song of a list under review became.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportPick {
    /// Still looked for.
    Looking,
    /// The song of the profile's standing for it: found, or chosen.
    Found(Box<Song>),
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
            *pick = song.map_or(ImportPick::Missing, |s| ImportPick::Found(Box::new(s)));
        }
    }

    /// Song `i` takes `song`, or is left out.
    pub fn choose(&mut self, i: usize, song: Option<Song>) {
        if let Some(pick) = self.picks.get_mut(i) {
            *pick = song.map_or(ImportPick::LeftOut, |s| ImportPick::Found(Box::new(s)));
        }
    }

    pub fn chosen(&self) -> Vec<Song> {
        self.picks.iter().filter_map(|p| if let ImportPick::Found(s) = p { Some(s.as_ref().clone()) } else { None }).collect()
    }

    pub fn found(&self) -> usize {
        self.picks.iter().filter(|p| matches!(p, ImportPick::Found(_))).count()
    }

    /// Every song was looked for and one stands: it may be made a playlist.
    pub fn ready(&self) -> bool {
        !self.picks.contains(&ImportPick::Looking) && self.found() > 0
    }
}

/// The lists in a picked file `file`: an M3U's one, or a Spotify data export's (zip or JSON). Empty
/// when it holds none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_file_read(file: Option<String>, bytes: Vec<u8>) -> Vec<ImportList> {
    if let Some(lists) = crate::spotify::export_lists(&bytes) {
        return lists;
    }
    let Ok(text) = String::from_utf8(bytes) else { return Vec::new() };
    let songs = m3u_parse(text);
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

/// Among equally good names the one whose length fits is the right master; without a duration, the first.
fn closest(mut l: Vec<Song>, duration_s: Option<u32>) -> Option<Song> {
    if let Some(d) = duration_s {
        l.sort_by_key(|s| (s.duration as i64 - d as i64).abs());
    }
    l.into_iter().next()
}

/// The indexed song an M3U entry names, if the index has one: by its title, then by its plain title.
pub fn resolve(c: &Connection, e: &M3uEntry) -> rusqlite::Result<Option<Song>> {
    if e.title.trim().is_empty() {
        return Ok(None);
    }
    let plain = plain_title(&e.title);
    match resolve_titled(c, e, &e.title)? {
        None if plain != e.title.trim() => resolve_titled(c, e, plain),
        found => Ok(found),
    }
}

fn resolve_titled(c: &Connection, e: &M3uEntry, title: &str) -> rusqlite::Result<Option<Song>> {
    // The index has no (artist, title) key, but FTS narrows to a handful of rows that an exact comparison can then pick from.
    let found = candidates(c, words(&format!("{title} {}", e.artist)))?;
    let (exact, loose): (Vec<Song>, Vec<Song>) = found.into_iter().partition(|s| same(&s.title, title) && (e.artist.is_empty() || same(&s.artist, &e.artist)));
    if !exact.is_empty() {
        return Ok(closest(exact, e.duration_s));
    }
    // All words of title and artist matched somewhere ("Title (Remastered)", "Artist feat. X"): best rank wins.
    if !e.artist.is_empty() && !loose.is_empty() {
        return Ok(loose.into_iter().next());
    }
    // The artist is spelled differently or missing: only an exact title is trusted.
    let by_title: Vec<Song> = candidates(c, words(title))?.into_iter().filter(|s| same(&s.title, title)).collect();
    Ok(closest(by_title, e.duration_s))
}

/// A title without the version a store adds after " - " or in closing brackets ("Rio - 2009
/// Remaster", "Wonderwall (Remastered)", "Song (feat. X) [From Y]"), as a library more often names it.
pub fn plain_title(title: &str) -> &str {
    let title = title.trim();
    let title = match title.split_once(" - ") {
        Some((name, _)) if !name.trim().is_empty() => name.trim_end(),
        _ => title,
    };
    let version = ["remaster", "version", "edit", "feat.", "with ", "from "];
    let mut title = title;
    while let Some((name, inside)) = title.strip_suffix(')').and_then(|t| t.rsplit_once(" (")).or_else(|| title.strip_suffix(']').and_then(|t| t.rsplit_once(" ["))) {
        if name.trim().is_empty() || !version.iter().any(|v| inside.to_lowercase().contains(v)) {
            break;
        }
        title = name.trim_end();
    }
    title
}

/// What to search for an entry's song: its plain title and artist.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn import_query(entry: M3uEntry) -> String {
    format!("{} {}", plain_title(&entry.title), entry.artist).trim().to_string()
}

/// Whether a song is the one an entry names: its title or plain title, with its artist among the song's.
fn names(s: &Song, e: &M3uEntry) -> bool {
    let artist = e.artist.trim().to_lowercase();
    let titled = same(&s.title, &e.title) || plain_title(&s.title).to_lowercase() == plain_title(&e.title).to_lowercase();
    titled && (artist.is_empty() || s.artist.to_lowercase().contains(&artist) || s.artists.iter().any(|a| same(&a.name, &artist)))
}

/// A search's songs for an entry, best first: those it names, the library's own before a provider's,
/// then the closest length; the others after them in the search's order.
pub fn ranked(found: Vec<Song>, e: &M3uEntry) -> Vec<Song> {
    let mut l: Vec<(bool, Song)> = found.into_iter().map(|s| (names(&s, e), s)).collect();
    l.sort_by_key(|(named, s)| (!named, named.then(|| (s.is_external, e.duration_s.map_or(0, |d| (s.duration as i64 - d as i64).abs())))));
    l.into_iter().map(|(_, s)| s).collect()
}

/// Of a search's songs, the one an entry names ([`ranked`] first); None when none is.
pub fn pick(found: Vec<Song>, e: &M3uEntry) -> Option<Song> {
    ranked(found, e).into_iter().next().filter(|s| names(s, e))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn plain_titles_drop_a_stores_version() {
        for (title, plain) in [
            ("Rio - 2009 Remaster", "Rio"),
            ("Holding Out for a Hero - From \"Footloose\" Soundtrack", "Holding Out for a Hero"),
            ("Paranoid - 2012 - Remaster", "Paranoid"),
            ("Wonderwall (Remastered)", "Wonderwall"),
            ("Smooth Operator (Single Version)", "Smooth Operator"),
            ("Lose Control (feat. Someone)", "Lose Control"),
            ("Flower (feat. A, B) [From GTAVI: Original Score]", "Flower"),
            ("Song [Live]", "Song [Live]"),
            ("Sweet Dreams (Are Made of This) - 2005 Remaster", "Sweet Dreams (Are Made of This)"),
            ("(I Just) Died In Your Arms", "(I Just) Died In Your Arms"),
            ("- Intro", "- Intro"),
        ] {
            assert_eq!(plain_title(title), plain, "{title}");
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
        assert_eq!(import_query(entry("Rio - 2009 Remaster", "Duran Duran", None)), "Rio Duran Duran");
    }

    #[test]
    fn a_picked_file_is_an_m3u_or_a_spotify_export() {
        let m3u = playlist_file_read(Some("/x/Mix.m3u".into()), b"#EXTM3U\n#EXTINF:1,Duran Duran - Rio\nrio.mp3\n".to_vec());
        assert_eq!(m3u.iter().map(|l| (l.name.clone(), l.songs.len())).collect::<Vec<_>>(), [(Some("Mix".into()), 1)]);
        let export = playlist_file_read(None, br#"{"tracks":[{"artist":"Duran Duran","track":"Rio"}]}"#.to_vec());
        assert_eq!(export.iter().map(|l| (l.name.clone(), l.songs.len())).collect::<Vec<_>>(), [(None, 1)]);
        assert!(playlist_file_read(None, vec![0xff, 0xd8, 0xff, 0x00, b'\n', b'x']).is_empty(), "a picture");
        assert!(playlist_file_read(None, br#"{"settings":true}"#.to_vec()).is_empty(), "some other JSON");
    }

    #[test]
    fn a_review_is_ready_once_every_song_was_looked_for_and_one_stands() {
        let entry = |title: &str| M3uEntry { title: title.into(), ..Default::default() };
        let rio = Song { id: "rio".into(), ..Default::default() };
        let mut r = ImportReview::new(ImportList { name: None, songs: vec![entry("Rio"), entry("Nowhere"), entry("Late")] }, false);
        r.matched(0, vec![Some(rio.clone()), None]);
        assert!(!r.ready(), "one still looked for");
        r.matched(2, vec![None]);
        assert_eq!((r.ready(), r.found()), (true, 1));
        assert_eq!(r.picks, [ImportPick::Found(Box::new(rio.clone())), ImportPick::Missing, ImportPick::Missing]);
        r.choose(0, None);
        assert!(!r.ready(), "none stands");
        r.choose(1, Some(rio.clone()));
        assert_eq!(r.chosen(), [rio]);
    }
}
