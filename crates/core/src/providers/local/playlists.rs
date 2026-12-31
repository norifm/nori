//! A scan owns the file listing. The first edit takes a snapshot under the same id, so
//! existing links still open it. A null snapshot hides a file without deleting it.

use std::collections::BTreeMap;

use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::scan;
use crate::client::{Client, NetResult, Write};
use crate::transport::NetError;
use crate::{db, Core, Result};

#[derive(Serialize, Deserialize, Hash)]
pub(super) struct List {
    pub name: String,
    pub songs: Vec<String>,
}

fn scanned(c: &Connection) -> rusqlite::Result<impl Iterator<Item = (String, List)>> {
    let files: Vec<scan::Playlist> = db::kv_cached(c, scan::PLAYLISTS)?.unwrap_or_default();
    Ok(files.into_iter().map(|p| (p.id.unwrap_or_else(|| nori_local::playlist::id(&p.path)), List { name: p.name, songs: p.songs })))
}

const PREFIX: &str = "local_list/";

/// Read sid() once so it does not allocate a server string for every song.
fn indexed(c: &Connection) -> rusqlite::Result<impl FnMut(&str) -> rusqlite::Result<bool> + '_> {
    let server: String = c.prepare_cached("SELECT sid()")?.query_row([], |r| r.get(0))?;
    let mut st = c.prepare_cached("SELECT 1 FROM items WHERE server=?1 AND kind=2 AND id=?2")?;
    Ok(move |song: &str| st.exists([server.as_str(), song]))
}

/// A stored row is visible only while its file is indexed.
fn visible_rows<'a>(c: &'a Connection, list: &'a List) -> rusqlite::Result<impl Iterator<Item = rusqlite::Result<usize>> + 'a> {
    let mut exists = indexed(c)?;
    Ok(list.songs.iter().enumerate().filter_map(move |(i, song)| exists(song).map(|found| found.then_some(i)).transpose()))
}

/// Keeps what was changed of the playlist known as `then` under `now`.
pub(super) fn renamed(c: &Connection, then: &str, now: &str) -> rusqlite::Result<()> {
    c.execute("UPDATE OR IGNORE kv SET key=?2 WHERE server=sid() AND key=?1", [format!("{PREFIX}{then}"), format!("{PREFIX}{now}")]).map(drop)
}

pub(super) fn all(c: &Connection) -> Result<Vec<(String, List)>> {
    let mut st = c.prepare_cached("SELECT key, value FROM kv WHERE server=sid() AND key GLOB ?1")?;
    let mut rows = st.query([format!("{PREFIX}*")])?;
    let mut saved = BTreeMap::new();
    let mut decoded = db::Undecodable::new("local playlists");
    while let Some(row) = rows.next()? {
        let Some(key) = decoded.kept(row.get::<_, String>(0))? else { continue };
        // Even an unreadable edit hides its file here. Opening it directly must fail.
        let list = decoded.kept(db::unpack::<Option<List>>(row, 1))?.flatten();
        saved.insert(key[PREFIX.len()..].to_owned(), list);
    }
    let mut out = Vec::new();
    for (id, list) in scanned(c)? {
        if let Some(list) = saved.remove(&id).unwrap_or(Some(list)) {
            out.push((id, list));
        }
    }
    out.extend(saved.into_iter().filter_map(|(id, list)| Some((id, list?))));
    Ok(out)
}

pub(super) fn get(c: &Connection, id: &str) -> Result<Option<List>> {
    if let Some(edit) = db::kv_read::<Option<List>>(c, &format!("{PREFIX}{id}"))? {
        return Ok(edit);
    }
    Ok(scanned(c)?.find(|(key, _)| key == id).map(|(_, list)| list))
}

pub(super) fn write(core: &Core, change: Write) -> NetResult<()> {
    use Write::*;
    let mut db = core.db.lock();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let load = |id: &str| get(&tx, id)?.ok_or(NetError::PlaylistReadOnly);
    let checked = |songs: Vec<String>| {
        let mut exists = indexed(&tx)?;
        for song in &songs {
            if !exists(song)? { return Err(NetError::PlaylistReadOnly); }
        }
        Ok(songs)
    };
    let (id, mut list) = match change {
        CreatePlaylist { name, song_ids } => {
            let id: String = tx.query_row("SELECT 'local-new-' || lower(hex(randomblob(16)))", [], |r| r.get(0))?;
            (id, List { name, songs: checked(song_ids)? })
        }
        RenamePlaylist { id, name } => {
            let list = load(&id)?;
            (id, List { name, ..list })
        }
        AddToPlaylist { id, song_ids } => {
            let mut list = load(&id)?;
            list.songs.extend(checked(song_ids)?);
            (id, list)
        }
        ReplacePlaylist { id, song_ids } => {
            let list = load(&id)?;
            (id, List { songs: checked(song_ids)?, ..list })
        }
        RemoveFromPlaylist { id, index } => {
            let mut list = load(&id)?;
            // Stop at the first database error, including one before the requested row.
            let (_, row) = visible_rows(&tx, &list)?.enumerate().find(|(i, row)| *i == index as usize || row.is_err()).ok_or(NetError::PlaylistReadOnly)?;
            list.songs.remove(row?);
            (id, list)
        }
        DeletePlaylist { id } => {
            load(&id)?;
            let key = format!("{PREFIX}{id}");
            if id.starts_with("local-new-") {
                db::kv_delete(&tx, &key)?;
            } else {
                db::kv_store(&tx, &key, &None::<List>)?;
            }
            return Ok(tx.commit()?);
        }
        _ => return Err(super::nowhere("write")),
    };
    list.name = list.name.trim().to_owned();
    if list.name.is_empty() {
        return Err(NetError::PlaylistReadOnly);
    }
    save(tx, &format!("{PREFIX}{id}"), &list)
}

fn save(tx: rusqlite::Transaction<'_>, key: &str, list: &List) -> NetResult<()> {
    db::kv_store(&tx, key, list)?;
    Ok(tx.commit()?)
}

/// Check and edit the same snapshot. The user sees only indexed songs, so move the
/// corresponding stored entry without dropping unavailable files or merging repeats.
pub(crate) fn edit_row(client: &Client, id: &str, row: nori_remote::wire::PlaylistRow) -> NetResult<()> {
    let mut db = client.core.db.lock();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut list = get(&tx, id)?.ok_or(NetError::PlaylistChanged)?;
    let mut visible = Vec::with_capacity(list.songs.len());
    for row in visible_rows(&tx, &list)? {
        visible.push(row?);
    }
    if row.order != nori_remote::wire::PlaylistRow::order(visible.iter().map(|&i| list.songs[i].as_str())) {
        return Err(NetError::PlaylistChanged);
    }
    let position = |n: u32| visible.get(n as usize).copied().ok_or(NetError::PlaylistChanged);
    let from = position(row.from)?;
    let song = list.songs.remove(from);
    if let Some(to) = row.to {
        list.songs.insert(position(to)?, song);
    }
    save(tx, &format!("{PREFIX}{id}"), &list)
}
