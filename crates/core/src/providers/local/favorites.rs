//! A paired library's favorites. Versions and change ranges live only on the owner.
//! No saved copy of the catalog, per-reader history or background work is needed.

use nori_remote::wire::FavoritesEdit;
use rusqlite::{params, Connection};

use super::reads::{albums, artists, songs};
use crate::browse::LibrarySort;
use crate::db::items::{ALBUM, ARTIST, SONG};
use crate::db::ItemKind;
use crate::overview::{shuffle_key, OVERVIEW_SHELF};
use crate::{Result, Song, Starred};

const SONG_ORDER: &str = "AND starred=1 ORDER BY title_key, id LIMIT ?1 OFFSET ?2";
const NAME_ORDER: &str = "AND starred=1 ORDER BY name_key, id LIMIT ?1 OFFSET ?2";

/// A local star has no timestamp. A paired song also carries no play history,
/// so recent and frequent ties use the same natural name order as on the reader.
/// Favorite artists are already marked in the artist index.
pub(crate) fn overview(c: &Connection, sort: LibrarySort, reversed: bool, seed: u64, offset: usize, limit: usize) -> Result<(Starred, bool)> {
    let count = OVERVIEW_SHELF as u32;
    let albums = if sort == LibrarySort::Favorite { albums(c, NAME_ORDER, [count, 0])? } else { Vec::new() };
    let songs = match sort {
        LibrarySort::Favorite => songs(c, SONG_ORDER, [count, 0])?,
        LibrarySort::Random => shuffled(c, seed)?,
        LibrarySort::ByName if reversed => songs(c, "AND starred=1 ORDER BY title COLLATE natural_order DESC, title_key, id LIMIT ?1", [count])?,
        _ => songs(c, "AND starred=1 ORDER BY title COLLATE natural_order, title_key, id LIMIT ?1", [count])?,
    };
    // Normally both shelves fit at once. If long tags force a smaller reply,
    // the offset counts songs followed by albums, always within the same shelves.
    let more = (songs.len() + albums.len()).saturating_sub(offset) > limit;
    let skip_albums = offset.saturating_sub(songs.len());
    let songs: Vec<_> = songs.into_iter().skip(offset).take(limit).collect();
    let albums = albums.into_iter().skip(skip_albums).take(limit - songs.len()).collect();
    Ok((Starred::new(Vec::new(), albums, songs), more))
}

/// Keep only the best shelf of row numbers. Break shuffle ties in the original
/// favorites order, including when several recordings have the same title.
fn shuffled(c: &Connection, seed: u64) -> Result<Vec<Song>> {
    let mut statement = c.prepare_cached("SELECT rowid, coalesce(title, '') FROM items
        WHERE server=sid() AND kind=2 AND starred=1 ORDER BY title_key, id")?;
    let mut rows = statement.query([])?;
    let mut first = std::collections::BinaryHeap::with_capacity(OVERVIEW_SHELF + 1);
    let mut at = 0usize;
    while let Some(row) = rows.next()? {
        let title = row.get_ref(1)?.as_str().unwrap_or_default();
        first.push((shuffle_key(seed, title), at, row.get::<_, i64>(0)?));
        if first.len() > OVERVIEW_SHELF { first.pop(); }
        at += 1;
    }
    let mut records = Vec::with_capacity(first.len());
    for (_, _, row) in first.into_sorted_vec() {
        records.extend(songs(c, "AND rowid=?1 AND starred=1", [row])?);
    }
    Ok(records)
}

/// A reader one version behind needs only the changed range in each list. Keep
/// at most 128 KiB of row fingerprints per open owner, shared by all its readers.
const TRACKED_FAVORITES: usize = 16_384;
/// Widely separated edits can include most of a list between them. Page it instead.
const PATCH_ITEMS: usize = 64;

struct Difference {
    from: u64,
    edit: FavoritesEdit,
    insert: [u32; 3],
}

impl Difference {
    fn between(from: u64, old: &[Vec<u64>; 3], new: &[Vec<u64>; 3]) -> Self {
        let mut edit = FavoritesEdit { before: [0; 3], at: [0; 3], remove: [0; 3] };
        let mut insert = [0; 3];
        for i in 0..3 {
            let (a, b) = (&old[i], &new[i]);
            edit.before[i] = a.len() as u32;
            if a == b { continue }
            let at = a.iter().zip(b).take_while(|(l, r)| l == r).count();
            let kept = a[at..].iter().rev().zip(b[at..].iter().rev()).take_while(|(l, r)| l == r).count();
            edit.at[i] = at as u32;
            edit.remove[i] = (a.len() - at - kept) as u32;
            insert[i] = (b.len() - at - kept) as u32;
        }
        Self { from, edit, insert }
    }

    fn rows(&self, c: &Connection) -> Result<Option<Starred>> {
        let [s, a, r] = self.insert;
        let [song, album, artist] = self.edit.at;
        let mut out = Starred::default();
        if s > 0 { out.songs = songs(c, SONG_ORDER, params![s, song])?; }
        if a > 0 { out.albums = albums(c, NAME_ORDER, params![a, album])?; }
        if r > 0 { out.artists = artists(c, NAME_ORDER, params![r, artist])?; }
        // A corrupt row may have been skipped by the decoder.
        Ok(([out.songs.len(), out.albums.len(), out.artists.len()] == self.insert.map(|n| n as usize)).then_some(out))
    }
}

/// Keep a bounded window of row numbers during a large read. Sorting all favorite
/// songs and skipping the earlier ones for every page is quadratic in the list size.
#[derive(Default)]
struct SongWindow {
    offset: u32,
    rows: Vec<i64>,
}

impl SongWindow {
    fn page(&mut self, c: &Connection, offset: u32, limit: usize) -> Result<Option<Vec<Song>>> {
        let start = offset.checked_sub(self.offset).map(|n| n as usize);
        let covered = start.filter(|&n| n < self.rows.len().saturating_sub(limit));
        let index = if let Some(i) = covered {
            i
        } else {
            // 16 full pages and one row of lookahead, shared by every reader.
            let count = crate::providers::FAVORITES_PAGE * 16 + 1;
            let sql = format!("SELECT rowid FROM items WHERE server=sid() AND kind=2 {SONG_ORDER}");
            let mut query = c.prepare_cached(&sql)?;
            let rows = query.query_map([count, offset], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
            *self = Self { offset, rows };
            0
        };
        if self.rows.len() <= index + limit {
            // The final page may continue into albums or artists. Use the mixed reader.
            *self = Self::default();
            return Ok(None);
        }
        let ids = &self.rows[index..index + limit];
        let mut placeholders = "?,".repeat(ids.len());
        placeholders.pop();
        let filter = format!("AND rowid IN ({placeholders}) AND starred=1 ORDER BY title_key, id");
        let page = songs(c, &filter, rusqlite::params_from_iter(ids))?;
        Ok((page.len() == limit).then_some(page))
    }
}

/// One small validator per open library. The connection counter catches this connection's
/// writes and SQLite's data_version catches other connections. Neither goes on the wire.
/// When either changes, compare only the rows of the list, so an unrelated write such as
/// saving playback progress cannot make a reader restart a long list.
#[derive(Default)]
pub(crate) struct FavoritesVersion {
    hash: std::hash::RandomState,
    last: Option<(u64, i64, u64)>,
    order: Option<[Vec<u64>; 3]>,
    difference: Option<Difference>,
    window: SongWindow,
}

impl FavoritesVersion {
    pub(crate) fn read(&mut self, c: &Connection) -> rusqlite::Result<u64> {
        use rusqlite::types::ValueRef;
        use std::hash::{BuildHasher, Hash, Hasher};
        let outside: i64 = c.prepare_cached("PRAGMA data_version")?.query_row([], |r| r.get(0))?;
        let changes = c.total_changes();
        if let Some((writes, other, version)) = self.last {
            if (writes, other) == (changes, outside) { return Ok(version) }
        }
        let mut h = self.hash.build_hasher();
        let mut by_row = std::collections::HashMap::new();
        let mut track = true;
        // Stream the same columns the three pages read, without collecting their records.
        for (kind, fields) in [(ItemKind::Song, SONG), (ItemKind::Album, ALBUM), (ItemKind::Artist, ARTIST)] {
            let sql = format!("SELECT i.rowid, {fields} FROM items i WHERE server=sid() AND kind={} AND starred=1 ORDER BY rowid", kind as i64);
            let mut query = c.prepare_cached(&sql)?;
            let n = query.column_count();
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let mut record = self.hash.build_hasher();
                (kind as i64).hash(&mut record);
                for i in 1..n {
                    let value = row.get_ref(i)?;
                    std::mem::discriminant(&value).hash(&mut record);
                    match value {
                        ValueRef::Null => {}
                        ValueRef::Integer(v) => v.hash(&mut record),
                        ValueRef::Real(v) => v.to_bits().hash(&mut record),
                        ValueRef::Blob(b) | ValueRef::Text(b) => b.hash(&mut record),
                    }
                }
                let rowid: i64 = row.get(0)?;
                rowid.hash(&mut h);
                let token = record.finish();
                token.hash(&mut h);
                if track && by_row.len() == TRACKED_FAVORITES {
                    track = false;
                    by_row = std::collections::HashMap::new();
                }
                if track { by_row.insert(rowid, token); }
            }
        }
        let version = h.finish();
        if self.last.is_none_or(|(_, _, last)| last != version) {
            let current = if track {
                // Sorting only row numbers keeps large tags out of the sort. They
                // have to be in exactly the same order used for pages and edits.
                let mut ordered: [Vec<u64>; 3] = Default::default();
                for (list, (kind, order)) in ordered.iter_mut().zip([(ItemKind::Song, SONG_ORDER), (ItemKind::Album, NAME_ORDER), (ItemKind::Artist, NAME_ORDER)]) {
                    let sql = format!("SELECT rowid FROM items WHERE server=sid() AND kind={} {order}", kind as i64);
                    let mut query = c.prepare_cached(&sql)?;
                    let mut rows = query.query([-1, 0])?;
                    while let Some(row) = rows.next()? {
                        let id: i64 = row.get(0)?;
                        list.push(*by_row.get(&id).ok_or(rusqlite::Error::QueryReturnedNoRows)?);
                    }
                    list.shrink_to_fit();
                }
                Some(ordered)
            } else { None };
            self.difference = match (self.last, &self.order, &current) {
                (Some((_, _, from)), Some(old), Some(new)) => Some(Difference::between(from, old, new)),
                _ => None,
            };
            self.window = SongWindow::default();
            self.order = current;
        }
        self.last = Some((changes, outside, version));
        Ok(version)
    }

    pub(crate) fn page(&mut self, c: &Connection, offset: [u32; 3], limit: usize) -> Result<(Starred, bool)> {
        if self.order.is_none() && offset[1..] == [0, 0] && limit > 0 {
            if let Some(songs) = self.window.page(c, offset[0], limit)? {
                return Ok((Starred::new(Vec::new(), Vec::new(), songs), true));
            }
        }
        page(c, offset, limit, false)
    }

    pub(crate) fn edit(&self, c: &Connection, known: u64, limit: usize) -> Result<Option<(Starred, FavoritesEdit)>> {
        let Some(d) = self.difference.as_ref().filter(|d| d.from == known) else { return Ok(None) };
        let inserted = d.insert.iter().sum::<u32>() as usize;
        if d.edit.before == d.edit.remove || inserted > limit.min(PATCH_ITEMS) { return Ok(None) }
        Ok(d.rows(c)?.map(|v| (v, d.edit)))
    }
}

/// A paired reader only needs up to one page of records, even for a shelf of thousands.
/// Look ahead one row to avoid an extra request when the last page is exactly full.
pub(crate) fn page(c: &Connection, offset: [u32; 3], mut left: usize, albums_only: bool) -> Result<(Starred, bool)> {
    let mut out = Starred::default();
    if !albums_only {
        out.songs = songs(c, SONG_ORDER, params![left as u32 + 1, offset[0]])?;
        if out.songs.len() > left {
            out.songs.pop();
            return Ok((out, true));
        }
        left -= out.songs.len();
    }
    out.albums = albums(c, NAME_ORDER, params![left as u32 + 1, offset[1]])?;
    if out.albums.len() > left {
        out.albums.pop();
        return Ok((out, true));
    }
    if !albums_only {
        left -= out.albums.len();
        out.artists = artists(c, NAME_ORDER, params![left as u32 + 1, offset[2]])?;
        if out.artists.len() > left {
            out.artists.pop();
            return Ok((out, true));
        }
    }
    Ok((out, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn one_edit_can_fix_all_three_lists_but_only_on_the_right_base() {
        let c = db::open("", "files").unwrap();
        let mut versions = FavoritesVersion::default();
        c.execute_batch("INSERT INTO items(server,kind,id,title,name,starred) VALUES
            (sid(),2,'b','Before',NULL,1),(sid(),2,'a','First',NULL,1),(sid(),2,'c','Last',NULL,0),
            (sid(),1,'album',NULL,'Solo',1),(sid(),0,'artist',NULL,'Singer',0);").unwrap();
        let before = versions.read(&c).unwrap();
        let (mut original, _) = page(&c, [0; 3], 500, false).unwrap();
        c.execute_batch("UPDATE items SET starred=(id IN ('a','c','artist')) WHERE server=sid();").unwrap();
        let now = versions.read(&c).unwrap();
        assert_ne!(before, now);
        assert!(versions.edit(&c, now, 500).unwrap().is_none());
        assert!(versions.edit(&c, before, 1).unwrap().is_none(), "both additions must fit in the answer");
        let (rows, edit) = versions.edit(&c, before, 500).unwrap().unwrap();
        assert_eq!(edit.at, [1, 0, 0]);
        assert_eq!(edit.remove, [1, 1, 0]);
        assert!(!edit.replace(0, &mut Vec::<crate::Song>::new(), vec![]));
        assert!(edit.replace(0, &mut original.songs, rows.songs));
        assert!(edit.replace(1, &mut original.albums, rows.albums));
        assert!(edit.replace(2, &mut original.artists, rows.artists));
        let (expected, _) = page(&c, [0; 3], 500, false).unwrap();
        assert_eq!(original.songs, expected.songs);
        assert_eq!(original.albums, expected.albums);
        assert_eq!(original.artists, expected.artists);
        c.execute("UPDATE items SET title='New title' WHERE id='a'", []).unwrap();
        assert_ne!(versions.read(&c).unwrap(), now);
        assert!(versions.edit(&c, before, 500).unwrap().is_none(), "two versions back needs fresh pages");
    }

    #[test]
    fn a_large_catalog_checks_versions_and_pages_past_the_saved_window() {
        let c = db::open("", "files").unwrap();
        let mut versions = FavoritesVersion::default();
        c.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<=?1)
             INSERT INTO items(server,kind,id,title,title_key,starred)
             SELECT sid(),2,'local-'||i,'Favorite',cast(printf('%05d',i) AS blob),1 FROM n", [TRACKED_FAVORITES as i64]).unwrap();
        let original = versions.read(&c).unwrap();
        assert!(versions.order.is_none());
        for start in [0, 500, 7_500, 8_000, 15_997, 16_000] {
            let (rows, more) = versions.page(&c, [start, 0, 0], 500).unwrap();
            let remaining = TRACKED_FAVORITES as u32 + 1 - start;
            assert_eq!(more, remaining > 500);
            assert_eq!(rows.songs.len(), remaining.min(500) as usize);
            assert!(rows.songs.iter().enumerate().all(|(i, s)| s.id == format!("local-{}", start + i as u32 + 1)));
        }
        assert!(versions.window.rows.is_empty(), "the last page releases the temporary window");
        assert!(versions.page(&c, [u32::MAX, 0, 0], 500).unwrap().0.songs.is_empty());
        db::kv_put(&c, "other", "stored").unwrap();
        assert_eq!(versions.read(&c).unwrap(), original);
        c.execute("UPDATE items SET starred=0 WHERE id='local-1'", []).unwrap();
        assert_ne!(versions.read(&c).unwrap(), original);
        assert!(versions.order.is_some());
        assert!(versions.edit(&c, original, 500).unwrap().is_none());
    }

    #[test]
    fn favorites_version_follows_the_records_even_across_database_connections() {
        let dir = nori_testdir::TempDir::new("favorites-version");
        let path = dir.join("nori.db");
        let mut reader = db::open(path.to_str().unwrap(), "files").unwrap();
        let writer = db::open(path.to_str().unwrap(), "files").unwrap();
        let mut versions = FavoritesVersion::default();
        let mut version = || {
            let tx = reader.transaction().unwrap();
            versions.read(&tx).unwrap()
        };
        let empty = version();
        let rename = |id: &str| writer.execute("UPDATE items SET title='Changed' WHERE server=sid() AND kind=2 AND id=?1", [id]).unwrap();
        writer.execute("INSERT INTO items(server, kind, id, title, starred) VALUES (sid(), 2, 'a', 'One', 1), (sid(), 2, 'b', 'Two', 0)", []).unwrap();
        let one = version();
        assert_ne!(one, empty);
        assert_eq!(rename("b"), 1);
        assert_eq!(version(), one, "an unrelated edit keeps the cached list usable");
        assert_eq!(rename("a"), 1);
        assert_ne!(version(), one, "the same IDs can have new metadata");
        writer.execute("UPDATE items SET starred=0 WHERE id='a'", []).unwrap();
        assert_eq!(version(), empty);
    }
}
