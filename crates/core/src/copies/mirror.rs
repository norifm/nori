//! A unique filename, format and size match beats any tag-only match, whose
//! path score is zero. When every song on either side has such a partner,
//! SQLite can pair the libraries without decoding or hashing their tags.
//! Any tie or gap on both sides rolls back and uses the general matcher.

use rusqlite::{params, Connection};

use super::{db, CopyMember, CopyView, COPY_VIEW};

pub(super) fn match_files(c: &Connection, members: &[CopyMember], saved: Option<&CopyView>) -> rusqlite::Result<bool> {
    let [a, b] = members else { return Ok(false) };
    if a.device == b.device {
        return Ok(false);
    }
    let (device, library) = if a.device { (a, b) } else { (b, a) };
    let (Some(local), Some(server)) = (&device.source, &library.source) else { return Ok(false) };
    if let Some(view) = saved.filter(|v| v.by_file.is_some() && v.extra < v.matched) {
        if let (Some(files), Some(songs)) = (cursor(view, device), cursor(view, library)) {
            if extend(c, view, local, server, files, songs, members)? {
                return Ok(true);
            }
        }
    }

    let count = |member: &CopyMember| match member.revision.as_deref().and_then(db::song_bounds) {
        Some((n, _, _)) => Ok(n),
        None => c.query_row("SELECT count(*) FROM items WHERE server=?1 AND kind=2", [&member.source], |r| r.get::<_, u32>(0)),
    };
    let songs = count(library)?;
    let files = count(device)?;
    if songs == 0 || files == 0 || files.saturating_sub(songs) >= songs {
        return Ok(false);
    }
    // A library with many identically padded files would turn the size join
    // into an all-pairs comparison. The general matcher also indexes names.
    let crowded = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM items WHERE server=?1 AND kind=2 AND size>0 GROUP BY size HAVING count(*)>32)",
        [local], |r| r.get::<_, bool>(0),
    )?;
    if crowded {
        return Ok(false);
    }
    let Some(matched) = count_pairs(c, server, local, None, false)? else { return Ok(false) };
    if matched != songs.min(files) {
        return Ok(false);
    }
    c.execute("DELETE FROM copy_matches WHERE server=sid()", [])?;
    c.execute("DELETE FROM copy_rows WHERE server=sid()", [])?;
    if files > matched {
        c.execute(
            &format!("INSERT INTO copy_rows(server,item)
                SELECT sid(),f.rowid FROM items f WHERE f.server=?2 AND f.kind=2
                AND NOT EXISTS(SELECT 1 FROM items s WHERE s.server=?1 AND {PAIR})"),
            params![server, local],
        )?;
    }
    save(c, members, matched, files - matched, songs)
}

pub(super) fn complete(c: &Connection, members: &[CopyMember], n: u32) -> rusqlite::Result<()> {
    c.execute("DELETE FROM copy_matches WHERE server=sid()", [])?;
    c.execute("DELETE FROM copy_rows WHERE server=sid()", [])?;
    save(c, members, n, 0, n).map(drop)
}

// The exact same predicate proves the mapping at sync and resolves it in
// either direction at playback. Both lookups seek by ID, then by size.
const PAIR: &str = "s.kind=2 AND s.size>0
    AND f.kind=2 AND f.size>0 AND f.size=s.size
    AND coalesce(s.suffix,'')=coalesce(f.suffix,'') COLLATE NOCASE
    AND (s.music_brainz_id IS NULL OR f.music_brainz_id IS NULL
         OR s.music_brainz_id=f.music_brainz_id COLLATE NOCASE OR compatible_ids(s.music_brainz_id,f.music_brainz_id))
    AND (s.path=f.path AND length(trim(s.path,'/\\'))>0 OR same_leaf(s.path,f.path))";

pub(super) fn lookup(c: &Connection, view: &CopyView, source: &str, id: &str, reverse: bool) -> Option<crate::ItemKey> {
    let member = |device| view.members.iter().find(|m| m.device == device);
    let server = member(false)?;
    let local = member(true)?;
    let (from, to, target, key) = if reverse { (local, server, "s.id", "f.id") } else { (server, local, "f.id", "s.id") };
    if from.source.as_deref()? != source {
        return None;
    }
    let sql = format!("SELECT {target} FROM items s JOIN items f WHERE s.server=?1 AND f.server=?2 AND {PAIR} AND {key}=?3
        AND (SELECT value FROM kv WHERE server=?1 AND key=?4) IS ?5
        AND (SELECT value FROM kv WHERE server=?2 AND key=?4) IS ?6");
    let mut st = c.prepare_cached(&sql).ok()?;
    let id = st.query_row(params![server.source, local.source, id, db::SONG_REVISION, server.revision, local.revision], |r| r.get(0)).ok()?;
    Some(crate::ItemKey { source: to.source.clone(), id })
}

fn count_pairs(c: &Connection, server: &str, local: &str, after: Option<i64>, reverse: bool) -> rusqlite::Result<Option<u32>> {
    // A repeated song or file needs the full path scoring rules. Keep only
    // integer row IDs during verification, never write the pairs to disk.
    let rows = match (after, reverse) {
        (None, _) => "items s CROSS JOIN items f WHERE s.server=?1 AND f.server=?2",
        (Some(_), false) => "items s CROSS JOIN items f WHERE s.rowid>?3 AND +s.server=?1 AND f.server=?2",
        (Some(_), true) => "items f CROSS JOIN items s WHERE f.rowid>?3 AND +f.server=?2 AND s.server=?1",
    };
    let sql = format!("SELECT count(*), count(DISTINCT s.rowid), count(DISTINCT f.rowid) FROM {rows} AND {PAIR}");
    let unique = |r: &rusqlite::Row<'_>| {
        let n = r.get::<_, u32>(0)?;
        Ok((n == r.get::<_, u32>(1)? && n == r.get::<_, u32>(2)?).then_some(n))
    };
    match after {
        Some(row) => c.query_row(&sql, params![server, local, row], unique),
        None => c.query_row(&sql, params![server, local], unique),
    }
}

fn save(c: &Connection, members: &[CopyMember], matched: u32, extra: u32, songs: u32) -> rusqlite::Result<bool> {
    let view = CopyView { members: members.to_vec(), matched, extra, by_file: Some(songs) };
    db::kv_put(c, COPY_VIEW, &serde_json::to_string(&view).expect("copy view contains only plain data"))?;
    Ok(true)
}

/// Edits and deletions rotate the generation. Within a generation we can
/// visit only the rows inserted after the last successful match.
fn cursor(view: &CopyView, member: &CopyMember) -> Option<i64> {
    let old = view.members.iter().find(|m| m.device == member.device && m.source == member.source)?;
    if old.revision == member.revision {
        // No rows on this side are new, even if it predates append cursors.
        return Some(i64::MAX);
    }
    db::appended_after(old.revision.as_deref()?, member.revision.as_deref()?)
}

fn overlaps(c: &Connection, source: &str, after: i64, old: &str, through: i64) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM items f WHERE f.rowid>?1 AND +f.server=?2 AND f.kind=2 AND f.size>0
          AND EXISTS(SELECT 1 FROM items s WHERE s.server=?3 AND s.kind=2 AND s.size>0 AND s.size=f.size AND s.rowid<=?4))",
        params![after, source, old, through], |r| r.get(0),
    )
}

fn extend(c: &Connection, view: &CopyView, local: &str, server: &str, files: i64, songs: i64, members: &[CopyMember]) -> rusqlite::Result<bool> {
    let server_changed = members.iter().any(|m| !m.device && !view.members.contains(m));
    // A file arriving after the server can only claim a previously
    // unmatched song if it cannot displace an old file. A size collision
    // is enough reason to recheck the full join.
    if let Some(total) = view.by_file.filter(|&n| n > view.matched) {
        if view.extra != 0 || server_changed || overlaps(c, local, files, local, files)? {
            return Ok(false);
        }
        let added: u32 = c.query_row("SELECT count(*) FROM items WHERE rowid>?1 AND +server=?2 AND kind=2", params![files, local], |r| r.get(0))?;
        if count_pairs(c, server, local, Some(files), true)? != Some(added) {
            return Ok(false);
        }
        return save(c, members, view.matched + added, 0, total);
    }
    // A new file cannot tie an old song unless their sizes match.
    if overlaps(c, local, files, server, songs)? {
        return Ok(false);
    }
    let added = c.execute(
        "INSERT INTO copy_rows(server,item) SELECT sid(),rowid FROM items WHERE rowid>?1 AND +server=?2 AND kind=2",
        params![files, local],
    )?;
    let mut extra = view.extra + added as u32;
    let mut matched = view.matched;
    let mut total = matched;
    if server_changed {
        let new: u32 = c.query_row("SELECT count(*) FROM items WHERE rowid>?1 AND +server=?2 AND kind=2", params![songs, server], |r| r.get(0))?;
        let Some(paired) = count_pairs(c, server, local, Some(songs), false)? else { return Ok(false) };
        let claimed = c.execute(
            &format!("DELETE FROM copy_rows WHERE server=sid() AND item IN (
                SELECT f.rowid FROM items s CROSS JOIN items f WHERE s.rowid>?3 AND +s.server=?1 AND f.server=?2 AND {PAIR})"),
            params![server, local, songs],
        )?;
        // A file already taken by another server song cannot count twice.
        if claimed != paired as usize || paired > extra {
            return Ok(false);
        }
        matched += paired;
        extra -= paired;
        total += new;
    }
    if extra >= matched || (matched != total && extra > 0) {
        return Ok(false);
    }
    save(c, members, matched, extra, total)
}
