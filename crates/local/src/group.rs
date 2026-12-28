//! The songs, albums and artists of the music files a scan kept. An album is its songs with one album
//! name and album artist; songs tagged without an album artist are one album by the folder they are in
//! (a "CD 2" folder counts as its parent), and when their artists differ it is a compilation. An artist
//! is everyone credited on a song or as an album's artist. Covers are a folder's picture, else one a
//! file holds.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use nori_model::{Album, Artist, ArtistRef, ReleaseDate, Song};

use crate::tags::Tags;
use crate::Fnv;

/// A music file as a scan kept it.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The row that is its song ([`song_id`]).
    pub row: i64,
    pub path: String,
    pub size: u64,
    /// When the library first had it, as the index keeps dates.
    pub added: String,
    pub tags: Tags,
}

/// The library a scan made.
#[derive(Debug, Default)]
pub struct Library {
    pub songs: Vec<Song>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
}

/// The song kept as row `row`.
pub fn song_id(row: i64) -> String {
    format!("local-{row}")
}

/// The row of a local song, independent of the path on the device that owns it.
pub fn song_row(id: &str) -> Option<i64> {
    id.strip_prefix("local-")?.parse().ok()
}

fn album_id(key: &str) -> String {
    format!("local-al-{}", Fnv::hex(key))
}

fn artist_id(name: &str) -> String {
    format!("local-ar-{}", Fnv::hex(&name.to_lowercase()))
}

/// Names a cover picture goes by beside the music, the most likely first.
const COVER_NAMES: [&str; 5] = ["cover", "folder", "front", "album", "albumart"];

/// Cover candidate state for a single directory while scanning pictures in slice order.
#[derive(Clone, Copy)]
enum DirCover<'a> {
    /// Exactly one non-standard picture seen so far.
    Only(&'a String),
    /// Two or more non-standard pictures seen and no standard cover name yet.
    MultipleUnnamed,
    /// Best standard cover seen so far: `(rank in COVER_NAMES, path)`.
    Named(usize, &'a String),
}

impl<'a> DirCover<'a> {
    fn consider(current: Option<Self>, path: &'a String) -> Self {
        let rank = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|stem| COVER_NAMES.iter().position(|n| stem.eq_ignore_ascii_case(n)));
        match (current, rank) {
            (Some(DirCover::Named(best, prev)), Some(r)) if best <= r => DirCover::Named(best, prev),
            (_, Some(r)) => DirCover::Named(r, path),
            (None, None) => DirCover::Only(path),
            (Some(DirCover::Only(_)), None) => DirCover::MultipleUnnamed,
            (Some(state), None) => state,
        }
    }

    fn resolve(self) -> Option<&'a String> {
        match self {
            DirCover::Only(p) | DirCover::Named(_, p) => Some(p),
            DirCover::MultipleUnnamed => None,
        }
    }
}

/// Pre-indexed folder covers, built in one pass over `pictures` so each directory lookup is O(1).
struct FolderCovers<'a> {
    by_dir: HashMap<&'a Path, DirCover<'a>>,
}

impl<'a> FolderCovers<'a> {
    fn new(pictures: &'a [String]) -> Self {
        let mut by_dir: HashMap<&'a Path, DirCover<'a>> = HashMap::new();
        for p in pictures {
            let Some(parent) = Path::new(p).parent() else { continue };
            by_dir
                .entry(parent)
                .and_modify(|state| *state = DirCover::consider(Some(*state), p))
                .or_insert_with(|| DirCover::consider(None, p));
        }
        Self { by_dir }
    }

    fn get(&self, dir: &Path) -> Option<&'a String> {
        self.by_dir.get(dir).and_then(|state| state.resolve())
    }

    fn for_album(&self, songs: &[&Entry]) -> Option<&'a String> {
        if self.by_dir.is_empty() {
            return None;
        }
        // Keep the first disc picture in song order, but a tagged album can span
        // several folders and any album folder takes precedence over a disc.
        let mut disc_cover = None;
        let mut last_dir = None;
        for song in songs {
            let Some(dir) = Path::new(&song.path).parent() else { continue };
            if last_dir == Some(dir) {
                continue;
            }
            last_dir = Some(dir);
            let album = album_dir(&song.path);
            if let Some(cover) = self.get(album) {
                return Some(cover);
            }
            if dir != album && disc_cover.is_none() {
                disc_cover = self.get(dir);
            }
        }
        disc_cover
    }
}

/// The cover among `pictures` for the music in `dir`: one named as covers are, else the folder's only
/// picture.
pub fn folder_cover<'a>(dir: &Path, pictures: &'a [String]) -> Option<&'a String> {
    let mut state: Option<DirCover<'a>> = None;
    for p in pictures {
        if Path::new(p).parent() == Some(dir) {
            state = Some(DirCover::consider(state, p));
        }
    }
    state.and_then(DirCover::resolve)
}

/// Whether a folder's name says it holds one disc of an album ("CD 2", "Disc1", "disk-3").
pub fn is_disc_folder(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return false };
    // Even unchanged scans check picture folders. Skip allocating for names without a disc number.
    let name = name.trim();
    if !name.ends_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let name = name.to_lowercase();
    let rest = ["disc", "disk", "cd"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or("");
    let digits = rest.trim_start_matches([' ', '-', '_']);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// The folder an album's file is in: the album's own, above a disc's.
fn album_dir(path: &str) -> &Path {
    let dir = Path::new(path).parent().unwrap_or(Path::new(""));
    if is_disc_folder(dir) { dir.parent().unwrap_or(dir) } else { dir }
}

/// The album name of `e`: its tag, else its folder's name.
fn album_name(e: &Entry) -> Cow<'_, str> {
    match &e.tags.album {
        Some(name) => Cow::Borrowed(name.as_str()),
        None => album_dir(&e.path).file_name().map(|n| n.to_string_lossy()).unwrap_or(Cow::Borrowed("")),
    }
}

/// What tells `e`'s album from others: its album artist and name, else its folder in `root` and name.
fn album_key(e: &Entry, root: &str) -> String {
    match &e.tags.album_artist {
        Some(by) => format!("artist\u{1f}{}\u{1f}{}", by.to_lowercase(), album_name(e).to_lowercase()),
        None => {
            let dir = album_dir(&e.path);
            format!("folder\u{1f}{}\u{1f}{}", dir.strip_prefix(root).unwrap_or(dir).display(), album_name(e).to_lowercase())
        }
    }
}

/// The id of `e`'s album, its folder named within `root`.
pub fn album_of(e: &Entry, root: &str) -> String {
    album_id(&album_key(e, root))
}

/// The songs, albums and artists of `entries`, covers found among `pictures` (the scan's picture files),
/// else in the files, else by `found` for an album's first file ([`crate::Files::album_art`]); `root` is
/// the device's folder ([`crate::Files::root`]).
pub fn group(entries: &[Entry], pictures: &[String], root: &str, found: &dyn Fn(&str) -> Option<String>) -> Library {
    let mut albums: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for e in entries {
        albums.entry(album_key(e, root)).or_default().push(e);
    }
    let covers = FolderCovers::new(pictures);
    let mut lib = Library { songs: Vec::with_capacity(entries.len()), albums: Vec::with_capacity(albums.len()), artists: Vec::new() };
    let mut artists: BTreeMap<String, Artist> = BTreeMap::new();
    // Index of the first song in `lib.songs` crediting each artist, for O(1) fallback artist cover lookup.
    let mut first_song: HashMap<String, usize> = HashMap::new();
    for (key, mut songs) in albums {
        songs.sort_by(|a, b| {
            (a.tags.disc.unwrap_or(1), a.tags.track.unwrap_or(u32::MAX), a.path.as_str())
                .cmp(&(b.tags.disc.unwrap_or(1), b.tags.track.unwrap_or(u32::MAX), b.path.as_str()))
        });
        let first = songs[0];
        let id = album_id(&key);
        let name = album_name(first).into_owned();
        let folder_cover = covers.for_album(&songs).cloned();
        let cover = folder_cover.clone().or_else(|| songs.iter().find(|e| e.tags.picture).map(|e| e.path.clone())).or_else(|| found(&first.path));
        let album_artist = first.tags.album_artist.as_deref().map(|by| credit(&mut artists, by));
        let mut genres: HashMap<&str, usize> = HashMap::new();
        let mut groupings: HashMap<&str, usize> = HashMap::new();
        let mut moods: Vec<String> = Vec::new();
        let mut release_types: Vec<String> = Vec::new();
        for e in &songs {
            if let Some(g) = &e.tags.genre {
                *genres.entry(g).or_default() += 1;
            }
            if let Some(g) = &e.tags.grouping {
                *groupings.entry(g).or_default() += 1;
            }
            for m in &e.tags.moods {
                if !moods.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                    moods.push(m.clone());
                }
            }
            for r in &e.tags.release_types {
                if !release_types.iter().any(|x| x.eq_ignore_ascii_case(r)) {
                    release_types.push(r.clone());
                }
            }
        }
        let genre = genres.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0))).map(|(g, _)| g.to_string());
        let grouping = groupings.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0))).map(|(g, _)| g.to_string());
        let year = songs.iter().filter_map(|e| e.tags.display_year()).min().unwrap_or(0);
        let earliest = |pick: fn(&Entry) -> Option<ReleaseDate>| {
            songs.iter().copied().filter_map(pick).min_by_key(|d| (d.year, d.month.is_none(), d.day.is_none(), d.month, d.day))
        };
        let release_date = earliest(|e| e.tags.release_date);
        let original_release_date = earliest(|e| e.tags.original_release_date);
        let album_start = lib.songs.len();
        let mut seconds = 0;
        for e in &songs {
            let refs: Vec<ArtistRef> = e.tags.artists.iter().map(|a| credit(&mut artists, a)).collect();
            // A song's own picture shows unless its folder has one.
            let own = (folder_cover.is_none() && e.tags.picture).then(|| e.path.clone());
            let song = song(e, &id, &name, refs, own.or_else(|| cover.clone()));
            let song_idx = lib.songs.len();
            for r in &song.artists {
                if !first_song.contains_key(&r.id) {
                    first_song.insert(r.id.clone(), song_idx);
                }
            }
            seconds += song.duration;
            lib.songs.push(song);
        }
        let flagged = songs.iter().any(|e| e.tags.compilation);
        let (by, by_id, compilation) = match album_artist {
            Some(by) => (by.name, Some(by.id), flagged),
            None => {
                // Reuse the songs' case-insensitive artist IDs and keep the first spelling in track order.
                let mut seen = HashSet::new();
                let mut names = Vec::new();
                for artist in lib.songs[album_start..].iter().flat_map(|s| &s.artists) {
                    if seen.insert(&artist.id) {
                        names.push(artist.name.as_str());
                    }
                }
                let by_id = if names.len() == 1 { seen.into_iter().next().cloned() } else { None };
                (names.join(", "), by_id, flagged || names.len() > 1)
            }
        };
        if let Some(a) = by_id.as_ref().and_then(|id| artists.get_mut(id)) {
            a.album_count = Some(a.album_count.unwrap_or(0) + 1);
            a.cover_art = a.cover_art.take().or_else(|| cover.clone());
        }
        lib.albums.push(
            Album {
                id,
                name,
                artist: by,
                artist_id: by_id,
                cover_art: cover,
                song_count: songs.len() as u32,
                duration: seconds,
                year,
                release_date,
                original_release_date,
                genre,
                grouping,
                moods,
                release_types,
                is_compilation: compilation,
                created: songs.iter().map(|e| e.added.as_str()).min().map(str::to_string),
                ..Default::default()
            }
            .dressed(),
        );
    }
    for (id, a) in &mut artists {
        if a.cover_art.is_none() {
            a.cover_art = first_song.get(id).and_then(|&i| lib.songs[i].cover_art.clone());
        }
    }
    lib.artists = artists.into_values().collect();
    lib
}

/// The artist called `name`, among `artists` from now on.
fn credit(artists: &mut BTreeMap<String, Artist>, name: &str) -> ArtistRef {
    let id = artist_id(name);
    if !artists.contains_key(&id) {
        artists.insert(id.clone(), Artist { id: id.clone(), name: name.to_string(), album_count: Some(0), ..Default::default() });
    }
    ArtistRef { id, name: name.to_string() }
}

/// `e`'s song on album `album_id` named `album`, crediting `artists`, with `cover`.
fn song(e: &Entry, album_id: &str, album: &str, artists: Vec<ArtistRef>, cover: Option<String>) -> Song {
    let t = &e.tags;
    let title = t.title.clone().unwrap_or_else(|| Path::new(&e.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let suffix = crate::extension(&e.path);
    let duration = ((t.duration_ms + 500) / 1000) as u32;
    let bit_rate = (e.size * 8).checked_div(t.duration_ms).unwrap_or(0) as u32;
    Song {
        id: song_id(e.row),
        title,
        album: album.to_string(),
        artist: t.artists.join(", "),
        album_id: Some(album_id.to_string()),
        artist_id: artists.first().map(|a| a.id.clone()),
        cover_art: cover,
        duration,
        track: t.track.unwrap_or(0),
        disc_number: t.disc.unwrap_or(0),
        year: t.display_year().unwrap_or(0),
        genre: t.genre.clone(),
        genres: t.genres.clone(),
        content_type: content_type(&suffix).to_string(),
        suffix,
        bit_rate,
        size: e.size,
        sampling_rate: t.sample_rate,
        bit_depth: t.bit_depth.unwrap_or(0),
        replay_gain: t.gain.clone(),
        artists,
        created: Some(e.added.clone()),
        path: Some(e.path.clone()),
        channel_count: t.channels,
        music_brainz_id: t.recording.clone(),
        bpm: t.bpm.unwrap_or(0),
        comment: t.comment.clone(),
        grouping: t.grouping.clone(),
        moods: t.moods.clone(),
        ..Default::default()
    }
    .dressed()
}

/// The media type of a music file with `suffix`.
fn content_type(suffix: &str) -> &'static str {
    match suffix {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "mp4" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        _ => "audio/x-matroska",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(row: i64, path: &str, title: &str, artists: &[&str], album: Option<&str>, by: Option<&str>, track: u32) -> Entry {
        let tags = Tags {
            title: Some(title.into()),
            artists: artists.iter().map(|a| a.to_string()).collect(),
            album: album.map(String::from),
            album_artist: by.map(String::from),
            track: Some(track),
            duration_ms: 60_000,
            ..Tags::default()
        };
        Entry { row, path: path.into(), size: 480_000, added: format!("2026-01-0{row}T00:00:00Z"), tags }
    }

    fn albums(lib: &Library) -> Vec<(String, String, u32, bool)> {
        lib.albums.iter().map(|a| (a.name.clone(), a.artist.clone(), a.song_count, a.is_compilation)).collect()
    }

    #[test]
    fn albums_go_by_album_artist_else_by_folder() {
        let lib = group(
            &[
                entry(1, "/m/Ann/First/01.flac", "One", &["Ann"], Some("First"), Some("Ann"), 1),
                entry(2, "/m/Ann/First/CD 2/01.flac", "Two", &["Ann feat. Bo"], Some("First"), Some("Ann"), 1),
                entry(3, "/m/Hits/01.mp3", "Up", &["Cy"], Some("Hits"), None, 1),
                entry(4, "/m/Hits/02.mp3", "Down", &["Di"], Some("Hits"), None, 2),
                entry(5, "/m/Other Hits/01.mp3", "Left", &["Cy"], Some("Hits"), None, 1),
                entry(6, "/m/Loose/song.mp3", "Loose", &[], None, None, 1),
            ],
            &[],
            "",
            &|_| None,
        );
        let mut got = albums(&lib);
        got.sort();
        assert_eq!(
            got,
            [
                ("First".into(), "Ann".into(), 2, false),
                ("Hits".into(), "Cy".into(), 1, false),
                ("Hits".into(), "Cy, Di".into(), 2, true),
                ("Loose".into(), "".into(), 1, false),
            ]
        );
        let names: Vec<&str> = lib.artists.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names.len(), 4);
        for name in ["Ann", "Ann feat. Bo", "Cy", "Di"] {
            assert!(names.contains(&name), "{name} has a page");
        }
        let ann = lib.artists.iter().find(|a| a.name == "Ann").unwrap();
        assert_eq!(ann.album_count, Some(1));
        let comp = lib.albums.iter().find(|a| a.is_compilation && a.name == "Hits").unwrap();
        assert_eq!(comp.artist_id, None, "a compilation is no one artist's");
    }

    #[test]
    fn artist_case_variants_do_not_make_a_compilation() {
        let mut songs = [
            entry(2, "/m/First/02.flac", "Two", &["ZOË"], Some("First"), None, 2),
            entry(1, "/m/First/01.flac", "One", &["Zoë"], Some("First"), None, 1),
        ];
        for flagged in [false, true] {
            songs[0].tags.compilation = flagged;
            let lib = group(&songs, &[], "", &|_| None);
            assert_eq!(albums(&lib), [("First".into(), "Zoë".into(), 2, flagged)]);
            assert_eq!(lib.artists.len(), 1);
            assert_eq!(lib.albums[0].artist_id.as_ref(), Some(&lib.artists[0].id));
            assert_eq!(lib.artists[0].album_count, Some(1));
            assert_eq!(lib.songs[1].artist, "ZOË");
        }
    }

    #[test]
    fn regrouping_cached_tags_prefers_the_release_year() {
        let mut song = entry(1, "/m/one.flac", "One", &["Ann"], Some("First"), None, 1);
        song.tags.year = Some(1982);
        song.tags.original_release_date = Some(ReleaseDate { year: 1982, month: None, day: None });
        song.tags.release_date = Some(ReleaseDate { year: 1997, month: Some(5), day: Some(21) });
        let lib = group(&[song], &[], "", &|_| None);
        assert_eq!((lib.songs[0].year, lib.albums[0].year), (1997, 1997));
        assert_eq!(lib.albums[0].released_day(), 19820000);
    }

    #[test]
    fn songs_are_their_rows_and_carry_their_album() {
        let lib = group(&[entry(7, "/m/a/x.flac", "X", &["Ann", "Bo"], Some("A"), None, 4)], &[], "", &|_| None);
        let s = &lib.songs[0];
        assert_eq!((s.id.as_str(), s.artist.as_str(), s.album.as_str(), s.track, s.suffix.as_str(), s.duration, s.bit_rate), ("local-7", "Ann, Bo", "A", 4, "flac", 60, 64));
        assert_eq!(s.album_id.as_deref(), Some(lib.albums[0].id.as_str()));
        assert_eq!(s.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Ann", "Bo"]);
        assert_eq!(s.artist_id.as_deref(), Some(s.artists[0].id.as_str()));
        assert_eq!(group(&[entry(7, "/m/a/x.flac", "Y", &["ann"], Some("A"), None, 4)], &[], "", &|_| None).songs[0].artist_id, s.artist_id, "an artist is its name, case aside");
    }

    #[test]
    fn covers_are_the_folders_picture_else_one_a_file_holds() {
        let mut held = entry(1, "/m/a/01.flac", "One", &["Ann"], Some("A"), None, 1);
        held.tags.picture = true;
        let plain = entry(2, "/m/a/02.flac", "Two", &["Ann"], Some("A"), None, 2);
        let lib = group(&[held.clone(), plain.clone()], &["/m/a/Folder.JPG".into(), "/m/a/back.jpg".into(), "/m/b/cover.jpg".into()], "", &|_| None);
        assert_eq!(lib.albums[0].cover_art.as_deref(), Some("/m/a/Folder.JPG"));
        assert!(lib.songs.iter().all(|s| s.cover_art.as_deref() == Some("/m/a/Folder.JPG")), "a folder's picture is every song's");
        let lib = group(&[plain.clone(), held], &[], "", &|_| None);
        assert_eq!(lib.albums[0].cover_art.as_deref(), Some("/m/a/01.flac"), "the picture a song holds");
        assert_eq!(lib.songs.iter().map(|s| s.cover_art.as_deref()).collect::<Vec<_>>(), [Some("/m/a/01.flac"), Some("/m/a/01.flac")]);
        assert_eq!(lib.artists[0].cover_art.as_deref(), Some("/m/a/01.flac"));
        assert_eq!(group(std::slice::from_ref(&plain), &[], "", &|_| None).albums[0].cover_art, None);
        let found = group(&[plain], &[], "", &|music| Some(format!("{music}.art")));
        assert_eq!((found.albums[0].cover_art.as_deref(), found.songs[0].cover_art.as_deref()), (Some("/m/a/02.flac.art"), Some("/m/a/02.flac.art")), "the platform's, where there is none");
        assert_eq!(folder_cover(Path::new("/m/c"), &["/m/c/scan.png".into()]).map(String::as_str), Some("/m/c/scan.png"), "a folder's only picture");
        assert_eq!(folder_cover(Path::new("/m/c"), &["/m/c/a.png".into(), "/m/c/b.png".into()]), None);
    }

    #[test]
    fn disc_folders_are_their_albums() {
        for (name, disc) in [("CD 2", true), ("disc1", true), ("Disk-3", true), ("cd", false), ("CDs", false), ("Discovery", false)] {
            assert_eq!(is_disc_folder(Path::new(name)), disc, "{name}");
        }
    }

    #[test]
    fn folder_cover_tie_breaking_and_multiple_pictures() {
        let cases: &[(&str, &[&str], Option<&str>)] = &[
            // No pictures at all or only in other directories.
            ("/m/a", &[], None),
            ("/m/a", &["/m/b/cover.jpg", "/m/a/sub/cover.jpg"], None),
            // Single unnamed picture wins; multiple unnamed pictures return None.
            ("/m/a", &["/m/a/scan.png"], Some("/m/a/scan.png")),
            ("/m/a", &["/m/a/scan1.png", "/m/a/scan2.png"], None),
            // Priority order: cover > folder > front > album > albumart regardless of slice order.
            ("/m/a", &["/m/a/albumart.jpg", "/m/a/album.jpg", "/m/a/front.jpg", "/m/a/folder.jpg", "/m/a/cover.jpg"], Some("/m/a/cover.jpg")),
            ("/m/a", &["/m/a/albumart.jpg", "/m/a/album.jpg", "/m/a/front.jpg", "/m/a/Folder.JPG"], Some("/m/a/Folder.JPG")),
            ("/m/a", &["/m/a/albumart.jpg", "/m/a/album.jpg", "/m/a/FRONT.png"], Some("/m/a/FRONT.png")),
            ("/m/a", &["/m/a/albumart.jpg", "/m/a/Album.webp"], Some("/m/a/Album.webp")),
            ("/m/a", &["/m/a/AlBuMaRt.gif"], Some("/m/a/AlBuMaRt.gif")),
            // Same rank tie-breaking keeps the first picture in slice order.
            ("/m/a", &["/m/a/Cover.png", "/m/a/cover.jpg"], Some("/m/a/Cover.png")),
            ("/m/a", &["/m/a/folder.webp", "/m/a/Folder.JPG"], Some("/m/a/folder.webp")),
            // Named cover wins even alongside multiple unnamed pictures in any order.
            ("/m/a", &["/m/a/u1.jpg", "/m/a/u2.jpg", "/m/a/front.png", "/m/a/u3.jpg"], Some("/m/a/front.png")),
            ("/m/a", &["/m/a/front.png", "/m/a/u1.jpg", "/m/a/u2.jpg"], Some("/m/a/front.png")),
        ];
        for (dir, pics, expected) in cases {
            let owned: Vec<String> = pics.iter().map(|s| (*s).to_string()).collect();
            let index = FolderCovers::new(&owned);
            assert_eq!(folder_cover(Path::new(dir), &owned).map(String::as_str), *expected, "folder_cover({dir}, {pics:?})");
            assert_eq!(index.get(Path::new(dir)).map(String::as_str), *expected, "FolderCovers({dir}, {pics:?})");
        }

        // A later album folder beats even a named cover beside the first disc.
        let lib = group(
            &[
                entry(1, "/m/dir1/CD 1/01.flac", "One", &["Ann"], Some("Split"), Some("Ann"), 1),
                entry(2, "/m/dir2/CD 2/02.flac", "Two", &["Ann"], Some("Split"), Some("Ann"), 2),
            ],
            &["/m/dir1/a.jpg".into(), "/m/dir1/b.jpg".into(), "/m/dir1/CD 1/cover.jpg".into(), "/m/dir2/folder.jpg".into()],
            "",
            &|_| None,
        );
        assert_eq!(lib.albums[0].cover_art.as_deref(), Some("/m/dir2/folder.jpg"));
        assert!(lib.songs.iter().all(|s| s.cover_art.as_deref() == Some("/m/dir2/folder.jpg")));
    }

    #[test]
    fn disc_covers_follow_song_order_and_skip_ambiguous_folders() {
        let mut first = entry(1, "/m/a/Disc1/01.flac", "One", &["Ann"], None, None, 1);
        first.tags.picture = true;
        let mut second = entry(2, "/m/a/CD 2/01.flac", "Two", &["Ann"], None, None, 1);
        second.tags.disc = Some(2);
        let songs = [second, first];
        let cover = |pics: &[&str]| {
            let pictures: Vec<_> = pics.iter().map(|p| p.to_string()).collect();
            let lib = group(&songs, &pictures, "", &|_| None);
            assert_eq!(lib.albums.len(), 1);
            assert_eq!(lib.artists[0].cover_art, lib.albums[0].cover_art);
            lib.albums[0].cover_art.clone().unwrap()
        };
        assert_eq!(cover(&["/m/a/CD 2/cover.jpg", "/m/a/Disc1/front.jpg"]), "/m/a/Disc1/front.jpg");
        assert_eq!(cover(&["/m/a/Disc1/x.jpg", "/m/a/Disc1/y.jpg", "/m/a/CD 2/scan.png"]), "/m/a/CD 2/scan.png");
        assert_eq!(cover(&["/m/a/Disc1/x.jpg", "/m/a/Disc1/y.jpg", "/m/a/CD 3/cover.jpg"]), "/m/a/Disc1/01.flac");
    }

    #[test]
    fn artist_cover_preferences_and_fallback_order() {
        let mut ev_song = entry(10, "/m/comp3/01.flac", "Solo Pic", &["Ev"], Some("Comp3"), None, 1);
        ev_song.tags.picture = true;

        let lib = group(
            &[
                // Own albums for Ann: first has no cover, second has cover, third has another cover.
                entry(1, "/m/ann/01/01.flac", "A1", &["Ann"], Some("01 Empty"), Some("Ann"), 1),
                entry(2, "/m/ann/02/01.flac", "A2", &["Ann"], Some("02 Has Cover"), Some("Ann"), 1),
                entry(3, "/m/ann/03/01.flac", "A3", &["Ann"], Some("03 Later Cover"), Some("Ann"), 1),
                // Earlier album featuring Bo (as track artist only) with a cover.
                entry(4, "/m/00comp/01.flac", "Feat", &["Bo", "Cy"], Some("00 Comp"), None, 1),
                entry(5, "/m/00comp/02.flac", "Other", &["Zed"], Some("00 Comp"), None, 2),
                // Bo's own album (later in album key order) with its own cover: must beat featured track cover.
                entry(6, "/m/bo/own/01.flac", "Own", &["Bo"], Some("ZZ Own"), Some("Bo"), 1),
                // Di appears first on a coverless compilation, then on a covered compilation.
                entry(7, "/m/comp_01_none/01.flac", "NoCov", &["Di"], Some("01 NoCover"), None, 1),
                entry(8, "/m/comp_01_none/02.flac", "NoCov2", &["Zed2"], Some("01 NoCover"), None, 2),
                entry(9, "/m/comp_02_cov/01.flac", "HasCov", &["Di"], Some("02 Covered"), None, 1),
                entry(11, "/m/comp_02_cov/02.flac", "HasCov2", &["Zed3"], Some("02 Covered"), None, 2),
                // Ev only appears on a compilation track with embedded picture (no folder cover).
                ev_song,
                entry(12, "/m/comp3/02.flac", "Plain", &["Zed4"], Some("Comp3"), None, 2),
                // Orphan is only an album_artist on a coverless album with no tracks crediting them.
                entry(13, "/m/orphan/01.flac", "NoTrackArtist", &[], Some("Orphan Album"), Some("Orphan"), 1),
            ],
            &[
                "/m/ann/02/cover.jpg".into(),
                "/m/ann/03/cover.jpg".into(),
                "/m/00comp/cover.jpg".into(),
                "/m/bo/own/front.png".into(),
                "/m/comp_02_cov/folder.jpg".into(),
            ],
            "",
            &|_| None,
        );

        let cover_of = |name: &str| lib.artists.iter().find(|a| a.name == name).unwrap().cover_art.as_deref();
        assert_eq!(cover_of("Ann"), Some("/m/ann/02/cover.jpg"), "first own album with a cover wins");
        assert_eq!(cover_of("Bo"), Some("/m/bo/own/front.png"), "own album cover beats earlier featured song cover");
        assert_eq!(cover_of("Cy"), Some("/m/00comp/cover.jpg"), "fallback artist cover comes from first credited song");
        assert_eq!(cover_of("Di"), None, "fallback uses first credited song even when that song has no cover");
        assert_eq!(cover_of("Ev"), Some("/m/comp3/01.flac"), "fallback picks embedded picture of first credited song");
        assert_eq!(cover_of("Orphan"), None, "album artist without album or track cover stays None");
    }

    #[test]
    #[ignore]
    fn bench_group_large_library() {
        let mut entries = Vec::new();
        let mut pictures = Vec::new();
        let mut row = 1i64;
        // 1,600 regular albums (12 tracks each = 19,200 songs): a quarter with named folder covers,
        // a quarter with Folder.png, a quarter with a single unnamed picture, a quarter with
        // multiple unnamed pictures (no folder cover) and embedded picture fallback.
        for a in 0..1_600usize {
            let artist = format!("Artist {a:04}");
            let album = format!("Album {a:04}");
            let dir = format!("/music/Artist {a:04}/Album {a:04}");
            match a % 4 {
                0 => {
                    pictures.push(format!("{dir}/back.jpg"));
                    pictures.push(format!("{dir}/Cover.jpg"));
                }
                1 => {
                    pictures.push(format!("{dir}/Folder.png"));
                }
                2 => {
                    pictures.push(format!("{dir}/scan.png"));
                }
                _ => {
                    pictures.push(format!("{dir}/booklet1.jpg"));
                    pictures.push(format!("{dir}/booklet2.jpg"));
                }
            }
            for t in 1..=12u32 {
                let mut e = entry(
                    row,
                    &format!("{dir}/{t:02}.flac"),
                    &format!("Track {t}"),
                    &[&artist],
                    Some(&album),
                    Some(&artist),
                    t,
                );
                e.tags.picture = a % 4 == 3 && t == 1;
                entries.push(e);
                row += 1;
            }
        }
        // 400 compilation albums (12 tracks each = 4,800 songs), creating 4,800 distinct
        // artists that have no album of their own and need fallback artist cover lookup.
        for c in 0..400usize {
            let album = format!("Compilation {c:04}");
            let dir = format!("/music/Compilations/Comp {c:04}");
            if c % 2 == 0 {
                pictures.push(format!("{dir}/front.jpg"));
            }
            for t in 1..=12u32 {
                let guest = format!("Guest {c:04}-{t:02}");
                let mut e = entry(
                    row,
                    &format!("{dir}/CD 1/{t:02}.mp3"),
                    &format!("Hit {t}"),
                    &[&guest],
                    Some(&album),
                    None,
                    t,
                );
                e.tags.picture = c % 2 == 1 && t % 3 == 0;
                entries.push(e);
                row += 1;
            }
        }

        let start = std::time::Instant::now();
        let lib = group(&entries, &pictures, "", &|_| None);
        let elapsed = start.elapsed();
        let covered_artists = lib.artists.iter().filter(|a| a.cover_art.is_some()).count();
        eprintln!(
            "bench_group_large_library: songs={} albums={} artists={} pictures={} covered_artists={} elapsed={:?}",
            lib.songs.len(),
            lib.albums.len(),
            lib.artists.len(),
            pictures.len(),
            covered_artists,
            elapsed,
        );
        assert_eq!(lib.songs.len(), 24_000);
        assert_eq!(lib.albums.len(), 2_000);
        assert_eq!(lib.artists.len(), 6_400);
    }
}
