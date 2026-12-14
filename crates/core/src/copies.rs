//! A profile's local copy: where one of its sources is music files on this device (a local profile
//! among a group's members, [`SourceKind::Device`]) and another a server whose songs those files are, a
//! server's song plays from its file ([`Client::file_of`]), with the server reachable or not, and is never
//! fetched ahead. The server's copy is what shows, so its favorites, playlists and plays stay the
//! server's.
//!
//! A file is a server's song when the two are one ([`OneItem::same`], as a group's lists merge them): they
//! name one MusicBrainz recording, never two; naming none, the file has the song's name, size and format,
//! or its tags name the song. Of several files, the one whose path ends in most of the
//! song's folders is its; a song that could still be several files, or a file that could be several
//! songs, is none's, and it streams. The songs are matched from the sources' indexes after each sync, on
//! its thread, and the matches kept in `copy_matches`: a song plays from its file from the moment the
//! profile opens, its server reachable or not, and finding its file is one lookup.

use std::collections::HashMap;

use nori_library::merged::{brainz_id, file_ending, OneItem, SourceKind};
use rusqlite::{params, OptionalExtension};

use crate::client::Client;
use crate::{ItemKey, Keyed, Song};

impl Client {
    /// The file server song `id` plays from, its copy's, while it is there: a song whose file is on a
    /// drive unplugged since, or deleted, streams.
    pub(crate) fn copy_file(&self, id: &ItemKey) -> Option<crate::providers::local::SongFile> {
        let file = self.source_file(&self.copy_of(id)?)?;
        std::path::Path::new(&file.path).is_file().then_some(file)
    }

    /// The song of the profile's files that server song `id` plays from, as the last sync matched them;
    /// None for a song with none.
    fn copy_of(&self, id: &ItemKey) -> Option<ItemKey> {
        let c = self.core.db.lock();
        let mut st = c.prepare_cached("SELECT file_source, file_id FROM copy_matches WHERE server=sid() AND song_source=?1 AND song_id=?2").ok()?;
        let file = st.query_row(params![stored(&id.source), id.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok()??;
        Some(ItemKey { source: source_of(file.0), id: file.1 })
    }

    /// The sources' indexes changed: their songs are matched again, on the syncing thread, and the
    /// matches that changed kept. While an index can't be read, the matches stay as they were.
    pub(crate) fn match_copies_again(&self) {
        let kept = match self.match_copies().and_then(|now| self.keep_copies(now)) {
            Ok(()) => return,
            Err(e) => e,
        };
        crate::alog::info(&format!("local copy: the songs could not be matched: {kept}"));
    }

    /// Each song of the profile's servers that one of its device's files is ([`copies`]); none without
    /// both.
    fn match_copies(&self) -> crate::Result<HashMap<ItemKey, ItemKey>> {
        let others = self.core.others();
        let own = std::iter::once((None, self)).filter(|(_, c)| !c.core.is_group());
        let sources: Vec<(Option<String>, &Client)> = own.chain(others.iter().map(|(id, c)| (Some(id.clone()), &**c))).collect();
        let holding = |kind| sources.iter().filter(move |(_, c)| c.core.holds() == kind);
        if holding(SourceKind::Device).next().is_none() || holding(SourceKind::Library).next().is_none() {
            return Ok(HashMap::new());
        }
        let indexed = |kind| -> crate::Result<Vec<Song>> {
            let mut songs = Vec::new();
            for (id, c) in holding(kind) {
                songs.extend(c.core.indexed_songs()?.into_iter().map(|s| Song { source: id.clone(), ..s }));
            }
            Ok(songs)
        };
        Ok(copies(&indexed(SourceKind::Device)?, &indexed(SourceKind::Library)?))
    }

    /// Keeps `now` as the profile's matches, writing only what changed: a sync that changed nothing
    /// writes nothing, and a song asked for meanwhile waits for no long write.
    fn keep_copies(&self, now: HashMap<ItemKey, ItemKey>) -> crate::Result<()> {
        let mut c = self.core.db.lock();
        let then: HashMap<ItemKey, ItemKey> = {
            let mut st = c.prepare("SELECT song_source, song_id, file_source, file_id FROM copy_matches WHERE server=sid()")?;
            let rows = st.query_map([], |r| {
                Ok((ItemKey { source: source_of(r.get(0)?), id: r.get(1)? }, ItemKey { source: source_of(r.get(2)?), id: r.get(3)? }))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let gone: Vec<&ItemKey> = then.keys().filter(|song| !now.contains_key(*song)).collect();
        let changed: Vec<(&ItemKey, &ItemKey)> = now.iter().filter(|(song, file)| then.get(*song) != Some(*file)).collect();
        if gone.is_empty() && changed.is_empty() {
            return Ok(());
        }
        let tx = c.transaction()?;
        for song in gone {
            tx.prepare_cached("DELETE FROM copy_matches WHERE server=sid() AND song_source=?1 AND song_id=?2")?.execute(params![stored(&song.source), song.id])?;
        }
        for (song, file) in changed {
            tx.prepare_cached("INSERT OR REPLACE INTO copy_matches(server, song_source, song_id, file_source, file_id) VALUES(sid(), ?1, ?2, ?3, ?4)")?
                .execute(params![stored(&song.source), song.id, stored(&file.source), file.id])?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// A source as `copy_matches` keeps it: the profile's own (None) is empty.
fn stored(source: &Option<String>) -> &str {
    source.as_deref().unwrap_or_default()
}

fn source_of(stored: String) -> Option<String> {
    Some(stored).filter(|s| !s.is_empty())
}

/// Each of `songs`, a server's, that one of `files` is, by key. Of the songs and files that are one, a
/// pair counts where neither shares more of its path's end with another (B/A/01.flac is B/A/01.flac's,
/// not A/01.flac's); a song or file that could still be several is none's.
fn copies(files: &[Song], songs: &[Song]) -> HashMap<ItemKey, ItemKey> {
    // A file that is one with a song ([`OneItem::same`]) has its recording, its title and artist (its
    // tags), or its size (one file): each finds the candidates, so a song matches as a group's lists
    // merge it.
    let mut by_likeness: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut by_recording: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, f) in files.iter().enumerate() {
        by_likeness.entry(f.likeness()).or_default().push(at);
        by_size.entry(f.size).or_default().push(at);
        if let Some(id) = brainz_id(&f.music_brainz_id) {
            by_recording.entry(id).or_default().push(at);
        }
    }
    // Each song's files, with how much of their paths are one, and the most each file shares with any song.
    let mut most = vec![0usize; files.len()];
    let mut found: Vec<(&Song, Vec<(usize, usize)>)> = Vec::new();
    for song in songs.iter().filter(|s| !s.is_provider()) {
        let recording = brainz_id(&song.music_brainz_id).and_then(|id| by_recording.get(&id));
        let mut candidates: Vec<usize> = by_likeness.get(&song.likeness()).into_iter().chain(by_size.get(&song.size).filter(|_| song.size > 0)).chain(recording).flatten().copied().collect();
        candidates.sort_unstable();
        candidates.dedup();
        let same: Vec<(usize, usize)> = candidates.into_iter().filter(|&at| files[at].same(song)).map(|at| (at, file_ending(&files[at], song))).collect();
        for &(at, ending) in &same {
            most[at] = most[at].max(ending);
        }
        if !same.is_empty() {
            found.push((song, same));
        }
    }
    let mut taken = vec![0u32; files.len()];
    let mut pairs = Vec::new();
    for (song, mut same) in found {
        same.retain(|&(at, ending)| ending == most[at]);
        let longest = same.iter().map(|&(_, ending)| ending).max().unwrap_or(0);
        same.retain(|&(_, ending)| ending == longest);
        if let [(at, _)] = same[..] {
            taken[at] += 1;
            pairs.push((song.key(), at));
        }
    }
    pairs.into_iter().filter(|(_, at)| taken[*at] == 1).map(|(song, at)| (song, files[at].key())).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nori_local::testing::flac;
    use nori_testdir::TempDir;

    use super::*;
    use crate::client::tests::{block, Fake};
    use crate::db;
    use crate::settings::{SavedServer, ServerKind};
    use crate::transport::FailureKind;

    fn song(source: &str, id: &str, path: &str, size: u64) -> Song {
        let title = path.rsplit('/').next().unwrap_or_default();
        Song { source: Some(source.into()), id: id.into(), path: Some(path.into()), size, suffix: "flac".into(), title: title.into(), artist: "Ann".into(), ..Default::default() }
    }

    fn pairs(files: &[Song], songs: &[Song]) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = copies(files, songs).into_iter().map(|(s, f)| (s.id, f.id)).collect();
        found.sort();
        found
    }

    #[test]
    fn a_servers_song_is_the_file_whose_path_ends_in_most_of_its_own() {
        let files = [song("local", "f1", "/m/B/A/01.flac", 10), song("local", "f2", "/m/A/01.flac", 10), song("local", "f3", "/m/C/02.flac", 20)];
        let songs = [song("nd", "s1", "B/A/01.flac", 10), song("nd", "s2", "A/01.flac", 10), song("nd", "s3", "C/02.flac", 21), song("nd", "s4", "D/04.flac", 40)];
        assert_eq!(pairs(&files, &songs), [("s1".into(), "f1".into()), ("s2".into(), "f2".into())], "another size is another file; a song with no file streams");
    }

    #[test]
    fn a_file_elsewhere_is_known_by_its_tags() {
        let tagged = |s: Song| Song { title: "Teardrop".into(), album: "Mezzanine".into(), duration: 330, ..s };
        let files = [tagged(song("local", "f1", "/elsewhere/teardrop.flac", 11))];
        let songs = [tagged(song("nd", "s1", "Massive Attack/Mezzanine/01.flac", 10))];
        assert_eq!(pairs(&files, &songs), [("s1".into(), "f1".into())]);
    }

    /// A song and a file are one where a group's lists show them as one: by their recording, whatever else
    /// they say; never where they name two recordings.
    #[test]
    fn a_file_is_known_by_its_recording_and_never_by_another() {
        let recording = |id: &str, s: Song| Song { music_brainz_id: Some(id.into()), ..s };
        let files = [recording("R1", song("local", "f1", "/m/A/01 Teardrop.flac", 11)), recording("r2", song("local", "f2", "/m/A/02 Angel.flac", 20))];
        let songs = [recording("r1", song("nd", "s1", "B/teardrop (remaster).flac", 10)), recording("r3", song("nd", "s2", "A/02 Angel.flac", 20))];
        assert_eq!(pairs(&files, &songs), [("s1".into(), "f1".into())], "s2 is another recording, though the same file");
        for (file, song) in files.iter().zip(&songs) {
            assert_eq!(file.same(song), pairs(std::slice::from_ref(file), std::slice::from_ref(song)).len() == 1, "matched as merged");
        }
    }

    #[test]
    fn a_song_or_file_that_could_be_several_is_none() {
        let tagged = |s: Song, title: &str| Song { title: title.into(), album: "A".into(), duration: 100, ..s };
        let files = [tagged(song("local", "f1", "/x/1.flac", 1), "One"), tagged(song("local", "f2", "/y/1.flac", 2), "One"), tagged(song("local", "f3", "/z/3.flac", 3), "Three")];
        let songs = [tagged(song("nd", "s1", "q/1.flac", 9), "One"), tagged(song("nd", "s3", "q/3.flac", 9), "Three"), tagged(song("nd", "s4", "r/3.flac", 8), "Three")];
        assert_eq!(pairs(&files, &songs), [], "s1 could be either file; f3 could be s3 or s4");
    }

    #[test]
    fn a_providers_song_has_no_file() {
        let files = [song("local", "f1", "/m/A/01.flac", 10)];
        let songs = [song("nd", "ext-1", "A/01.flac", 10)];
        assert_eq!(pairs(&files, &songs), []);
    }

    /// A group of a server, `nd`, whose index holds `songs`, and of the music files in `music`, `local`;
    /// the server can't be reached.
    fn played_from(g: &Client, id: &ItemKey) -> Option<String> {
        g.file_of(id).map(|f| f.path)
    }

    fn group(dir: &TempDir, music: &std::path::Path, songs: &[Song]) -> Arc<Client> {
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        let core = crate::Core::new(db.clone(), "g".into(), Arc::default()).unwrap();
        core.use_kinds(kinds);
        core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["nd".into(), "local".into()], ..Default::default() }).unwrap();
        let wire = Arc::new(Fake::default());
        wire.fail(FailureKind::Connect);
        let nd = SavedServer { id: "nd".into(), url: "http://nd".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let server = core.open_source(db.clone(), nd, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        db::index(&mut server.core.db.lock(), &[], &[], songs).unwrap();
        let local = SavedServer { id: "local".into(), kind: ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
        core.open_source(db, local, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        Client::new(core, wire, crate::covers::CoverNet::new())
    }

    fn put(music: &std::path::Path, rel: &str, tags: &[&str]) -> u64 {
        let p = music.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let bytes = flac(440.0, tags, None);
        std::fs::write(p, &bytes).unwrap();
        bytes.len() as u64
    }

    fn indexed(id: &str, title: &str, path: &str, size: u64) -> Song {
        Song { id: id.into(), title: title.into(), artist: "Ann".into(), album: "First".into(), suffix: "flac".into(), size, path: Some(path.into()), duration: 1, ..Default::default() }
    }

    /// A server's song plays from its file in the group's local profile and is not fetched ahead; the
    /// group shows the server's copy; the group opened again still plays it from the file, before any
    /// sync; once the file is gone, it streams.
    #[test]
    fn a_groups_server_song_plays_from_its_local_file() {
        let dir = TempDir::new("copies-group");
        let music = dir.join("music");
        let size = put(&music, "Ann/First/01.flac", &["TITLE=Opening", "ARTIST=Ann", "ALBUM=First"]);
        put(&music, "Ann/Only here.flac", &["TITLE=Only here", "ARTIST=Ann", "ALBUM=Mine"]);
        let songs = [indexed("s1", "Opening", "Ann/First/01.flac", size), indexed("s2", "Closing", "Ann/First/02.flac", 9), indexed("s3", "Third", "Ann/First/03.flac", 9)];
        let g = group(&dir, &music, &songs);
        let server = |id: &str| ItemKey { source: Some("nd".into()), id: id.into() };
        assert_eq!(played_from(&g, &server("s1")), None, "nothing scanned yet");
        block(g.sync_library()).unwrap();
        assert_eq!(played_from(&g, &server("s1")), Some(music.join("Ann/First/01.flac").to_string_lossy().into_owned()));
        assert_eq!(played_from(&g, &server("s2")), None);

        let found = g.core.members_found("Opening".into(), 10).unwrap();
        assert_eq!(found.songs.iter().map(|s| s.key()).collect::<Vec<_>>(), [server("s1")], "one song, the server's");

        let mut queue: Vec<ItemKey> = ["s2", "s3", "s1", "s4"].iter().map(|id| server(id)).collect();
        queue.push(ItemKey { source: Some("local".into()), id: "local-9".into() });
        g.core.session.set(queue, Some(0), false, None);
        let ahead: Vec<String> = g.precache_targets(false).into_iter().map(|f| f.id.id).collect();
        assert_eq!(ahead, ["s4"], "the song after the next is fetched ahead, but not one with a file");

        // Opened again: the matches kept are read, not made again (the server's index, emptied here, would
        // match nothing).
        let reopened = group(&dir, &music, &songs);
        reopened.core.source("nd").unwrap().core.db.lock().execute("DELETE FROM items WHERE server=sid()", []).unwrap();
        assert_eq!(played_from(&reopened, &server("s1")), Some(music.join("Ann/First/01.flac").to_string_lossy().into_owned()), "as matched before, no sync needed");

        std::fs::remove_file(music.join("Ann/First/01.flac")).unwrap();
        assert_eq!(played_from(&g, &server("s1")), None, "a file gone streams, before a scan sees it");
        block(g.sync_library()).unwrap();
        assert_eq!(played_from(&g, &server("s1")), None);
    }
}
