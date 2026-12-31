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
//! songs, is none's, and it streams. The songs are matched when the sources' indexes change, on
//! its thread. Verified mirrors use the size index directly, other pairs are kept in `copy_matches`.
//! A song plays from its file from the moment the profile opens, its server reachable or not.

mod mirror;
mod recordings;
pub(crate) use recordings::Recordings;
pub use recordings::{PlaybackSource, RecordingFallback, RecordingInfo};
mod import;
pub(crate) use import::{capture, ImportFiles};

use std::collections::HashMap;

use nori_library::merged::{file_ending, Candidates, OneItem, SourceKind};
use rusqlite::params;

use crate::client::Client;
use crate::{db, Core, ItemKey, Keyed, Song};

use db::items::{copy_revisions, CopyMember, CopyView, COPY_VIEW};

impl Core {
    fn copy_members(&self) -> Vec<CopyMember> {
        let mut members = Vec::new();
        let mut add = |source, kind| {
            if kind != SourceKind::Service {
                members.push(CopyMember { source, device: kind == SourceKind::Device, revision: None });
            }
        };
        if !self.is_group() {
            add(None, self.holds());
        }
        for (id, c) in self.others() {
            add(Some(id), c.core.holds());
        }
        members
    }

    /// Missing, stale or unreadable matches must never hide a local song.
    pub(crate) fn copy_view(&self) -> Option<CopyView> {
        if !self.is_group() {
            return None;
        }
        self.with_copy_view(|_, view| view)
    }

    fn with_copy_view<T>(&self, read: impl FnOnce(&rusqlite::Connection, Option<CopyView>) -> Option<T>) -> Option<T> {
        if !self.is_group() {
            return read(&self.db.lock(), None);
        }
        let mut members = self.copy_members();
        if !members.iter().any(|m| m.device) {
            return None;
        }
        let c = self.db.lock();
        CopyView::with_current(&c, &mut members, |view| read(&c, view.filter(|v| v.matched > 0))).ok()?
    }
}

impl Client {
    /// Prefer an indexed copy. Defer any plugin lookup to the loader, never the audio thread.
    /// The queue, its history and all library operations keep the original ItemKey.
    pub fn playback_source(&self, id: &ItemKey) -> Option<PlaybackSource> {
        let source = id.source.as_ref()?;
        let mut members = {
            let sources = self.core.sources.read();
            if !sources.iter().any(|s| s.playback_only) || !sources.iter().any(|s| &s.id == source && !s.playback_only) {
                return None;
            }
            sources.iter().filter(|s| s.playback_only).map(|s| (s.id.clone(), s.client.clone())).collect::<Vec<_>>()
        };
        if self.recordings.lock().originals.contains(id) || nori_model::is_shared(&id.id) || crate::queue::is_radio(&id.id) || self.core.transfers().held().state(id) == crate::transfers::HeldState::Done {
            return None;
        }
        let song = self.core.session.song(id)?;
        if song.title.trim().is_empty() { return None }
        if let Some(file) = self.source_file(id) {
            // An unreadable folder keeps its index. Only try indexed alternatives
            // for a missing file here. A paired device's path is just a format hint.
            if !self.core.source(source)?.core.owns_local_files() { return None }
            members.retain(|(_, client)| client.core.holds() != SourceKind::Service);
            if members.is_empty() || file.available() { return None }
        } else if self.copy_file(id).is_some() {
            return None;
        }
        let title = db::natural_key(&song.title);
        let mut plugins = Vec::new();
        // Keep the user's order within each tier. An unplugged drive is not a match.
        for local in [true, false] {
            for (member, client) in &members {
                if client.core.provider.read().hosted { continue }
                if matches!(client.core.kind(), crate::settings::ServerKind::Plugin { .. }) {
                    if !local && self.lookup_allowed(member, client) {
                        plugins.push((member.clone(), client.clone()));
                    }
                    continue;
                }
                if client.core.holds() == SourceKind::Service { continue }
                if (client.core.holds() == SourceKind::Device) != local || !self.core.still_has(member) { continue }
                if !local && (self.offline() || self.offline_mode() || (self.metered() && client.wifi_only())) { continue }
                let Some(copy) = client.indexed_copy(&song, &title) else { continue };
                let key = ItemKey { source: Some(member.clone()), id: copy };
                if !local || self.source_file(&key).is_some_and(|file| file.available()) {
                    if let Some(seq) = self.requested_entry(id) { self.attempted(seq, Ok(member.clone())); }
                    return Some(PlaybackSource::Indexed(key));
                }
            }
        }
        self.plugin_lookup(song, plugins)
    }

    #[cfg(test)]
    fn playback_copy(&self, id: &ItemKey) -> Option<ItemKey> {
        match self.playback_source(id)? {
            PlaybackSource::Indexed(key) => Some(key),
            PlaybackSource::Lookup { .. } => None,
        }
    }

    fn indexed_copy(&self, song: &Song, title: &[u8]) -> Option<String> {
        // Use the member's title index, then the same recording and tag checks as merged lists.
        // Fail closed on ambiguous editions or a partial read of the index.
        let c = self.core.db.lock();
        let mut st = c.prepare_cached(&format!("SELECT {} FROM items i WHERE i.server=sid() AND i.kind=2 AND i.title_key=?1", db::items::SONG)).ok()?;
        let mut rows = st.query([title]).ok()?;
        let mut found = None;
        while let Some(row) = rows.next().ok()? {
            let candidate = db::items::song(row, 0).ok()?;
            if candidate.is_provider() || !recordings::compatible(song, &candidate) || !candidate.same(song) { continue }
            if found.is_some() { return None }
            found = Some(candidate.id);
        }
        found
    }

    /// The file server song `id` plays from, its copy's, while it is there: a song whose file is on a
    /// drive unplugged since, or deleted, streams.
    pub(crate) fn copy_file(&self, id: &ItemKey) -> Option<crate::providers::local::SongFile> {
        self.source_file(&self.copy_of(id)?).filter(|file| file.available())
    }

    /// Only a matched server song can fall back to streaming when its file fails to open.
    pub fn can_stream_copy(&self, id: &ItemKey) -> bool {
        !self.is_provider(id) && self.copy_of(id).is_some()
    }

    /// The song of the profile's files that server song `id` plays from, as the last sync matched them;
    /// None for a song with none.
    fn copy_of(&self, id: &ItemKey) -> Option<ItemKey> {
        self.core.with_copy_view(|c, view| {
            if let Some(view) = view.as_ref().filter(|v| v.by_file.is_some()) {
                return mirror::lookup(c, view, id.source.as_deref()?, &id.id, false);
            }
            let mut st = c.prepare_cached(
                "SELECT file_source, file_id, EXISTS(SELECT 1 FROM kv WHERE server=sid() AND key=?3)
                 FROM copy_matches WHERE server=sid() AND song_source=?1 AND song_id=?2"
            ).ok()?;
            let file = st.query_row(params![stored(&id.source), id.id, COPY_VIEW], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?))
            }).ok()?;
            // Older installations have pairs but no revisions until the first sync.
            if file.2 && self.core.is_group() && view.is_none() {
                return None;
            }
            Some(ItemKey { source: source_of(file.0), id: file.1 })
        })
    }

    /// A file selected directly from a folder or local playlist still belongs to
    /// its matched server in this group. Never guess across accounts or stale scans.
    pub(crate) fn server_of_file(&self, source: &str, file: &str) -> Option<ItemKey> {
        if !self.core.still_has(source) {
            return None;
        }
        let song = self.core.with_copy_view(|c, view| {
            let view = view.filter(|v| v.device(source))?;
            if view.by_file.is_some() {
                return mirror::lookup(c, &view, source, file, true);
            }
            let mut st = c.prepare_cached("SELECT song_source, song_id FROM copy_matches WHERE server=sid() AND file_source=?1 AND file_id=?2 LIMIT 2").ok()?;
            let mut rows = st.query(params![source, file]).ok()?;
            let row = rows.next().ok()??;
            let server: String = row.get(0).ok()?;
            let id = row.get(1).ok()?;
            if rows.next().ok()?.is_some() || !view.members.iter().any(|m| !m.device && m.source.as_deref() == Some(&server)) {
                return None;
            }
            Some(ItemKey { source: Some(server), id })
        })?;
        self.core.still_has(song.source.as_deref()?).then_some(song)
    }

    pub(crate) fn match_copies_again(&self) {
        if let Err(e) = self.refresh_copies() {
            crate::alog::info(&format!("local copy: the songs could not be matched: {e}"));
        }
    }

    fn refresh_copies(&self) -> crate::Result<()> {
        let mut members = self.core.copy_members();
        let saved = {
            let c = self.core.db.lock();
            copy_revisions(&c, &mut members)?;
            CopyView::saved(&c)?
        };
        if saved.as_ref().is_some_and(|view| view.members == members) {
            return Ok(());
        }
        if self.core.is_group() && members.len() == 2 && members[0].device != members[1].device {
            // Compare fresh imports and previously independent indexes without
            // holding the database write lock. Existing mirrors can just append.
            let initial = if saved.as_ref().is_some_and(|v| v.by_file.is_some()) {
                None
            } else {
                import::matched(&self.core, &members)?
            };
            let mut c = self.core.db.lock();
            let tx = c.transaction()?;
            let mut current = members.clone();
            copy_revisions(&tx, &mut current)?;
            if let Some(count) = initial.filter(|_| current == members) {
                mirror::complete(&tx, &members, count)?;
                tx.commit()?;
                return Ok(());
            }
            members = current;
            let saved = CopyView::saved(&tx)?;
            if mirror::match_files(&tx, &members, saved.as_ref())? {
                tx.commit()?;
                return Ok(());
            }
            // Roll back tentative pairs before comparing ambiguous files by
            // their folder names, tags and recording IDs.
        }
        let mut files = Vec::new();
        let mut rows = Vec::new();
        let mut songs = Vec::new();
        if members.iter().any(|m| m.device) && members.iter().any(|m| !m.device) {
            for member in &members {
                let client = member.source.as_deref().and_then(|id| self.core.source(id));
                let core = client.as_ref().map_or(&*self.core, |c| &*c.core);
                let c = core.db.lock();
                // Only the fields compared by OneItem and file_ending. Don't decode artwork,
                // ReplayGain, credits, genres or display strings for the entire library.
                let fields = db::items::COPY_FIELDS.join(", ");
                let mut st = c.prepare(&format!("SELECT rowid, id, {fields} FROM items WHERE server=sid() AND kind=2"))?;
                let mut indexed = st.query([])?;
                while let Some(r) = indexed.next()? {
                    let song = Song {
                        source: member.source.clone(), id: r.get(1)?, title: r.get::<_, Option<_>>(2)?.unwrap_or_default(),
                        artist: r.get::<_, Option<_>>(3)?.unwrap_or_default(), album: r.get::<_, Option<_>>(4)?.unwrap_or_default(),
                        duration: r.get::<_, Option<_>>(5)?.unwrap_or_default(), size: r.get::<_, Option<i64>>(6)?.unwrap_or_default() as u64,
                        suffix: r.get::<_, Option<_>>(7)?.unwrap_or_default(), path: r.get(8)?, music_brainz_id: r.get(9)?, ..Default::default()
                    };
                    if member.device {
                        rows.push(r.get::<_, i64>(0)?);
                        files.push(song);
                    } else {
                        songs.push(song);
                    }
                }
            }
        }
        let mut used = vec![false; files.len()];
        let now: HashMap<_, _> = copies(&files, &songs).map(|(song, at)| {
            used[at] = true;
            (song, files[at].key())
        }).collect();
        drop(songs);
        drop(files);
        let matched = now.len() as u32;
        let extra = rows.len() as u32 - matched;
        let mut selected: Vec<i64> = rows.into_iter().zip(used).filter_map(|(row, taken)| (taken == (matched <= extra)).then_some(row)).collect();
        selected.sort_unstable();
        let view = CopyView { members, matched, extra, by_file: None };
        self.keep_copies(now, view, selected)
    }

    fn keep_copies(&self, mut now: HashMap<ItemKey, ItemKey>, view: CopyView, selected: Vec<i64>) -> crate::Result<()> {
        // A sync in another session can change an index while the matcher runs.
        let mut members = self.core.copy_members();
        let mut c = self.core.db.lock();
        let tx = c.transaction()?;
        copy_revisions(&tx, &mut members)?;
        if members != view.members {
            return Ok(());
        }
        // Keep only new or changed pairs in memory. An unchanged pair needs no write.
        let mut gone = Vec::new();
        {
            let mut st = tx.prepare("SELECT song_source, song_id, file_source, file_id FROM copy_matches WHERE server=sid()")?;
            let mut rows = st.query([])?;
            while let Some(row) = rows.next()? {
                let song = ItemKey { source: source_of(row.get(0)?), id: row.get(1)? };
                let file_source: String = row.get(2)?;
                let file_id: String = row.get(3)?;
                match now.get(&song) {
                    None => gone.push(song),
                    Some(file) if stored(&file.source) == file_source && file.id == file_id => {
                        now.remove(&song);
                    }
                    _ => {}
                }
            }
        }
        let mut changed: Vec<_> = now.into_iter().collect();
        changed.sort_unstable_by(|(a, _), (b, _)| (&a.source, &a.id).cmp(&(&b.source, &b.id)));
        tx.execute("DELETE FROM copy_rows WHERE server=sid()", [])?;
        {
            let mut add = tx.prepare("INSERT INTO copy_rows(server,item) VALUES(sid(),?1)")?;
            for row in selected {
                add.execute([row])?;
            }
        }
        view.save(&tx)?;
        {
            let mut remove = tx.prepare("DELETE FROM copy_matches WHERE server=sid() AND song_source=?1 AND song_id=?2")?;
            for song in gone {
                remove.execute(params![stored(&song.source), song.id])?;
            }
            let mut save = tx.prepare("INSERT OR REPLACE INTO copy_matches(server, song_source, song_id, file_source, file_id) VALUES(sid(), ?1, ?2, ?3, ?4)")?;
            for (song, file) in changed {
                save.execute(params![stored(&song.source), song.id, stored(&file.source), file.id])?;
            }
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

/// Each server song's key and the position of its matching file. Of the songs and files that are one, a
/// pair counts where neither shares more of its path's end with another (B/A/01.flac is B/A/01.flac's,
/// not A/01.flac's); a song or file that could still be several is none's.
fn copies(files: &[Song], songs: &[Song]) -> impl Iterator<Item = (ItemKey, usize)> {
    let mut index = Candidates::default();
    for (at, file) in files.iter().enumerate() {
        index.add(file, at);
    }
    // Each song's files, with how much of their paths are one, and the most each file shares with any song.
    let mut most = vec![0usize; files.len()];
    let mut found: Vec<(&Song, Vec<(usize, usize)>)> = Vec::new();
    let mut candidates = Vec::new();
    for song in songs.iter().filter(|s| !s.is_provider()) {
        candidates.clear();
        candidates.extend(index.positions(song));
        candidates.sort_unstable();
        candidates.dedup();
        let same: Vec<(usize, usize)> = candidates.iter().copied().filter(|&at| files[at].same(song)).map(|at| (at, file_ending(&files[at], song))).collect();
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
    pairs.into_iter().filter(move |(_, at)| taken[*at] == 1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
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
        let mut found: Vec<(String, String)> = copies(files, songs).map(|(s, at)| (s.id, files[at].id.clone())).collect();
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
        let wire = Arc::new(Fake::default());
        wire.fail(FailureKind::Connect);
        with_server(dir, music, songs, wire)
    }

    fn with_server(dir: &TempDir, music: &std::path::Path, songs: &[Song], wire: Arc<Fake>) -> Arc<Client> {
        with_files(dir, music, songs, wire, Arc::new(nori_local::Disk::folders()))
    }

    fn with_files(dir: &TempDir, music: &std::path::Path, songs: &[Song], wire: Arc<Fake>, files: Arc<dyn nori_local::Files>) -> Arc<Client> {
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(files);
        let core = crate::Core::new(db.clone(), "g".into(), Arc::default()).unwrap();
        core.use_kinds(kinds);
        core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["nd".into(), "local".into()], ..Default::default() }).unwrap();
        let nd = SavedServer { id: "nd".into(), url: "http://nd".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let server = core.clone().open_source(db.clone(), nd, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        db::index(&mut server.core.db.lock(), &[], &[], songs).unwrap();
        let local = SavedServer { id: "local".into(), kind: ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
        core.clone().open_source(db, local, wire.clone(), crate::covers::CoverNet::new()).unwrap();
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

    #[test]
    fn a_virtual_copy_plays_only_while_its_folder_has_the_file() {
        use nori_local::{Files, FoundFile, MediaSource, MusicPlace};

        struct Folder(parking_lot::Mutex<Option<&'static str>>);

        impl Files for Folder {
            fn place(&self) -> MusicPlace { MusicPlace::Device }

            fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
                panic!("looking up a copy must not scan the folder")
            }

            fn is_file(&self, path: &str) -> bool {
                *self.0.lock() == Some(path)
            }

            fn open(&self, _: &str) -> std::io::Result<Box<dyn MediaSource>> {
                panic!("looking up a copy must not open it")
            }
        }

        let dir = TempDir::new("copy-virtual");
        let path = "Music/Ann/First/01.flac";
        let folder = Arc::new(Folder(Default::default()));
        let wire = Arc::new(Fake::default());
        let g = with_files(&dir, &dir, &[indexed("s1", "Opening", "Ann/First/01.flac", 100)], wire.clone(), folder.clone());
        let local = g.core.source("local").unwrap();
        db::index(&mut local.core.db.lock(), &[], &[], &[indexed("f1", "Opening", path, 100)]).unwrap();
        g.refresh_copies().unwrap();
        let server = ItemKey { source: Some("nd".into()), id: "s1".into() };
        assert_eq!(played_from(&g, &server), None, "folder not granted yet");
        *folder.0.lock() = Some(path);
        assert_eq!(played_from(&g, &server).as_deref(), Some(path));
        assert!(g.can_stream_copy(&server));
        assert!(!g.can_stream_copy(&ItemKey { source: Some("local".into()), id: "f1".into() }));
        *folder.0.lock() = None;
        assert_eq!(played_from(&g, &server), None, "removed since the last scan");
        assert!(wire.asked().is_empty());
    }

    fn playback_group(dir: &TempDir, music: &std::path::Path, playback_only: Vec<String>) -> Arc<Client> {
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let core = crate::Core::new(db.clone(), "g".into(), Arc::default()).unwrap();
        let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["service".into(), "nd".into(), "local".into()], playback_only, ..Default::default() };
        let service = SavedServer { id: "service".into(), kind: ServerKind::Plugin { id: "fake".into() }, ..Default::default() };
        let nd = SavedServer { id: "nd".into(), url: "http://nd".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let local = SavedServer { id: "local".into(), kind: ServerKind::Local, folders: vec![music.to_string_lossy().into()], ..Default::default() };
        core.session.settings.open(&db).unwrap();
        core.session.settings.change(|p| crate::settings::StoredPrefs { servers: vec![group.clone(), service, nd.clone(), local.clone()], active_server_id: "g".into(), ..p.clone() }).unwrap();
        core.configure_profile(group).unwrap();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        core.use_kinds(kinds);
        let wire = Arc::new(Fake::default());
        wire.fail(FailureKind::Connect);
        core.source_added("service".into(), crate::providers::fake::source(db.clone(), "service")).unwrap();
        for source in [nd, local] {
            core.clone().open_source(db.clone(), source, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        }
        Client::new(core, wire, crate::covers::CoverNet::new())
    }

    #[test]
    fn playback_only_files_are_scanned_but_never_browsed_or_queued() {
        let dir = TempDir::new("playback-only");
        let music = dir.join("music");
        let tags = ["TITLE=Opening", "ARTIST=Ann", "ALBUM=First"];
        put(&music, "Song.flac", &tags);
        put(&music, "Secret.flac", &["TITLE=Secret", "ARTIST=Ann", "ALBUM=First"]);
        let g = playback_group(&dir, &music, vec!["nd".into(), "local".into()]);
        assert_eq!(g.core.others().len(), 1);
        assert!(!g.library_home(), "a playback source cannot take over the service feed");
        let song = Song { source: Some("service".into()), ..indexed("ext-1", "Opening", "", 0) };
        let id = song.key();
        g.core.session.register(vec![song.clone()]);
        g.core.session.set(vec![id.clone()], Some(0), false, None);
        assert!(g.playback_copy(&id).is_none());
        block(g.sync_library()).unwrap();
        assert!(g.core.members_found("Secret".into(), 10).unwrap().songs.is_empty());
        let server = g.core.source("nd").unwrap();
        db::index(&mut server.core.db.lock(), &[], &[], &[indexed("owned", "Opening", "Opening.flac", 120)]).unwrap();
        let copy = g.playback_copy(&id).expect("a single exact match");
        assert_eq!(copy.source.as_deref(), Some("local"));
        assert!(g.file_of(&copy).is_some());
        assert_eq!(g.core.session.song(&id).unwrap().key(), id);
        use nori_model::ExplicitStatus::{Clean, Explicit};
        let explicit = Song { explicit_status: Explicit, ..song.clone() };
        g.core.session.register(vec![explicit.clone()]);
        assert_eq!(g.playback_copy(&id), Some(copy), "an unmarked local file has no known advisory conflict");
        let known = Song { music_brainz_id: Some("recording".into()), ..explicit };
        let other = Song { explicit_status: Clean, ..known.clone() };
        assert!(!recordings::compatible(&known, &other));
        assert!(!recordings::compatible(&other, &known));
        g.core.session.register(vec![song.clone()]);
        let different = Song { id: "another".into(), album: "Live".into(), ..song };
        g.core.session.register(vec![different.clone()]);
        assert!(g.playback_copy(&different.key()).is_none());
        g.core.session.settings.change(|p| crate::settings::StoredPrefs { offline_mode: true, ..p.clone() }).unwrap();
        put(&music, "Duplicate.flac", &tags);
        block(g.sync_library()).unwrap();
        assert!(g.playback_copy(&id).is_none(), "ambiguous copies");
        std::fs::remove_file(music.join("Duplicate.flac")).unwrap();
        block(g.sync_library()).unwrap();
        assert!(g.playback_copy(&id).is_some());
        std::fs::remove_file(music.join("Song.flac")).unwrap();
        assert!(g.playback_copy(&id).is_none(), "a file can disappear between scans");
        g.core.session.settings.change(|p| crate::settings::StoredPrefs { offline_mode: false, ..p.clone() }).unwrap();
        let owned = g.playback_copy(&id).expect("a matching server recording when back online");
        assert_eq!(owned, ItemKey { source: Some("nd".into()), id: "owned".into() });
        assert!(g.resolve(owned, false, crate::transport::Network::Unmetered).unwrap().url.starts_with("http://nd/"));
    }

    #[test]
    fn an_unplugged_library_can_play_its_song_from_a_playback_only_server() {
        let dir = TempDir::new("playback-unplugged");
        let music = dir.join("music");
        put(&music, "Song.flac", &["TITLE=Opening", "ARTIST=Ann", "ALBUM=First"]);
        let g = playback_group(&dir, &music, vec!["nd".into()]);
        block(g.sync_automatic(true)).unwrap();
        let server = g.core.source("nd").unwrap();
        db::index(&mut server.core.db.lock(), &[], &[], &[indexed("owned", "Opening", "Opening.flac", 120)]).unwrap();
        let song = g.core.members_found("Opening".into(), 10).unwrap().songs.pop().unwrap();
        let id = song.key();
        assert_eq!(id.source.as_deref(), Some("local"));
        g.core.session.register(vec![song]);
        g.core.session.set(vec![id.clone()], Some(0), false, None);
        assert!(g.playback_source(&id).is_none(), "the selected file wins while present");

        std::fs::rename(&music, dir.join("away")).unwrap();
        assert!(matches!(block(g.sync_automatic(true)), Err(crate::transport::NetError::LocalScan { .. })));
        assert!(!g.source_file(&id).unwrap().available(), "the failed scan kept the path");
        assert_eq!(g.playback_copy(&id), Some(ItemKey { source: Some("nd".into()), id: "owned".into() }));
        g.core.session.playlist(|p| assert_eq!(p.ids(), std::slice::from_ref(&id)));

        g.recording_opened(&id, true);
        assert!(!g.original_available(id.clone()));
        assert_eq!(g.play_original(id.clone()), None, "a stale menu cannot disable the only playable copy");
        assert!(g.playback_copy(&id).is_some());

        std::fs::rename(dir.join("away"), &music).unwrap();
        assert!(g.original_available(id.clone()));
        assert!(g.playback_source(&id).is_none(), "the file is back even before the next scan");
        assert_eq!(g.play_original(id), Some(0));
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
        let ahead: Vec<String> = g.precache_now().into_iter().map(|f| f.id.id).collect();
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

    #[test]
    fn a_local_play_in_a_group_scrobbles_only_its_matched_server_song() {
        use crate::scrobble::TrackChange;

        let dir = TempDir::new("copy-scrobble");
        let music = dir.join("music");
        let size = put(&music, "Ann/First/01.flac", &["TITLE=Opening", "ARTIST=Ann", "ALBUM=First"]);
        put(&music, "Ann/Extra.flac", &["TITLE=Extra", "ARTIST=Ann", "ALBUM=Other"]);
        let wire = Arc::new(Fake::default());
        let g = with_server(&dir, &music, &[indexed("s1", "Opening", "Ann/First/01.flac", size)], wire.clone());
        block(g.sync_automatic(true)).unwrap();
        let server = g.core.members_found("Opening".into(), 10).unwrap().songs.remove(0);
        assert_eq!(server.source.as_deref(), Some("nd"));
        assert!(played_from(&g, &server.key()).is_some());
        let local = g.core.source("local").unwrap();
        let file = |title: &str| {
            let mut s = local.core.local_search(title.into(), 10).unwrap().songs.remove(0);
            s.source = Some("local".into());
            s
        };
        let matched = file("Opening");
        let extra = file("Extra");
        let session = &g.core.session;
        session.register(vec![server.clone(), matched.clone(), extra.clone()]);
        let play = |s: &Song| {
            block(g.scrobble(session.scrobble_track(Some(s.key()), TrackChange::Moved, true, 0, 1_000, 0)));
            block(g.scrobble(session.scrobble_track(None, TrackChange::Ended, false, 60_000, 61_000, 0)));
        };
        wire.route("/rest/scrobble?", crate::client::tests::OK);
        let sent = || wire.asked().into_iter().filter(|url| url.contains("/rest/scrobble?")).collect::<Vec<_>>();
        play(&server);
        assert_eq!(sent().len(), 2);
        play(&matched);
        play(&extra);
        let calls = sent();
        assert_eq!(calls.len(), 4);
        for pair in calls.as_chunks::<2>().0 {
            assert!(pair[0].ends_with("&id=s1&submission=false"));
            assert!(pair[1].ends_with("&id=s1&submission=true&time=1000"));
        }
        wire.unroute("/rest/scrobble?");
        wire.fail(FailureKind::Connect);
        wire.fail(FailureKind::Connect);
        play(&matched);
        assert_eq!(g.core.source("nd").unwrap().core.pending_list().unwrap().len(), 1);
        assert!(local.core.pending_list().unwrap().is_empty());
        assert!(g.core.pending_list().unwrap().is_empty());

        let settings = &session.settings;
        settings.open("").unwrap();
        let group = SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["local".into(), "nd".into()], ..Default::default() };
        for disabled in ["nd", "local"] {
            let local = SavedServer { id: "local".into(), kind: ServerKind::Local, scrobble_off: disabled == "local", ..Default::default() };
            let nd = SavedServer { id: "nd".into(), scrobble_off: disabled == "nd", ..Default::default() };
            settings.put(crate::settings::StoredPrefs { servers: vec![group.clone(), local, nd], active_server_id: "g".into(), ..Default::default() });
            let before = sent().len();
            play(&matched);
            assert_eq!(sent().len(), before);
            assert_eq!(g.core.source("nd").unwrap().core.pending_list().unwrap().len(), 1);
        }

        // Reconnecting after playback ends replays the one counted listen
        // using the server ID, even across repeated connectivity events.
        let local = SavedServer { id: "local".into(), kind: ServerKind::Local, ..Default::default() };
        let nd = SavedServer { id: "nd".into(), ..Default::default() };
        settings.put(crate::settings::StoredPrefs { servers: vec![group, local, nd], active_server_id: "g".into(), ..Default::default() });
        wire.route("/rest/scrobble?", crate::client::tests::OK);
        let before = sent().len();
        block(g.flush_pending()).unwrap();
        block(g.flush_pending()).unwrap();
        assert_eq!(sent().len(), before + 1);
        assert!(sent().last().unwrap().ends_with("&id=s1&submission=true&time=1000"));
        assert!(g.core.source("nd").unwrap().core.pending_list().unwrap().is_empty());

        // The file and its server copy replace each other on one player. Only
        // leaving for an unmatched file should clear that server's presence.
        g.core.source("nd").unwrap().core.heard_from_server(crate::ServerInfo {
            server_type: "navidrome".into(), server_version: "0.64.2".into(), open_subsonic: true, ..Default::default()
        });
        wire.route("/rest/reportPlayback?", crate::client::tests::OK);
        let before = sent().len();
        for (i, song) in [&matched, &server, &matched, &extra].into_iter().enumerate() {
            let t = i as i64 * 60_000;
            let send = session.scrobble_track(Some(song.key()), TrackChange::Moved, true, t, 1000 + t, 0);
            block(g.scrobble_at(send, crate::scrobblers::PlaybackPosition { order: i as u64 + 1, ms: 0, pace: 1.0, playing: true }));
        }
        let reports = wire.asked().into_iter().filter(|url| url.contains("/rest/reportPlayback?")).collect::<Vec<_>>();
        assert_eq!(reports.len(), 4, "{reports:?}");
        assert!(reports[..3].iter().all(|url| url.contains("mediaId=s1&state=playing")));
        assert!(reports[3].contains("mediaId=s1&state=stopped"));
        assert_eq!(sent().len(), before + 3);
    }

    #[test]
    fn only_confirmed_copies_leave_the_groups_song_lists() {
        let dir = TempDir::new("copy-rows");
        let g = group(&dir, &dir.join("music"), &[]);
        let nd = g.core.source("nd").unwrap();
        let local = g.core.source("local").unwrap();
        let song = |id: &str, title: &str| Song {
            year: 2001, genre: Some("Jazz".into()), ..indexed(id, title, &format!("{title}.flac"), 123)
        };
        let files = [song("l1", "A"), song("l2", "B"), song("l3", "C")];
        db::index(&mut local.core.db.lock(), &[], &[], &files).unwrap();
        let visible = |g: &Client| {
            let page = g.core.songs_page("TITLE".into(), false, false, 0, 0, 0).unwrap();
            assert_eq!(page.songs.len(), 3);
            assert_eq!(g.core.index_size().unwrap().songs, 3);
            assert_eq!(g.core.smart_count("{}".into()).unwrap(), 3);
            assert_eq!(g.core.browse_decades().unwrap()[0].song_count, 3);
            assert_eq!(g.core.genre_tiles(10).unwrap()[0].song_count, 3);
            let filter = crate::browse::LibraryFilter { genre: Some("Jazz".into()), ..Default::default() };
            assert_eq!(g.core.songs_filtered("TITLE".into(), false, false, filter, 0).unwrap().songs, page.songs);
            for scope in [crate::browse::genre_scope("Jazz".into()), crate::browse::decade_scope(2000)] {
                assert_eq!(g.core.scope_summary(scope.clone()).unwrap().unwrap().songs, 3);
                assert_eq!(g.core.library_facets_in(false, scope.clone()).unwrap().years, [2001]);
                assert_eq!(g.core.artists_in(scope).unwrap().len(), 0, "no artists indexed");
            }
            page.songs.into_iter().map(|s| s.id).collect::<Vec<_>>()
        };
        for (i, title) in ["A", "B", "C"].into_iter().enumerate() {
            db::index(&mut nd.core.db.lock(), &[], &[], &[song(&format!("s{}", i+1), title)]).unwrap();
            g.refresh_copies().unwrap();
            assert_eq!(visible(&g), [["s1", "l2", "l3"], ["s1", "s2", "l3"], ["s1", "s2", "s3"]][i]);
        }
        let reopened = group(&dir, &dir.join("music"), &[]);
        assert_eq!(visible(&reopened), ["s1", "s2", "s3"]);
        assert_eq!(local.core.index_size().unwrap().songs, 3);
        let rated = Song { user_rating: 4, ..files[0].clone() };
        db::index(&mut local.core.db.lock(), &[], &[], &[rated]).unwrap();
        assert!(reopened.core.copy_view().is_some(), "a rating cannot change which recording this is");
        // Same number of rows, but a different recording on disk.
        db::index(&mut local.core.db.lock(), &[], &[], &[song("l1", "D")]).unwrap();
        assert!(reopened.core.copy_view().is_none());
        assert!(reopened.copy_of(&ItemKey { source: Some("nd".into()), id: "s1".into() }).is_none());
        assert!(reopened.server_of_file("local", "l1").is_none());
        reopened.refresh_copies().unwrap();
        assert_eq!(reopened.core.index_size().unwrap().songs, 4);
        assert!(reopened.copy_of(&ItemKey { source: Some("nd".into()), id: "s1".into() }).is_none());
        db::prune(&mut nd.core.db.lock(), &HashSet::new()).unwrap();
        reopened.refresh_copies().unwrap();
        assert_eq!(visible(&reopened), ["l2", "l3", "l1"]);
    }

    #[test]
    fn mirrors_extend_from_either_side_and_reconsider_ties() {
        let dir = TempDir::new("copy-extend");
        let g = group(&dir, &dir.join("music"), &[]);
        let nd = g.core.source("nd").unwrap();
        let local = g.core.source("local").unwrap();
        let add = |client: &Client, songs: &[Song]| {
            db::index(&mut client.core.db.lock(), &[], &[], songs).unwrap();
        };
        let server = |id: &str| ItemKey { source: Some("nd".into()), id: id.into() };
        let file = |id: &str| ItemKey { source: Some("local".into()), id: id.into() };
        let first = Song { music_brainz_id: Some(" ABC ".into()), ..indexed("s1", "First", "A/01.flac", 100) };
        let copy = Song { music_brainz_id: Some("abc".into()), suffix: "FLAC".into(), ..indexed("f1", "One", r"C:\Music\A\01.flac", 100) };
        add(&nd, &[first, indexed("s2", "Second", "B/02.flac", 200)]);
        add(&local, &[copy, indexed("f2", "Two", "/mnt/B/02.flac", 200)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.core.copy_view().unwrap().by_file, Some(2));
        assert_eq!(g.copy_of(&server("s1")), Some(file("f1")));

        // A local addition, then the server catching up, must not rewrite earlier pairs.
        g.core.db.lock().execute_batch("CREATE TEMP TRIGGER old_pairs BEFORE INSERT ON copy_matches
            BEGIN SELECT RAISE(ABORT, 'materialized a verified pair'); END").unwrap();
        add(&local, &[indexed("f3", "Three", "03.flac", 300)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.core.copy_view().unwrap().extra, 1);
        assert_eq!(g.core.songs_read("title", false, false, 0, 0, 0, 5).unwrap().0.len(), 3);
        add(&nd, &[indexed("s3", "Third", "03.flac", 300)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.core.copy_view().unwrap().extra, 0);
        assert_eq!(g.server_of_file("local", "f3"), Some(server("s3")));
        add(&nd, &[indexed("s4", "Fourth", "04.flac", 400)]);
        add(&local, &[indexed("f4", "Four", "/disk/04.flac", 400)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.copy_of(&server("s4")), Some(file("f4")));
        assert_eq!(g.core.index_size().unwrap().songs, 4);
        add(&nd, &[indexed("s5", "Fifth", "05.flac", 500)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.core.copy_view().unwrap().by_file, Some(5));
        assert_eq!(g.copy_of(&server("s5")), None);
        add(&local, &[indexed("f5", "Five", "/disk/05.flac", 500)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.server_of_file("local", "f5"), Some(server("s5")));
        g.core.db.lock().execute_batch("DROP TRIGGER old_pairs").unwrap();

        // Same name, same size and same path score makes both local copies ambiguous.
        add(&local, &[indexed("other", "Other", "/backup/04.flac", 400)]);
        g.refresh_copies().unwrap();
        assert_eq!(g.copy_of(&server("s4")), None);
        assert_eq!(g.core.index_size().unwrap().songs, 7);
        // Disagreeing recording IDs override matching filenames and sizes.
        add(&local, &[Song { music_brainz_id: Some("DEF".into()), ..indexed("f1", "First", "A/01.flac", 100) }]);
        g.refresh_copies().unwrap();
        assert_eq!(g.copy_of(&server("s1")), None);
    }

    #[test]
    fn two_server_songs_cannot_claim_one_file_during_a_refresh() {
        let dir = TempDir::new("copy-shared");
        let g = group(&dir, &dir.join("music"), &[]);
        let nd = g.core.source("nd").unwrap();
        let local = g.core.source("local").unwrap();
        let one = indexed("s1", "One", "01.flac", 10);
        let two = indexed("s2", "Two", "01.flac", 10);
        db::index(&mut local.core.db.lock(), &[], &[], &[indexed("local", "File", "01.flac", 10), indexed("unrelated", "Other", "02.flac", 20)]).unwrap();
        db::index(&mut nd.core.db.lock(), &[], &[], &[one, two]).unwrap();
        g.refresh_copies().unwrap();
        assert_eq!(g.core.index_size().unwrap().songs, 4);
        assert!(g.server_of_file("local", "local").is_none());
    }

    #[test]
    fn a_local_rescan_does_not_walk_an_unchanged_server() {
        let dir = TempDir::new("copy-scan");
        let music = dir.join("music");
        put(&music, "Ann/First/01.flac", &["TITLE=Opening", "ARTIST=Ann", "ALBUM=First"]);
        let wire = Arc::new(Fake::default());
        let g = with_server(&dir, &music, &[], wire.clone());
        wire.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[]}}}"#);
        wire.route("getScanStatus", r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":1}}}"#);
        wire.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al","name":"First"}]}}}"#);
        wire.route("search3", r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"s","title":"Opening","artist":"Ann","album":"First","duration":1}]}}}"#);
        let pages = || wire.asked().iter().filter(|url| url.contains("search3")).count();
        let scan = || block(g.sync_automatic(false)).unwrap();
        *wire.offline.lock() = true;
        assert_eq!(scan().songs, 1, "an offline device still scans local files");
        assert!(wire.asked().is_empty(), "the OS reported no network");
        *wire.offline.lock() = false;
        assert_eq!(scan().songs, 1);
        let initial = pages();
        assert!(initial > 0);
        let writes = g.core.db.lock().total_changes();
        assert_eq!(scan().songs, 1);
        assert_eq!(pages(), initial);
        assert_eq!(g.core.db.lock().total_changes(), writes);
        let calls = wire.asked().len();
        put(&music, "extra.flac", &["TITLE=Extra"]);
        assert_eq!(block(g.sync_automatic(true)).unwrap().songs, 2);
        assert_eq!(wire.asked().len(), calls);
        block(g.sync_library()).unwrap();
        assert!(pages() > initial, "a manual refresh still walks the server");
    }

    fn import_time(others: &[(String, Arc<Client>)]) -> std::time::Duration {
        others.iter().map(|(_, client)| client.core.import_files.lock().as_ref().unwrap().elapsed).sum()
    }

    #[test]
    fn old_server_index_and_new_scan_can_match_before_the_next_server_sync() {
        let dir = TempDir::new("copy-legacy-import");
        let g = group(&dir, &dir.join("music"), &[]);
        let nd = g.core.source("nd").unwrap();
        let local = g.core.source("local").unwrap();
        let songs = [indexed("s1", "First", "A/01.flac", 100), indexed("s2", "Second", "B/02.flac", 100)];
        let rows = db::index(&mut nd.core.db.lock(), &[], &[], &songs).unwrap();
        db::kv_delete(&nd.core.db.lock(), db::SONG_REVISION).unwrap();
        let others = g.core.others();
        let _capture = capture(&others).unwrap();
        let files = [indexed("f2", "Two", "/mnt/B/02.flac", 100), indexed("f1", "One", "/mnt/A/01.flac", 100)];
        local.core.index_page(&mut local.core.db.lock(), &[], &[], &files).unwrap();
        g.refresh_copies().unwrap();
        assert_eq!(g.core.copy_view().unwrap().by_file, Some(2));
        assert_eq!(g.server_of_file("local", "f1").unwrap().id, "s1");
        // The first complete server sync backfills the counts and rotates
        // the revision. Rechecking must leave the same two songs visible.
        db::prune(&mut nd.core.db.lock(), &rows.into_iter().collect()).unwrap();
        assert!(g.core.copy_view().is_none());
        g.refresh_copies().unwrap();
        assert_eq!(g.core.index_size().unwrap().songs, 2);
        assert_eq!(g.server_of_file("local", "f2").unwrap().id, "s2");
    }

    #[test]
    fn upgrading_offline_mirrors_preserves_only_current_matches() {
        let dir = TempDir::new("copy-upgrade");
        let path = dir.join("nori.db").to_string_lossy().into_owned();
        let music = dir.join("music");
        let id = ItemKey { source: Some("nd".into()), id: "s".into() };
        let row = {
            let g = group(&dir, &music, &[indexed("s", "Song", "01.flac", 100)]);
            let local = g.core.source("local").unwrap();
            let row = db::index(&mut local.core.db.lock(), &[], &[], &[indexed("f", "File", "01.flac", 100)]).unwrap()[0];
            // The server revision predates totals. Its row is still part of the index.
            let server = r#"{"generation":"FF1234567890ABCDEF1234567890ABCD","previous":null,"first":1,"last":1}"#;
            let file = serde_json::json!({"generation":"0123456789ABCDEF0123456789ABCDEF", "previous":null,
                "first":row, "last":row, "totals":{"start":row, "count":1}}).to_string();
            db::kv_put(&g.core.source("nd").unwrap().core.db.lock(), db::SONG_REVISION, server).unwrap();
            db::kv_put(&local.core.db.lock(), db::SONG_REVISION, &file).unwrap();
            let view = serde_json::json!({"members":[
                {"device":false,"source":"nd","revision":server},
                {"device":true,"source":"local","revision":file}],
                "matched":1,"extra":0,"by_file":1}).to_string();
            let c = g.core.db.lock();
            db::kv_put(&c, COPY_VIEW, &view).unwrap();
            c.execute("INSERT INTO kv VALUES('stale',?1,?2)", params![COPY_VIEW, view.replace("FF12", "0012")]).unwrap();
            c.execute_batch("PRAGMA user_version=0").unwrap();
            row
        };

        let g = group(&dir, &music, &[]);
        let view = g.core.copy_view().unwrap();
        assert_eq!(view.members[0].revision.unwrap().bounds(), None);
        assert_eq!(view.members[1].revision.unwrap().bounds(), Some((1, row, row)));
        assert_eq!(g.core.index_size().unwrap().songs, 1);
        assert_eq!(g.copy_of(&id).unwrap().id, "f");
        let stale = db::open(&path, "stale").unwrap();
        assert!(CopyView::saved(&stale).unwrap().is_some());
        assert!(CopyView::with_current(&stale, &mut g.core.copy_members(), |v| v.is_none()).unwrap());

        // A rescan can commit during lookup. The next lookup must see the edit.
        let mut writer = db::open(&path, "local").unwrap();
        let pair = g.core.with_copy_view(|c, view| {
            db::index(&mut writer, &[], &[], &[indexed("f", "Different", "02.flac", 200)]).unwrap();
            mirror::lookup(c, &view?, "nd", "s", false)
        });
        assert_eq!(pair.unwrap().id, "f");
        assert!(g.copy_of(&id).is_none());
        assert_eq!(g.core.index_size().unwrap().songs, 2);
        db::kv_put(&writer, db::SONG_REVISION, &[0xc1u8][..]).unwrap();
        assert_eq!(g.core.smart_count("{}".into()).unwrap(), 2);
        assert_eq!(g.core.index_size().unwrap().songs, 2);
        db::prune(&mut writer, &HashSet::from([row])).unwrap();
        g.refresh_copies().unwrap();
        assert!(g.copy_of(&id).is_none());
    }

    #[test]
    fn changing_a_recording_after_import_cannot_hide_a_file() {
        let dir = TempDir::new("copy-changed-import");
        let g = group(&dir, &dir.join("music"), &[]);
        let others = g.core.others();
        let _capture = capture(&others).unwrap();
        let nd = g.core.source("nd").unwrap();
        let local = g.core.source("local").unwrap();
        let page = |client: &Client, songs: &[Song]| {
            client.core.index_page(&mut client.core.db.lock(), &[], &[], songs).unwrap();
        };
        let first = Song { music_brainz_id: Some("abc".into()), ..indexed("s1", "First", "A/01.flac", 100) };
        let copy = Song { music_brainz_id: Some(" ABC ".into()), suffix: "FLAC".into(), ..indexed("f1", "One", r"C:\Music\A\01.flac", 100) };
        page(&nd, &[first]);
        page(&nd, &[indexed("s2", "Second", "B/02.flac", 100)]);
        page(&local, &[indexed("f2", "Two", "/mnt/B/02.flac", 100), copy.clone()]);
        assert!(others.iter().all(|(_, c)| c.core.import_files.lock().is_some()));
        // A separate writer changed a recording after the page was captured.
        let mut writer = db::open(&dir.join("nori.db").to_string_lossy(), "local").unwrap();
        db::index(&mut writer, &[], &[], &[Song { music_brainz_id: Some("different".into()), ..copy }]).unwrap();
        g.refresh_copies().unwrap();
        assert_eq!(g.core.index_size().unwrap().songs, 3);
        assert!(g.server_of_file("local", "f1").is_none());
        assert_eq!(g.server_of_file("local", "f2").unwrap().id, "s2");
        assert!(others.iter().all(|(_, c)| c.core.import_files.lock().is_none()));
    }

    #[test]
    #[ignore]
    fn large_group_shuffled() {
        let dir = TempDir::new("group-perf-shuffled");
        let g = group(&dir, &dir.join("music"), &[]);
        let others = g.core.others();
        let _capture = capture(&others).unwrap();
        for (side, source) in ["nd", "local"].into_iter().enumerate() {
            let client = g.core.source(source).unwrap();
            let mut c = client.core.db.lock();
            // Subsonic pages its results. Local scans index the complete folder at once.
            let page = if side == 0 { 500 } else { 90_000 };
            for batch in 0..90_000 / page {
                let songs: Vec<_> = (batch * page..(batch + 1) * page).map(|pos| {
                    let i = (pos * if side == 0 { 7919 } else { 997 }) % 90_000;
                    let root = if side == 0 { "Music" } else { "/storage/music" };
                    indexed(&format!("{source}-{i}"), &format!("Track {i}"), &format!("{root}/A/{i}.flac"), 100_000 + i / 2)
                }).collect();
                client.core.index_page(&mut c, &[], &[], &songs).unwrap();
            }
        }
        eprintln!("shuffled, build keys for both: {:?}", import_time(&others));
        for label in ["fresh", "already indexed"] {
            db::kv_delete(&g.core.db.lock(), COPY_VIEW).unwrap();
            let started = std::time::Instant::now();
            g.refresh_copies().unwrap();
            eprintln!("shuffled, {label}: {:?}", started.elapsed());
            assert_eq!(g.core.copy_view().unwrap().by_file, Some(90_000));
        }
    }

    /// Reproduce the large mirror case on disk. Keep timings out of CI assertions.
    /// cargo test -p nori-core --lib --no-default-features large_group_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn large_group_cost() {
        fn measure(what: &str, n: usize, run: impl Fn()) {
            let mut times = Vec::new();
            for _ in 0..n {
                let start = std::time::Instant::now();
                run();
                times.push(start.elapsed());
            }
            times.sort();
            eprintln!("{what}: {:?}", times[n / 2]);
        }

        let dir = TempDir::new("group-perf");
        let g = group(&dir, &dir.join("music"), &[]);
        let others = g.core.others();
        let _capture = capture(&others).unwrap();
        let started = std::time::Instant::now();
        for source in ["nd", "local"] {
            let client = g.core.source(source).unwrap();
            let mut c = client.core.db.lock();
            for batch in 0..180 {
                // Permute title order independently of insertion order.
                let songs: Vec<_> = (batch * 500..(batch + 1) * 500).map(|i| {
                    let k = (i * 7919) % 90_000;
                    let mut song = indexed(&format!("{source}-{i}"), &format!("Track {k}"), &format!("A/B/{k}.flac"), 100_000 + i);
                    song.year = 1980 + (i % 40) as u32;
                    song
                }).collect();
                client.core.index_page(&mut c, &[], &[], &songs).unwrap();
            }
        }
        eprintln!("index both: {:?}, including keys: {:?}", started.elapsed(), import_time(&others));
        let page = |off| assert_eq!(g.core.songs_read("title", false, false, 0, 0, off, 200).unwrap().0.len(), 200);
        measure("two indexes, deep page", 5, || page(80_000));
        measure("first match", 1, || g.match_copies_again());
        assert_eq!(g.core.copy_view().unwrap().matched, 90_000);
        assert_eq!(g.core.db.lock().query_row("SELECT count(*) FROM copy_matches", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        db::kv_delete(&g.core.db.lock(), COPY_VIEW).unwrap();
        measure("already indexed, first match", 1, || g.match_copies_again());
        assert_eq!(g.core.copy_view().unwrap().matched, 90_000);
        let id = ItemKey { source: Some("nd".into()), id: "nd-45000".into() };
        measure("resolve one pair", 21, || assert_eq!(g.copy_of(&id).unwrap().id, "local-45000"));
        measure("unchanged match", 3, || g.match_copies_again());
        measure("cold first page", 1, || page(0));
        measure("first page", 7, || page(0));
        measure("deep page", 7, || page(80_000));
        measure("group count after matching", 7, || assert_eq!(g.core.index_size().unwrap().songs, 90_000));

        // Populated Recent lists are measured by browse::tests::large_nonempty_recent.
        // Empty favorites can skip all listening history.
        g.core.db.lock().execute("INSERT INTO song_stats(server, song_id, plays, last_played_ms)
            SELECT server, id, 1, rowid FROM items WHERE server='nd' AND rowid % 100=0", []).unwrap();
        measure("recent library, empty favorites", 5, || {
            g.core.favorite_albums_in_order(Vec::new(), crate::browse::AlbumSort::Recent, false).unwrap();
        });

        let extra = indexed("extra", "Bonus", "Bonus.flac", 500);
        db::index(&mut g.core.source("local").unwrap().core.db.lock(), &[], &[], &[extra]).unwrap();
        measure("one new file", 1, || g.match_copies_again());
        assert_eq!(g.core.index_size().unwrap().songs, 90_001);
        measure("partial mirror, first page", 7, || page(0));
        measure("partial mirror, deep page", 7, || page(80_000));
        db::index(&mut g.core.source("nd").unwrap().core.db.lock(), &[], &[], &[indexed("new", "Bonus", "Bonus.flac", 500)]).unwrap();
        measure("server catches up", 1, || g.match_copies_again());
        assert_eq!(g.core.index_size().unwrap().songs, 90_001);
        assert_eq!(g.core.copy_view().unwrap().extra, 0);

        db::index(&mut g.core.source("nd").unwrap().core.db.lock(), &[], &[], &[indexed("lead", "Lead", "Lead.flac", 501)]).unwrap();
        measure("one new server song", 1, || g.match_copies_again());
        db::index(&mut g.core.source("local").unwrap().core.db.lock(), &[], &[], &[indexed("follow", "Lead", "Lead.flac", 501)]).unwrap();
        measure("local catches up", 1, || g.match_copies_again());
        assert_eq!(g.core.copy_view().unwrap().matched, 90_002);

        // Gonic and a synced folder can use different roots. Keep the same
        // track names, but force a fresh match against absolute local paths.
        {
            let c = g.core.db.lock();
            c.execute("UPDATE items SET path='/storage/emulated/0/Music/' || path WHERE server='local' AND kind=2", []).unwrap();
            c.execute("DELETE FROM copy_matches WHERE server=sid()", []).unwrap();
            db::kv_delete(&c, COPY_VIEW).unwrap();
        }
        measure("first match, different roots", 1, || g.match_copies_again());
        assert_eq!(g.core.copy_view().unwrap().matched, 90_002);

        // Upgrading an existing library must not require a new sync.
        for (_, member) in &others {
            db::kv_delete(&member.core.db.lock(), db::SONG_REVISION).unwrap();
        }
        db::kv_delete(&g.core.db.lock(), COPY_VIEW).unwrap();
        measure("legacy indexes without song revisions", 1, || g.match_copies_again());
        assert_eq!(g.core.copy_view().unwrap().matched, 90_002);
        assert_eq!(g.core.index_size().unwrap().songs, 90_002);
    }
}
