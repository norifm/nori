//! A server profile's local copy: folders on this computer holding copies of the server's music files
//! (a Subsonic profile's `SavedServer::folders`). A scan matches each music file there to the indexed
//! songs it is a copy of; a matched song plays from its file ([`crate::providers::Provider::file`]),
//! with the server reachable or not, and is never fetched ahead. The library, favorites, playlists and
//! plays stay the server's.
//!
//! A copy is the very file: the size and format of the server's, and either its path ends in the song's
//! path on the server (the most of it, where several songs' paths are its path's end), or its tags name
//! the song's recording, or else its title and artist. A file that could still be several songs is none's,
//! and they stream. A file of a size and format no song of the server has is not read; tags read are kept
//! until their file changes. The files that are no song of the server are counted. A folder no longer
//! named takes its matches and counts with it, listed or not.

use std::collections::HashMap;
use std::sync::Arc;

use nori_library::merged::plain;
use nori_local::{FileKind, Files, FoundFile};
use parking_lot::{Mutex, RwLock};
use rusqlite::{params, Connection};

use crate::client::Client;
use crate::providers::local::SongFile;
use crate::{db, Core, CopyScan, IngestStats, Result};

/// The `kv` keys of how many files the last scan found that are no song of the server, and of how
/// many music files it found.
const STRAYS: &str = "copy_strays";
const FILES: &str = "copy_files";
/// The `kv` key of the folders those were counted in, one a line.
const COUNTED: &str = "copy_folders";

/// Tags read between writes of them: a first scan of a large copy keeps what it read in parts.
const BATCH: usize = 256;

/// A server profile's local copy, read through the platform's files ([`crate::providers::Kinds::files`]).
#[derive(Default)]
pub(crate) struct Copies {
    /// The folders the copy is in; none for a profile without one.
    folders: RwLock<Vec<String>>,
    /// Held by the scan running; a second waits for it.
    scanning: Mutex<()>,
    /// How far the scan running is; None while none runs.
    progress: Mutex<Option<CopyScan>>,
}

/// Marks a scan running for as long as it lives.
struct Scanning<'a>(&'a Mutex<Option<CopyScan>>);

impl Drop for Scanning<'_> {
    fn drop(&mut self) {
        *self.0.lock() = None;
    }
}

impl Copies {
    /// Names the copy's `folders`: the songs matched to a file outside them are no longer, though the
    /// folders can't be listed.
    pub(crate) fn configure(&self, core: &Core, folders: Vec<String>) -> Result<()> {
        let mut c = core.db.lock();
        let gone: Vec<String> = matched(&c)?.into_iter().filter(|(_, path)| !within(path, &folders)).map(|(song, _)| song).collect();
        if !gone.is_empty() {
            let tx = c.transaction()?;
            for song in &gone {
                tx.prepare_cached("DELETE FROM copy_songs WHERE server=sid() AND song_id=?1")?.execute([song])?;
            }
            tx.commit()?;
        }
        *self.folders.write() = folders;
        Ok(())
    }

    /// The platform's files `core` reads, while the profile names folders for its copy.
    fn kept(&self, core: &Core) -> Option<Arc<dyn Files>> {
        if self.folders.read().is_empty() {
            return None;
        }
        core.kinds.read().files()
    }

    /// The copy of song `id`, if the last scan found one and it is still there: a song whose copy is on a
    /// drive unplugged since streams. A copy is in folders the user names, on this computer's disk.
    pub(crate) fn file(&self, core: &Core, id: &str) -> Option<SongFile> {
        let files = self.kept(core)?;
        let path: String = core.db.lock().query_row("SELECT path FROM copy_songs WHERE server=sid() AND song_id=?1", [id], |r| r.get(0)).ok()?;
        std::path::Path::new(&path).is_file().then_some(SongFile { path, files })
    }

    /// What the last scan found, in the counts of the local copy alone; None without a copy.
    pub(crate) fn found(&self, core: &Core) -> Result<Option<IngestStats>> {
        if self.kept(core).is_none() {
            return Ok(None);
        }
        let c = core.db.lock();
        let songs = c.query_row("SELECT count(*) FROM copy_songs WHERE server=sid()", [], |r| r.get(0))?;
        // Files counted in other folders than these are not theirs.
        let counted = db::kv_get(&c, COUNTED)?.is_some_and(|f| f == self.folders.read().join("\n"));
        let kept = |key| db::kv_get(&c, key).map(|n| n.and_then(|n| n.parse().ok()).filter(|_| counted).unwrap_or(0));
        Ok(Some(found(&c, songs, kept(STRAYS)?, kept(FILES)?)?))
    }

    /// Matches what the copy's folders hold now with the songs of `core`'s index; what it found, None
    /// without a copy. While the folders can't be listed, the copy stays as the last scan found it.
    pub(crate) fn scan(&self, core: &Core, started: &dyn Fn()) -> Result<Option<IngestStats>> {
        let Some(files) = self.kept(core) else { return Ok(None) };
        let _one = self.scanning.lock();
        *self.progress.lock() = Some(CopyScan::default());
        let _running = Scanning(&self.progress);
        started();
        let folders = self.folders.read().clone();
        let Some(listed) = files.list(&folders) else { return self.found(core) };
        let mut music: Vec<FoundFile> = listed.into_iter().filter(|f| nori_local::kind_of(&f.path) == Some(FileKind::Music)).collect();
        music.sort_by(|a, b| a.path.cmp(&b.path));
        let total = music.len() as u32;
        let (originals, read_then, matched_then, counted_then) = {
            let c = core.db.lock();
            (Originals::of(&c)?, tags_kept(&c)?, matched(&c)?, (db::kv_get(&c, STRAYS)?, db::kv_get(&c, FILES)?, db::kv_get(&c, COUNTED)?))
        };
        let mut found: HashMap<String, String> = HashMap::new();
        let mut read: HashMap<String, Read> = HashMap::new();
        let mut unwritten: Vec<(String, Read)> = Vec::new();
        let mut strays = 0u32;
        for (done, file) in music.iter().enumerate() {
            *self.progress.lock() = Some(CopyScan { done: done as u32, total });
            let candidates = originals.candidates(&file.path, file.size);
            let mut songs = by_path(candidates, &file.path);
            if songs.is_empty() && !candidates.is_empty() {
                let said = match read_then.get(&file.path) {
                    Some(r) if r.size == file.size && r.modified_ms == file.modified_ms => r.said.clone(),
                    _ => {
                        let r = Read { size: file.size, modified_ms: file.modified_ms, said: said(&*files, &file.path) };
                        unwritten.push((file.path.clone(), r.clone()));
                        if unwritten.len() >= BATCH {
                            keep_tags(&core.db.lock(), &std::mem::take(&mut unwritten))?;
                        }
                        r.said
                    }
                };
                songs = by_tags(candidates, &said);
                read.insert(file.path.clone(), Read { size: file.size, modified_ms: file.modified_ms, said });
            }
            match songs.as_slice() {
                [] => strays += 1,
                [song] => {
                    found.entry(song.id.clone()).or_insert_with(|| file.path.clone());
                }
                // A file that could be any of several songs is none's: they stream.
                _ => {}
            }
        }
        let mut c = core.db.lock();
        let tx = c.transaction()?;
        keep_tags(&tx, &unwritten)?;
        // Tags of a file no longer listed, or listed but no longer read, go.
        let gone: Vec<&String> = read_then.keys().filter(|p| !read.contains_key(*p)).collect();
        for path in gone {
            tx.prepare_cached("DELETE FROM copy_tags WHERE server=sid() AND path=?1")?.execute([path])?;
        }
        if found != matched_then {
            tx.execute("DELETE FROM copy_songs WHERE server=sid()", [])?;
            let mut st = tx.prepare_cached("INSERT INTO copy_songs(server, song_id, path) VALUES(sid(), ?1, ?2)")?;
            for (song, path) in &found {
                st.execute(params![song, path])?;
            }
        }
        for (key, then, now) in [(STRAYS, &counted_then.0, strays.to_string()), (FILES, &counted_then.1, total.to_string()), (COUNTED, &counted_then.2, folders.join("\n"))] {
            if then.as_deref() != Some(now.as_str()) {
                db::kv_put(&tx, key, &now)?;
            }
        }
        let stats = self::found(&tx, found.len() as u32, strays, total)?;
        tx.commit()?;
        Ok(Some(stats))
    }
}

/// A local copy's counts: its `songs` of the server's, and its `strays` of its `files`.
fn found(c: &Connection, songs: u32, strays: u32, files: u32) -> rusqlite::Result<IngestStats> {
    Ok(IngestStats { copies: songs, strays, copy_files: files, copy_of_songs: db::count(c, db::ItemKind::Song)?, ..Default::default() })
}

impl Client {
    /// Scans the local copy of the profile's server, and of each of its members' ([`crate::copies`]),
    /// for what their folders hold now; `started` hears each scan start ([`Client::copy_scan`]).
    pub fn sync_copies(&self, started: &dyn Fn()) {
        let scan = |c: &Client| {
            if let Some(copies) = c.core.provider().copies() {
                if let Err(e) = copies.scan(&c.core, started) {
                    crate::alog::info(&format!("local copy: the scan failed: {e}"));
                }
            }
        };
        scan(self);
        for (_, member) in self.core.others() {
            scan(member.as_ref());
        }
    }

    /// How far the scans of the profile's local copy, and its members', are; None while none runs.
    pub fn copy_scan(&self) -> Option<CopyScan> {
        let of = |c: &Client| c.core.provider().copies().and_then(|copies| *copies.progress.lock());
        std::iter::once(of(self)).chain(self.core.others().iter().map(|(_, m)| of(m.as_ref()))).flatten().reduce(|a, b| CopyScan { done: a.done + b.done, total: a.total + b.total })
    }

    /// Whether the profile, or one of its members, has a local copy of its server's music.
    pub fn keeps_copies(&self) -> bool {
        let keeps = |c: &Client| c.core.provider().copies().is_some_and(|copies| copies.kept(&c.core).is_some());
        keeps(self) || self.core.others().iter().any(|(_, member)| keeps(member.as_ref()))
    }
}

/// A song of the server, as a copy is matched to it.
#[derive(Debug, Clone, PartialEq)]
struct Original {
    id: String,
    /// Its path on the server, by folder; empty where the server gives none.
    path: Vec<String>,
    /// Its title and artist, [`plain`].
    title: String,
    artist: String,
    /// Its MusicBrainz recording, lower case.
    recording: Option<String>,
}

/// The server's songs by size and format.
#[derive(Default)]
struct Originals(HashMap<(u64, String), Vec<Original>>);

impl Originals {
    /// The songs of the index in `c`, but a provider's not in the library.
    fn of(c: &Connection) -> rusqlite::Result<Originals> {
        let mut st = c.prepare_cached(
            "SELECT id, coalesce(path, ''), coalesce(size, 0), coalesce(suffix, ''), coalesce(title, ''), coalesce(artist, ''), music_brainz_id
             FROM items WHERE server=sid() AND kind=?1 AND coalesce(is_external, 0)=0",
        )?;
        let rows = st.query_map([db::ItemKind::Song], |r| {
            let (path, size, suffix): (String, i64, String) = (r.get(1)?, r.get(2)?, r.get(3)?);
            let (title, artist): (String, String) = (r.get(4)?, r.get(5)?);
            let song = Original { id: r.get(0)?, path: folders(&path), title: plain(&title), artist: plain(&artist), recording: recording(r.get::<_, Option<String>>(6)?.as_deref()) };
            Ok(((size as u64, suffix.to_ascii_lowercase()), song))
        })?;
        let mut by = Originals::default();
        for row in rows {
            let (key, song) = row?;
            if key.0 > 0 && !crate::is_provider_id(&song.id) {
                by.0.entry(key).or_default().push(song);
            }
        }
        Ok(by)
    }

    /// The songs the file at `path`, `size` bytes long, can be a copy of: those of its size and format.
    fn candidates(&self, path: &str, size: u64) -> &[Original] {
        self.0.get(&(size, nori_local::extension(path))).map_or(&[], Vec::as_slice)
    }
}

/// `path`'s folders and name, split at either kind of slash.
fn folders(path: &str) -> Vec<String> {
    path.split(['/', '\\']).filter(|p| !p.is_empty()).map(str::to_string).collect()
}

/// A MusicBrainz id as compared, None for none.
fn recording(id: Option<&str>) -> Option<String> {
    id.map(str::trim).filter(|i| !i.is_empty()).map(str::to_ascii_lowercase)
}

/// Of `candidates`, those whose path on the server the file at `path` ends in, folder by folder.
fn by_path<'a>(candidates: &'a [Original], path: &str) -> Vec<&'a Original> {
    let local = folders(path);
    let ending: Vec<&Original> = candidates.iter().filter(|o| !o.path.is_empty() && local.ends_with(&o.path)).collect();
    // Of those, the songs whose path it ends in most fully: B/A/01.flac is B/A/01.flac's, not A/01.flac's.
    let most = ending.iter().map(|o| o.path.len()).max().unwrap_or(0);
    ending.into_iter().filter(|o| o.path.len() == most).collect()
}

/// Whether `path` is in one of `folders`, by whole folders.
fn within(path: &str, folders: &[String]) -> bool {
    folders.iter().any(|f| std::path::Path::new(path).starts_with(f))
}

/// Of `candidates`, those the tags `said` name: the same recording where both name one, else the same
/// title and an artist the song credits.
fn by_tags<'a>(candidates: &'a [Original], said: &Said) -> Vec<&'a Original> {
    candidates.iter().filter(|o| same_song(o, said)).collect()
}

fn same_song(o: &Original, said: &Said) -> bool {
    if let (Some(a), Some(b)) = (&o.recording, recording(said.recording.as_deref())) {
        return *a == b;
    }
    let title = said.title.as_deref().map(plain).is_some_and(|t| !t.is_empty() && t == o.title);
    let artist = said.artist.as_deref().map(plain).is_some_and(|a| !a.is_empty() && o.artist.contains(&a));
    title && artist
}

/// What a file's tags say of the song it holds.
#[derive(Debug, Clone, Default, PartialEq)]
struct Said {
    title: Option<String>,
    /// The first artist credited.
    artist: Option<String>,
    recording: Option<String>,
}

/// The tags of the file at `path`; none for a file nori doesn't read.
fn said(files: &dyn Files, path: &str) -> Said {
    let Some(read) = files.open(path).ok().and_then(|f| nori_local::tags::read(f, &nori_local::extension(path)).ok()) else { return Said::default() };
    let t = read.tags;
    Said { title: t.title, artist: t.artists.into_iter().next(), recording: t.recording }
}

/// A file's tags as read when it was the size and time it was.
#[derive(Debug, Clone, PartialEq)]
struct Read {
    size: u64,
    modified_ms: i64,
    said: Said,
}

/// The tags kept of files read, by path.
fn tags_kept(c: &Connection) -> rusqlite::Result<HashMap<String, Read>> {
    let mut st = c.prepare_cached("SELECT path, size, modified, title, artist, recording FROM copy_tags WHERE server=sid()")?;
    let rows = st.query_map([], |r| {
        let said = Said { title: r.get(3)?, artist: r.get(4)?, recording: r.get(5)? };
        Ok((r.get(0)?, Read { size: r.get::<_, i64>(1)? as u64, modified_ms: r.get(2)?, said }))
    })?;
    rows.collect()
}

fn keep_tags(c: &Connection, read: &[(String, Read)]) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached("INSERT OR REPLACE INTO copy_tags(server, path, size, modified, title, artist, recording) VALUES(sid(), ?1, ?2, ?3, ?4, ?5, ?6)")?;
    for (path, r) in read {
        st.execute(params![path, r.size as i64, r.modified_ms, r.said.title, r.said.artist, r.said.recording])?;
    }
    Ok(())
}

/// The songs the last scan matched, with their files.
fn matched(c: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    let mut st = c.prepare_cached("SELECT song_id, path FROM copy_songs WHERE server=sid()")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nori_local::testing::flac;
    use nori_local::{MediaSource, MusicPlace};
    use nori_testdir::TempDir;

    use super::*;
    use crate::client::tests::Fake;
    use crate::providers::Kinds;
    use crate::settings::{SavedServer, ServerKind};
    use crate::{ItemKey, Song};

    /// The disk's files, music opened counted.
    struct Counted(nori_local::Disk, AtomicUsize);

    impl Files for Counted {
        fn place(&self) -> MusicPlace {
            self.0.place()
        }

        fn list(&self, folders: &[String]) -> Option<Vec<FoundFile>> {
            self.0.list(folders)
        }

        fn open(&self, path: &str) -> std::io::Result<Box<dyn MediaSource>> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.open(path)
        }
    }

    /// Writes `bytes` at `rel` under `dir`; its size.
    fn put(dir: &Path, rel: &str, bytes: &[u8]) -> u64 {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
        bytes.len() as u64
    }

    fn song(id: &str, title: &str, path: &str, size: u64) -> Song {
        Song { id: id.into(), title: title.into(), artist: "Ann".into(), album: "First".into(), suffix: "flac".into(), size, path: Some(path.into()), ..Default::default() }
    }

    /// A client over a server profile whose index holds `songs`, its local copy in `folders`.
    fn opened(files: Arc<dyn Files>, folders: Vec<String>, songs: &[Song]) -> Arc<Client> {
        let core = Core::new(String::new(), "s".into(), Arc::default()).unwrap();
        let kinds = Kinds::builtin();
        kinds.set_files(files);
        core.use_kinds(kinds);
        core.configure_profile(SavedServer { id: "s".into(), kind: ServerKind::Subsonic, url: "http://x".into(), user: "u".into(), folders, ..Default::default() }).unwrap();
        db::index(&mut core.db.lock(), &[], &[], songs).unwrap();
        Client::new(core, Arc::new(Fake::default()), Default::default())
    }

    /// A copy's songs and files not on the server, each with its share.
    fn counts(songs: u32, songs_percent: u32, strays: u32, strays_percent: u32) -> Option<crate::CopyCounts> {
        Some(crate::CopyCounts { songs, songs_percent, strays, strays_percent })
    }

    fn played_from(c: &Client, id: &str) -> Option<String> {
        c.file_of(&ItemKey::own(id)).map(|f| f.path)
    }

    #[test]
    fn a_copy_is_the_file_of_the_songs_path_size_and_format() {
        let dir = TempDir::new("copy-path");
        let size = put(&dir, "Ann/First/01.flac", &flac(440.0, &["TITLE=Opening"], None));
        let other = put(&dir, "Ann/First/02.flac", &flac(550.0, &["TITLE=End"], None));
        let songs = [
            song("s1", "Opening", "Ann/First/01.flac", size),
            song("s2", "Closing", "Ann/First/02.flac", other + 1),
            song("s3", "Opening", "Elsewhere/01.flac", size),
        ];
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(files.clone(), vec![dir.to_string_lossy().into()], &songs);
        assert_eq!(c.core.provider().copies().unwrap().scan(&c.core, &|| {}).unwrap().map(|s| s.copy()), counts(1, 33, 1, 50));
        assert_eq!(played_from(&c, "s1"), Some(dir.join("Ann/First/01.flac").to_string_lossy().into_owned()));
        assert_eq!(played_from(&c, "s2"), None, "another size: the server's file is another");
        assert_eq!(played_from(&c, "s3"), None, "a song of another path is matched by path alone");
        assert_eq!(files.1.load(Ordering::Relaxed), 0, "no file is read: s1 matched by its path, and no song is 02.flac's size");
        let size = c.core.index_size().unwrap();
        assert_eq!((size.songs, Some(size.copy())), (3, counts(1, 33, 1, 50)));
    }

    /// A server that makes its songs' paths up (Navidrome's default) is matched by the files' tags.
    #[test]
    fn a_copy_elsewhere_is_known_by_its_tags() {
        let dir = TempDir::new("copy-tags");
        let opening = put(&dir, "a/1.flac", &flac(440.0, &["TITLE=Opening", "ARTIST=Ann"], None));
        let other = put(&dir, "a/2.flac", &flac(440.0, &["TITLE=Openinx", "ARTIST=Ann"], None));
        let mbid = put(&dir, "b/1.flac", &flac(550.0, &["TITLE=Wrong title", "ARTIST=Ann", "MUSICBRAINZ_RECORDINGID=AB-12"], None));
        assert_eq!(opening, other, "two files of one size");
        let songs = [
            Song { artist: "Ann & Bo".into(), ..song("s1", "opening", "Ann & Bo/First/01 - Opening.flac", opening) },
            Song { music_brainz_id: Some("ab-12".into()), ..song("s2", "Closing", "Ann/First/02 - Closing.flac", mbid) },
        ];
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(files.clone(), vec![dir.to_string_lossy().into()], &songs);
        let provider = c.core.provider();
        let copies = provider.copies().unwrap();
        assert_eq!(copies.scan(&c.core, &|| {}).unwrap().map(|s| s.copy()), counts(2, 100, 1, 33));
        assert_eq!(played_from(&c, "s1"), Some(dir.join("a/1.flac").to_string_lossy().into_owned()), "its title and an artist it credits");
        assert_eq!(played_from(&c, "s2"), Some(dir.join("b/1.flac").to_string_lossy().into_owned()), "its recording");
        assert_eq!(files.1.load(Ordering::Relaxed), 3);
        assert_eq!(copies.scan(&c.core, &|| {}).unwrap().map(|s| s.copy()), counts(2, 100, 1, 33));
        assert_eq!(files.1.load(Ordering::Relaxed), 3, "tags read are kept");
        std::fs::remove_file(dir.join("a/1.flac")).unwrap();
        assert_eq!(played_from(&c, "s1"), None, "a file gone streams, before a scan sees it");
        assert_eq!(copies.scan(&c.core, &|| {}).unwrap().map(|s| s.copy()), counts(1, 50, 1, 50));
        assert_eq!(c.core.db.lock().query_row("SELECT count(*) FROM copy_tags", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "its tags go with it");
    }

    #[test]
    fn a_song_with_a_copy_plays_from_it_and_is_not_fetched_ahead() {
        let dir = TempDir::new("copy-ahead");
        let size = put(&dir, "Ann/First/01.flac", &flac(440.0, &["TITLE=Opening"], None));
        let songs = [song("s1", "Opening", "Ann/First/01.flac", size), song("s2", "Closing", "Ann/First/02.flac", 9), song("s3", "Third", "Ann/First/03.flac", 9)];
        let c = opened(Arc::new(nori_local::Disk::folders()), vec![dir.to_string_lossy().into()], &songs);
        let heard = std::cell::Cell::new(None);
        c.sync_copies(&|| heard.set(c.copy_scan()));
        assert_eq!(heard.get(), Some(CopyScan { done: 0, total: 0 }), "a scan is heard once it runs, still finding its files");
        assert_eq!(c.copy_scan(), None, "and no longer once it ends");
        c.core.session.set(crate::tests::keys(&["s2", "s3", "s1", "s4"]), Some(0), false, None);
        let ahead: Vec<String> = c.precache_targets(false).into_iter().map(|f| f.id.id).collect();
        assert_eq!(ahead, ["s4"], "the song after the next is fetched ahead, but not from a copy");

        c.core.configure_profile(SavedServer { id: "s".into(), kind: ServerKind::Subsonic, url: "http://x".into(), user: "u".into(), ..Default::default() }).unwrap();
        assert_eq!(played_from(&c, "s1"), None, "a profile without a copy streams");
        assert!(!c.keeps_copies());
        assert_eq!(c.core.index_size().unwrap().copies, 0);
    }

    #[test]
    fn a_files_tags_name_its_song() {
        let o = Original { id: "s".into(), path: Vec::new(), title: plain("Song (Live)"), artist: plain("Ann & Bo"), recording: Some("ab".into()) };
        let said = |title: &str, artist: &str, recording: Option<&str>| Said { title: Some(title.into()), artist: Some(artist.into()), recording: recording.map(Into::into) };
        let cases = [
            (said("song (live)", "bo", None), true),
            (said("Song", "Ann", None), false),
            (said("Song (Live)", "Cy", None), false),
            (said("Other", "Cy", Some("AB")), true),
            (said("Song (Live)", "Ann", Some("cd")), false),
            (Said::default(), false),
        ];
        for (s, same) in cases {
            assert_eq!(same_song(&o, &s), same, "{s:?}");
        }
    }

    /// A folder no longer named is no longer the copy, though the folders named now can't be listed.
    #[test]
    fn a_folder_left_out_is_no_longer_the_copy() {
        let dir = TempDir::new("copy-left");
        let size = put(&dir, "Ann/First/01.flac", &flac(440.0, &["TITLE=Opening"], None));
        put(&dir, "Bo/01.flac", &flac(550.0, &["TITLE=Not the server's"], None));
        let c = opened(Arc::new(nori_local::Disk::folders()), vec![dir.to_string_lossy().into()], &[song("s1", "Opening", "Ann/First/01.flac", size)]);
        c.sync_copies(&|| {});
        assert!(played_from(&c, "s1").is_some());
        assert_eq!(Some(c.core.index_size().unwrap().copy()), counts(1, 100, 1, 50));
        let unplugged = dir.join("unplugged").to_string_lossy().into_owned();
        c.core.configure_profile(SavedServer { id: "s".into(), kind: ServerKind::Subsonic, url: "http://x".into(), user: "u".into(), folders: vec![unplugged], ..Default::default() }).unwrap();
        c.sync_copies(&|| {});
        assert_eq!(played_from(&c, "s1"), None, "streamed, not played from the folder left out");
        assert_eq!(Some(c.core.index_size().unwrap().copy()), counts(0, 0, 0, 0), "nothing counted of the folder left out");
    }

    /// A file that could be any of several songs is none's: they stream.
    #[test]
    fn a_file_two_songs_could_be_is_neither() {
        let dir = TempDir::new("copy-two");
        let size = put(&dir, "B/A/01.flac", &flac(440.0, &["TITLE=Opening", "ARTIST=Ann"], None));
        let twin = put(&dir, "x/1.flac", &flac(550.0, &["TITLE=Closing", "ARTIST=Ann"], None));
        let songs = [
            song("short", "Opening", "A/01.flac", size),
            song("long", "Opening", "B/A/01.flac", size),
            song("p", "Closing", "P/2.flac", twin),
            song("q", "Closing", "Q/3.flac", twin),
        ];
        let c = opened(Arc::new(nori_local::Disk::folders()), vec![dir.to_string_lossy().into()], &songs);
        c.sync_copies(&|| {});
        assert_eq!(played_from(&c, "long"), Some(dir.join("B/A/01.flac").to_string_lossy().into_owned()), "the path its own ends in most fully");
        assert_eq!(played_from(&c, "short"), None);
        assert_eq!((played_from(&c, "p"), played_from(&c, "q")), (None, None), "the same tags of two songs name neither");
        assert_eq!(c.core.index_size().unwrap().strays, 0, "a file of the server's songs is no stray");
    }

    #[test]
    fn a_path_matches_by_whole_folders() {
        let o = |p: &str| Original { id: p.into(), path: folders(p), title: String::new(), artist: String::new(), recording: None };
        let songs = [o("Ann/01.flac"), o("nn/01.flac"), o("")];
        let ids = |path: &str| by_path(&songs, path).into_iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids("/music/Ann/01.flac"), ["Ann/01.flac"]);
        assert_eq!(ids("C:\\Music\\Ann\\01.flac"), ["Ann/01.flac"]);
        assert!(ids("/music/01.flac").is_empty());
    }
}
