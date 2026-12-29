//! A local profile's pages, read from the offline index its sync fills: what a Subsonic server answers
//! from its own database, answered here the same way. Folders are the folders the files are in.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Params};

use super::playlists::{self, List};
use crate::browse::AlbumSort;
use crate::cache_policy::{Page, Read};
use crate::client::Starrable;
use crate::db::items::{self, ALBUM, ARTIST, SONG};
use crate::db::{self, ItemKind};
use crate::{Album, AlbumDetail, Artist, ArtistDetail, Core, Directory, Genre, Playlist, PlaylistDetail, Result, SearchResult, Song, Starred};

/// What a folder's id starts with; the rest is its path.
const FOLDER: &str = "dir:";
/// What separates the folders of a path the scan kept: the platform's own.
const SEPARATOR: char = std::path::MAIN_SEPARATOR;

pub(super) fn songs(c: &Connection, tail: &str, p: impl Params) -> rusqlite::Result<Vec<Song>> {
    let sql = format!("SELECT {SONG} FROM items i WHERE server=sid() AND kind={} {tail}", ItemKind::Song as i64);
    db::decoded(c.prepare_cached(&sql)?.query_map(p, |r| items::song(r, 0))?, "local songs")
}

pub(super) fn albums(c: &Connection, tail: &str, p: impl Params) -> rusqlite::Result<Vec<Album>> {
    let sql = format!("SELECT {ALBUM} FROM items i WHERE server=sid() AND kind={} {tail}", ItemKind::Album as i64);
    db::decoded(c.prepare_cached(&sql)?.query_map(p, |r| items::album(r, 0))?, "local albums")
}

pub(crate) fn artists(c: &Connection, tail: &str, p: impl Params) -> rusqlite::Result<Vec<Artist>> {
    let sql = format!("SELECT {ARTIST} FROM items i WHERE server=sid() AND kind={} {tail}", ItemKind::Artist as i64);
    db::decoded(c.prepare_cached(&sql)?.query_map(p, |r| items::artist(r, 0))?, "local artists")
}

/// Albums with the plays of their songs on this device: when one was last heard, and how often.
const PLAYED: &str = "JOIN (SELECT so.album_id AS a, max(s.last_played_ms) AS last, sum(s.plays) AS plays FROM song_stats s
  JOIN items so ON so.server=s.server AND so.kind=2 AND so.id=s.song_id WHERE s.server=sid() GROUP BY so.album_id) p ON p.a=i.id";

/// `read`'s page from the index of `core`, whose profile reads `folders`; None for a read it has nothing for.
pub(crate) fn page(core: &Core, read: Read, folders: &[String]) -> Result<Option<Page>> {
    core.read_index(|c| page_in(c, read, folders))
}

fn page_in(c: &Connection, read: Read, folders: &[String]) -> Result<Option<Page>> {
    let page = match read {
        Read::AlbumList { kind, size, offset, genre } => {
            let v = match (kind, genre) {
                (_, Some(g)) => albums(c, &format!("AND {} ORDER BY name_key LIMIT ?1 OFFSET ?2", crate::browse::album_has_genre("?3")), params![size, offset, g])?,
                (AlbumSort::Recent, None) => played(c, "p.last", size, offset)?,
                (AlbumSort::Frequent, None) => played(c, "p.plays", size, offset)?,
                (AlbumSort::Random, None) => albums(c, "ORDER BY random() LIMIT ?1 OFFSET ?2", params![size, offset])?,
                (AlbumSort::Starred, None) => albums(c, "AND starred=1 ORDER BY name_key LIMIT ?1 OFFSET ?2", params![size, offset])?,
                (AlbumSort::ByGenre, None) => Vec::new(),
                (AlbumSort::NewReleases, None) => albums(
                    c,
                    &format!("AND ({}) BETWEEN 1 AND ?3 ORDER BY ({}) DESC, coalesce(i.created, '') DESC, name_key LIMIT ?1 OFFSET ?2", items::ALBUM_RELEASED_DAY, items::ALBUM_RELEASED_DAY),
                    params![size, offset, crate::cache_policy::today_number()],
                )?,
                (sort, None) => c.prepare_cached(&crate::browse::albums_sql("i.server=sid()", sort, false))?.query_map(params![offset, size], |r| items::album(r, 0)).and_then(|rows| db::decoded(rows, "local albums"))?,
            };
            Page::Albums { v }
        }
        Read::AlbumsByYear { from, to, size, offset } => {
            let order = if from <= to { "ASC" } else { "DESC" };
            let v = albums(c, &format!("AND year BETWEEN ?3 AND ?4 ORDER BY year {order}, name_key LIMIT ?1 OFFSET ?2"), params![size, offset, from.min(to), from.max(to)])?;
            Page::Albums { v }
        }
        Read::FavouriteAlbums { size } => Page::Albums { v: albums(c, "AND starred=1 ORDER BY name_key LIMIT ?1", [size])? },
        Read::ArtistIndex => Page::Artists { v: artists(c, "ORDER BY name_key", [])? },
        Read::AlbumById { id } => {
            let Some(album) = albums(c, "AND id=?1", [&id])?.pop() else { return Ok(None) };
            Page::AlbumPage { v: AlbumDetail::new(album, album_songs(c, &id)?, Vec::new()) }
        }
        Read::AlbumSongs { id } => Page::Songs { v: album_songs(c, &id)? },
        Read::ArtistById { id } => {
            if id.is_empty() || nori_model::is_provider_id(&id) { return Ok(None) }
            let own = artist_albums(c, &id)?;
            // Songs on others' albums: a compilation's, or as a guest. `artists` packs each as its id and
            // name after a record separator (30) and before a unit separator (31): match the whole id.
            let elsewhere = songs(
                c,
                "AND (artist_id=?1 OR instr(char(30) || coalesce(artists, ''), char(30) || ?1 || char(31)) > 0) AND coalesce(album_id, '') NOT IN (SELECT id FROM items WHERE server=sid() AND kind=1 AND artist_id=?1)
                 ORDER BY album_key, disc_number, track",
                [&id],
            )?;
            let Some(artist) = artist_by_id(c, &id)?.or_else(|| credited_artist(&id, &own, &elsewhere)) else { return Ok(None) };
            Page::ArtistPage { v: ArtistDetail::new(artist, own, elsewhere) }
        }
        Read::StarredItems => {
            let starred = "AND starred=1 ORDER BY name_key";
            Page::StarredPage { v: Starred::new(artists(c, starred, [])?, albums(c, starred, [])?, songs(c, "AND starred=1 ORDER BY title_key", [])?) }
        }
        Read::GenreList => Page::Genres { v: genres(c, "i.server=sid()")? },
        Read::Search { query, songs: s, albums: a, artists: r } => {
            let mut v: SearchResult = db::search(c, &query, s.max(a).max(r).max(0) as u32)?;
            v.songs.truncate(s.max(0) as usize);
            v.albums.truncate(a.max(0) as usize);
            v.artists.truncate(r.max(0) as usize);
            v.playlists = found_playlists(c, &query)?;
            Page::Found { v }
        }
        Read::SearchMore { query, kind, offset, count } => {
            use nori_library::search::SearchKind;
            let (offset, count) = (offset.max(0) as usize, count.max(0) as usize);
            let mut v: SearchResult = db::search(c, &query, (offset + count) as u32)?;
            fn page<T>(list: &mut Vec<T>, shown: bool, offset: usize, count: usize) {
                if shown {
                    list.drain(..offset.min(list.len()));
                    list.truncate(count);
                } else {
                    list.clear();
                }
            }
            page(&mut v.songs, kind == SearchKind::Songs, offset, count);
            page(&mut v.albums, kind == SearchKind::Albums, offset, count);
            page(&mut v.artists, kind == SearchKind::Artists, offset, count);
            v.playlists.clear();
            Page::Found { v }
        }
        Read::SongPage { offset, count } => Page::Found { v: SearchResult { songs: songs(c, "ORDER BY title_key LIMIT ?1 OFFSET ?2", params![count, offset])?, ..Default::default() } },
        Read::RandomSongs { size, genre: Some(g) } => Page::Songs { v: songs(c, &format!("AND {} ORDER BY random() LIMIT ?1", db::items::has_genre("?2")), params![size, g])? },
        Read::RandomSongs { size, genre: None } => Page::Songs { v: songs(c, "ORDER BY random() LIMIT ?1", [size])? },
        Read::SongsByGenre { genre, count, offset } => {
            Page::Songs { v: songs(c, &format!("AND {} ORDER BY artist_key, album_key, disc_number, track LIMIT ?2 OFFSET ?3", db::items::has_genre("?1")), params![genre, count, offset])? }
        }
        Read::SongById { id } => Page::OneSong { v: songs(c, "AND id=?1", [&id])?.pop() },
        Read::PlaylistList => Page::Playlists { v: playlists(c)? },
        Read::PlaylistById { id } | Read::PlaylistSongs { id } => {
            let Some(found) = playlists::get(c, &id)? else { return Ok(None) };
            let (listed, _) = list_songs(c, &found, 0, usize::MAX)?;
            let list = summary(id, found, listed.iter().map(|s| (s.duration, s.cover_art.clone())));
            Page::PlaylistPage { v: PlaylistDetail::new(list, listed) }
        }
        Read::FolderIndex => {
            let roots = if folders.is_empty() { common_folder(c)?.into_iter().collect() } else { folders.to_vec() };
            let roots = roots.iter().map(|r| {
                let (folders, own) = folders_in(c, r, SEPARATOR)?;
                Ok(Artist { album_count: Some(folders.len() as u32), folder_song_count: Some(own), ..folder(r, SEPARATOR) })
            });
            Page::Artists { v: roots.collect::<rusqlite::Result<_>>()? }
        }
        Read::FolderById { id } => {
            let Some(dir) = id.strip_prefix(FOLDER) else { return Ok(None) };
            Page::DirectoryPage { v: directory(c, dir, SEPARATOR)? }
        }
        _ => return Ok(None),
    };
    Ok(Some(page))
}

fn artist_by_id(c: &Connection, id: &str) -> rusqlite::Result<Option<Artist>> {
    Ok(artists(c, "AND id=?1", [id])?.pop())
}

fn artist_albums(c: &Connection, id: &str) -> rusqlite::Result<Vec<Album>> {
    albums(c, "AND artist_id=?1 ORDER BY year, name_key", [id])
}

/// Opening an album indexes its songs and their credits, even before the artist list arrives.
/// A guest may never be on that list. Prefer their own name to a song's combined artist line.
fn credited_artist(id: &str, own: &[Album], elsewhere: &[Song]) -> Option<Artist> {
    let name = elsewhere.iter().flat_map(|s| &s.artists).filter(|a| a.id == id).map(|a| &a.name)
        .chain(own.iter().map(|a| &a.artist))
        .chain(elsewhere.iter().filter(|s| s.artist_id.as_deref() == Some(id)).map(|s| &s.artist))
        .find(|name| !name.trim().is_empty())?;
    Some(Artist { id: id.into(), name: name.clone(), ..Default::default() })
}

/// Artist `id`'s page without their songs on others' albums, which only a look at every song finds.
pub(crate) fn artist_releases(core: &Core, id: &str) -> Result<Option<ArtistDetail>> {
    core.read_index(|c| {
        let Some(artist) = artist_by_id(c, id)? else { return Ok(None) };
        Ok(Some(ArtistDetail::new(artist, artist_albums(c, id)?, Vec::new())))
    })
}

pub(crate) fn genres(c: &Connection, rows: &str) -> rusqlite::Result<Vec<Genre>> {
    let sql = format!(
        "SELECT genre_each.value AS g, count(*), count(DISTINCT json_array(i.server, i.album_id)) FILTER (WHERE i.album_id IS NOT NULL)
         FROM items i, {} WHERE {rows} AND kind=2 AND g <> '' GROUP BY g COLLATE NOCASE ORDER BY g COLLATE NOCASE",
        db::items::EACH_GENRE
    );
    db::decoded(c.prepare_cached(&sql)?.query_map([], |r| Ok(Genre { name: r.get(0)?, song_count: r.get(1)?, album_count: r.get(2)? }))?, "local genres")
}

fn album_songs(c: &Connection, id: &str) -> rusqlite::Result<Vec<Song>> {
    songs(c, "AND album_id=?1 ORDER BY disc_number, track, title_key", [id])
}

/// `size` albums from `offset` of those heard on this device, by `order` of their plays, most first.
fn played(c: &Connection, order: &str, size: i32, offset: i32) -> rusqlite::Result<Vec<Album>> {
    let sql = format!("SELECT {ALBUM} FROM items i {PLAYED} WHERE i.server=sid() AND i.kind={} ORDER BY {order} DESC LIMIT ?1 OFFSET ?2", ItemKind::Album as i64);
    db::decoded(c.prepare_cached(&sql)?.query_map(params![size, offset], |r| items::album(r, 0))?, "local albums")
}

/// Offsets count entries in the saved list. Missing files are skipped, duplicates are kept.
fn list_songs(c: &Connection, list: &List, offset: usize, limit: usize) -> Result<(Vec<Song>, Option<u32>)> {
    let mut st = c.prepare_cached(&format!("SELECT {SONG} FROM items i WHERE server=sid() AND kind=2 AND id=?1"))?;
    let mut listed = Vec::new();
    let mut decoded = db::Undecodable::new("local playlist");
    for (index, key) in list.songs.iter().enumerate().skip(offset) {
        if let Some(song) = decoded.kept(st.query_row([key], |r| items::song(r, 0)).optional())?.flatten() {
            if listed.len() == limit { return Ok((listed, Some(index as u32))) }
            listed.push(song);
        }
    }
    Ok((listed, None))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn playlist_page(c: &Connection, id: String, after: Option<nori_remote::wire::CatalogCursor>, limit: usize)
    -> Result<Option<(PlaylistDetail, Option<nori_remote::wire::CatalogCursor>)>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(found) = playlists::get(c, &id)? else { return Ok(None) };
    // A rename, reorder or removal between pages must not silently splice two versions together.
    let mut hash = DefaultHasher::new();
    (&found.name, &found.songs).hash(&mut hash);
    let revision = hash.finish();
    if after.is_some_and(|p| p.revision != revision) { return Ok(None) }
    let (listed, next) = list_songs(c, &found, after.map_or(0, |p| p.offset as usize), limit)?;
    let list = summary(id, found, listed.iter().map(|s| (s.duration, s.cover_art.clone())));
    Ok(Some((PlaylistDetail::new(list, listed), next.map(|offset| nori_remote::wire::CatalogCursor { revision, offset }))))
}

fn summary(id: String, found: List, tracks: impl Iterator<Item = (u32, Option<String>)>) -> Playlist {
    let mut list = Playlist { id, name: found.name, ..Default::default() };
    let mut count = 0;
    for (duration, cover) in tracks {
        count += 1;
        list.duration = list.duration.saturating_add(duration);
        list.cover_art = list.cover_art.or(cover);
    }
    list.song_count = Some(count);
    list
}

/// The playlists whose name matches `query`, best first. Only theirs are summed up, which reads every song listed.
fn found_playlists(c: &Connection, query: &str) -> Result<Vec<Playlist>> {
    let found = nori_library::search::matching_by_name(playlists::all(c)?, query, |(_, list)| &list.name);
    Ok(summarize_lists(c, found, None)?.0)
}

/// Search and the playlist picker need metadata only. Read it once per playlist in
/// playlist order, including repeated tracks, without constructing every Song.
pub(crate) fn playlists(c: &Connection) -> Result<Vec<Playlist>> {
    Ok(summarize_lists(c, playlists::all(c)?, None)?.0)
}

/// For a paired reader return an opaque song-art id and a bit per selected song in each
/// playlist. The picker needs neither all the tracks nor any path on the owner's device.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PlaylistIndex {
    pub lists: Vec<Playlist>,
    pub held: Vec<Vec<u8>>,
    pub next: Option<nori_remote::wire::CatalogCursor>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn playlist_index(c: &Connection, selected: &[i64], after: Option<nori_remote::wire::CatalogCursor>, limit: usize) -> Result<Option<PlaylistIndex>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut found = playlists::all(c)?;
    let start = after.map_or(0, |p| p.offset as usize);
    let mut next = None;
    if after.is_some() || found.len() > limit {
        let mut hash = DefaultHasher::new();
        found.hash(&mut hash);
        let revision = hash.finish();
        if start > found.len() || after.is_some_and(|p| p.revision != revision) { return Ok(None) }
        let end = start.saturating_add(limit);
        if end < found.len() { next = Some(nori_remote::wire::CatalogCursor { revision, offset: end as u32 }); }
        found.truncate(end);
        found.drain(..start);
    }
    let (lists, held) = summarize_lists(c, found, Some(selected))?;
    Ok(Some(PlaylistIndex { lists, held, next }))
}

fn summarize_lists(c: &Connection, found: Vec<(String, List)>, selected: Option<&[i64]>) -> Result<(Vec<Playlist>, Vec<Vec<u8>>)> {
    let mut out = Vec::with_capacity(found.len());
    let mut held = Vec::new();
    let positions: std::collections::HashMap<_, _> = selected.unwrap_or_default().iter().enumerate().map(|(i, &row)| (row, i)).collect();
    if !found.is_empty() {
        let mut st = c.prepare_cached(
            "SELECT coalesce(i.duration,0), i.cover_art, i.id FROM json_each(?1) p CROSS JOIN items i
             ON i.server=sid() AND i.kind=2 AND i.id=p.value ORDER BY p.key"
        )?;
        for (id, f) in found {
            let ids = serde_json::to_string(&f.songs).expect("song ids are strings");
            let mut bits = vec![0u8; selected.unwrap_or_default().len().div_ceil(8)];
            let mut have_cover = false;
            let rows = st.query_map([ids], |r| {
                let duration = r.get(0)?;
                let cover = !have_cover && !matches!(r.get_ref(1)?, rusqlite::types::ValueRef::Null);
                let art = if selected.is_some() && (cover || !positions.is_empty()) {
                    let song = r.get_ref(2)?.as_str()?;
                    if let Some(&i) = nori_local::group::song_row(song).and_then(|row| positions.get(&row)) {
                        bits[i / 8] |= 1 << (i % 8);
                    }
                    cover.then(|| crate::providers::hosted::picture_id(ItemKind::Song, song))
                } else if cover {
                    r.get(1)?
                } else { None };
                have_cover |= cover;
                Ok((duration, art))
            })?;
            out.push(summary(id, f, db::decoded(rows, "local playlist")?.into_iter()));
            if !bits.is_empty() { held.push(bits); }
        }
    }
    Ok((out, held))
}

/// The folder at `path`, its folders separated by `sep`, as a folder list shows it.
fn folder(path: &str, sep: char) -> Artist {
    let name = path.trim_end_matches(sep).rsplit(sep).next().filter(|n| !n.is_empty()).unwrap_or(path);
    Artist { id: format!("{FOLDER}{path}"), name: name.into(), ..Default::default() }
}

/// The library's music files: `local_paths` answers for their paths alone, no song's row read.
const FILES: &str = "local_files WHERE server=sid() AND fingerprint IS NOT NULL AND gone IS NULL";

/// The deepest folder every song is under; None without songs.
fn common_folder(c: &Connection) -> rusqlite::Result<Option<String>> {
    let end = |order: &str| c.prepare_cached(&format!("SELECT path FROM {FILES} ORDER BY path {order} LIMIT 1"))?.query_row([], |r| r.get::<_, String>(0)).optional();
    let (Some(first), Some(last)) = (end("ASC")?, end("DESC")?) else { return Ok(None) };
    let (a, b) = (Path::new(&first), Path::new(&last));
    let common: std::path::PathBuf = a.components().zip(b.components()).take_while(|(x, y)| x == y).map(|(x, _)| x).collect();
    // A file's own path is no folder: one song's folder is its parent.
    let common = if common == a { a.parent().map(Path::to_path_buf).unwrap_or(common) } else { common };
    Ok(Some(common.to_string_lossy().into_owned()))
}

/// The range of paths under folder `dir`: every one sorts between it with the separator and it with
/// the character after that.
fn under(dir: &str, sep: char) -> (String, String) {
    let after = char::from_u32(sep as u32 + 1).expect("a separator is ASCII");
    (format!("{dir}{sep}"), format!("{dir}{after}"))
}

/// The folders in folder `dir` that hold music, each with what it holds in turn, its folders as its
/// `album_count` and its own songs as its `folder_song_count` ([`Artist::folder_items`]), all from one
/// pass over the paths under `dir`: a tree knows which open further, and a list how much each holds,
/// before reading them. Also how many songs `dir` holds itself.
fn folders_in(c: &Connection, dir: &str, sep: char) -> rusqlite::Result<(Vec<Artist>, u32)> {
    let (from, to) = under(dir.trim_end_matches(sep), sep);
    let paths: Vec<String> = db::decoded(c.prepare_cached(&format!("SELECT path FROM {FILES} AND path >= ?1 AND path < ?2"))?.query_map([&from, &to], |r| r.get(0))?, "local folders")?;
    // Each folder in it: the folders in that one, and its own songs.
    let mut below: BTreeMap<&str, (BTreeSet<&str>, u32)> = BTreeMap::new();
    let mut own = 0;
    for rest in paths.iter().map(|p| &p[from.len()..]) {
        let Some((sub, rest)) = rest.split_once(sep) else {
            own += 1;
            continue;
        };
        let (folders, songs) = below.entry(sub).or_default();
        match rest.split_once(sep) {
            Some((deeper, _)) => _ = folders.insert(deeper),
            None => *songs += 1,
        }
    }
    let folders = below.into_iter().map(|(sub, (folders, songs))| Artist { album_count: Some(folders.len() as u32), folder_song_count: Some(songs), ..folder(&format!("{from}{sub}"), sep) });
    Ok((folders.collect(), own))
}

/// The folder at `dir`, its folders separated by `sep`: the folders in it that hold music, and its own
/// songs.
fn directory(c: &Connection, dir: &str, sep: char) -> rusqlite::Result<Directory> {
    fn file_name(song: &Song, start: usize) -> &str {
        song.path.as_deref().and_then(|path| path.get(start..)).unwrap_or_default()
    }

    let dir = dir.trim_end_matches(sep);
    let (folders, _) = folders_in(c, dir, sep)?;
    let (from, to) = under(dir, sep);
    // SQLite counts a text's characters, not its bytes.
    let own = format!("AND id IN (SELECT 'local-'||rowid FROM {FILES} AND path >= ?1 AND path < ?2 AND instr(substr(path, length(?1) + 1), ?3) = 0)");
    let mut own = songs(c, &own, params![from, to, sep.to_string()])?;
    // Untagged tracks often carry their number in the filename. Skip the shared folder prefix.
    own.sort_by(|a, b| {
        (a.disc_number, a.track)
            .cmp(&(b.disc_number, b.track))
            .then_with(|| db::natural_cmp(file_name(a, from.len()), file_name(b, from.len())))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(Directory { id: format!("{FOLDER}{dir}"), name: folder(dir, sep).name, folders, songs: own })
}

/// Puts the seal on item `id` of `kind`, or takes it off: kept in `local_sealed`, since a repaired
/// database leaves the index to fill again, and shown by the index.
pub(super) fn star(core: &Core, kind: Starrable, id: &str, on: bool) -> Result<()> {
    let kind = match kind {
        Starrable::Song => ItemKind::Song,
        Starrable::Album => ItemKind::Album,
        Starrable::Artist => ItemKind::Artist,
        // Refused before (LocalProvider::write): playlist seals are handled by favorites.rs.
        Starrable::Playlist => return Ok(()),
    };
    let mut c = core.db.lock();
    let tx = c.transaction()?;
    let keep = if on { "INSERT OR IGNORE INTO local_sealed(server, kind, id) VALUES(sid(), ?1, ?2)" } else { "DELETE FROM local_sealed WHERE server=sid() AND kind=?1 AND id=?2" };
    tx.prepare_cached(keep)?.execute(params![kind, id])?;
    tx.prepare_cached("UPDATE items SET starred=?3 WHERE server=sid() AND kind=?1 AND id=?2")?.execute(params![kind, id, on as i64])?;
    tx.commit()?;
    Ok(())
}

/// The path of song `id`'s file; None for a song not in the index.
pub(super) fn path(core: &Core, id: &str) -> Option<String> {
    core.db.lock().prepare_cached("SELECT path FROM items WHERE server=sid() AND kind=2 AND id=?1").ok()?.query_row([id], |r| r.get(0)).optional().ok().flatten().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows a scan leaves of `songs`: their files, and the index.
    fn scanned(songs: &[Song]) -> Connection {
        let mut c = db::open("", "l").unwrap();
        for s in songs {
            let row = nori_local::group::song_row(&s.id).unwrap();
            c.execute("INSERT INTO local_files(rowid, server, path, size, modified, fingerprint, added, tags) VALUES(?1, 'l', ?2, 1, 1, ?1, 1, '{}')", params![row, s.path]).unwrap();
        }
        db::index(&mut c, &[], &[], songs).unwrap();
        c
    }

    /// A folder's listing counts what each of its folders holds in the same pass over its paths: as many
    /// statements for a hundred folders as for one, where a read of each would be a hundred more.
    #[test]
    fn a_folder_counts_its_folders_in_one_pass() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static STATEMENTS: AtomicUsize = AtomicUsize::new(0);
        let statements = |folders: usize| {
            let song = |n: usize, path: String| Song { id: format!("local-{n}"), title: format!("t{n}"), path: Some(path), ..Song::default() };
            let songs: Vec<Song> = (0..folders).flat_map(|n| [song(2 * n, format!("/m/f{n}/a.flac")), song(2 * n + 1, format!("/m/f{n}/deep/b.flac"))]).collect();
            let c = scanned(&songs);
            STATEMENTS.store(0, Ordering::Relaxed);
            // nori-db builds rusqlite with its `trace` feature.
            c.trace_v2(rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT, Some(|_| _ = STATEMENTS.fetch_add(1, Ordering::Relaxed)));
            let d = directory(&c, "/m", '/').unwrap();
            c.trace_v2(rusqlite::trace::TraceEventCodes::empty(), None);
            assert_eq!(d.folders.iter().map(|f| f.folder_items()).collect::<Vec<_>>(), vec![Some(2); folders], "a folder and a song in each");
            STATEMENTS.load(Ordering::Relaxed)
        };
        assert_eq!(statements(100), statements(1));
    }

    #[test]
    fn a_folder_orders_songs_by_disc_track_then_natural_filename() {
        let path = |name: &str| format!("/音楽/Live/{name}.flac");
        let song = |n: u32, name: &str, disc_number, track| Song { id: format!("local-{n}"), title: format!("t{n}"), path: Some(path(name)), disc_number, track, ..Song::default() };
        let c = scanned(&[
            song(1, "10", 0, 0), song(2, "2", 0, 0), song(3, "02", 0, 0),
            song(4, "3", 2, 1), song(5, "1", 1, 2), song(6, "4", 1, 1),
        ]);
        let d = directory(&c, "/音楽/Live", '/').unwrap();
        assert_eq!(d.songs.into_iter().map(|s| s.path.unwrap()).collect::<Vec<_>>(), ["02", "2", "10", "4", "1", "3"].map(path));
    }

    /// A folder lists the folders under it and its own songs, with Windows' separator as with others,
    /// and with names whose characters take more than a byte.
    #[test]
    fn a_folder_holds_its_folders_and_songs() {
        for (sep, dir) in [('/', "/music/日本"), ('\\', r"C:\Music\日本")] {
            let at = |rest: &str| format!("{dir}{sep}{}", rest.replace('/', &sep.to_string()));
            let song = |n: u32, rest: &str| Song { id: format!("local-{n}"), title: format!("t{n}"), path: Some(at(rest)), ..Song::default() };
            let c = scanned(&[song(1, "own.flac"), song(2, "ab/deep.flac"), song(3, "ab/cd/deeper.flac")]);
            // Each folder with whether it holds folders in turn, so a tree marks only those as opening.
            let shown = |d: Directory| (d.name, d.folders.iter().map(|f| (f.name.clone(), f.holds_folders(), f.folder_items())).collect::<Vec<_>>(), d.songs.into_iter().map(|s| s.title).collect::<Vec<_>>());
            let s = |v: &[&str]| v.iter().map(|t| t.to_string()).collect::<Vec<_>>();
            assert_eq!(shown(directory(&c, dir, sep).unwrap()), ("日本".to_string(), vec![("ab".to_string(), Some(true), Some(2))], s(&["t1"])), "{dir}");
            assert_eq!(shown(directory(&c, &at("ab"), sep).unwrap()), ("ab".to_string(), vec![("cd".to_string(), Some(false), Some(1))], s(&["t2"])), "{dir}");
            // What a folder's row counts before it is read is what its read holds.
            let cd = directory(&c, &at("ab/cd"), sep).unwrap();
            assert_eq!(cd.item_count(), 1, "{dir}");
        }
    }
}
