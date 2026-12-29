//! A scan owns the file listing. The first edit takes a snapshot under the same id, so
//! existing links still open it. A null snapshot hides a file without deleting it.

use std::collections::BTreeMap;

use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::scan;
use crate::client::{Client, NetResult, Write};
use crate::transport::NetError;
use crate::{db, Core, CoreError, Result};

#[derive(Serialize, Deserialize, Hash)]
pub(super) struct List {
    pub name: String,
    pub songs: Vec<String>,
}

fn corrupt(e: serde_json::Error) -> CoreError {
    CoreError::Db { reason: format!("local playlist: {e}") }
}

fn scanned(c: &Connection) -> rusqlite::Result<impl Iterator<Item = (String, List)>> {
    let files: Vec<scan::Playlist> = db::kv_get(c, scan::PLAYLISTS)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    Ok(files.into_iter().map(|p| (p.id.unwrap_or_else(|| nori_local::playlist::id(&p.path)), List { name: p.name, songs: p.songs })))
}

const PREFIX: &str = "local_list/";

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
        // Even an unreadable edit hides the older playlist from the file.
        let list = saved.entry(key[PREFIX.len()..].to_owned()).or_default();
        let Some(value) = decoded.kept(row.get::<_, String>(1))? else { continue };
        *list = serde_json::from_str::<Option<List>>(&value).unwrap_or_else(|e| {
            crate::alog::info(&format!("local playlist left out: {e}"));
            None
        });
    }
    let mut out = Vec::new();
    for (id, list) in decoded.kept(scanned(c))?.into_iter().flatten() {
        if let Some(list) = saved.remove(&id).unwrap_or(Some(list)) {
            out.push((id, list));
        }
    }
    out.extend(saved.into_iter().filter_map(|(id, list)| Some((id, list?))));
    Ok(out)
}

pub(super) fn get(c: &Connection, id: &str) -> Result<Option<List>> {
    if let Some(value) = db::kv_get(c, &format!("{PREFIX}{id}"))? {
        return serde_json::from_str(&value).map_err(corrupt);
    }
    Ok(scanned(c)?.find(|(key, _)| key == id).map(|(_, list)| list))
}

pub(super) fn write(core: &Core, change: Write) -> NetResult<()> {
    use Write::*;
    let mut db = core.db.lock();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = match &change {
        CreatePlaylist { .. } => tx.query_row("SELECT 'local-new-' || lower(hex(randomblob(16)))", [], |r| r.get::<_, String>(0))?,
        AddToPlaylist { id, .. } | RemoveFromPlaylist { id, .. } | RenamePlaylist { id, .. } | ReplacePlaylist { id, .. } | DeletePlaylist { id } => id.clone(),
        _ => return Err(super::nowhere("write")),
    };
    let key = format!("{PREFIX}{id}");
    let mut list = if matches!(change, CreatePlaylist { .. }) {
        List { name: String::new(), songs: Vec::new() }
    } else {
        get(&tx, &id)?.ok_or(NetError::PlaylistReadOnly)?
    };
    if matches!(change, DeletePlaylist { .. }) {
        if id.starts_with("local-new-") {
            db::kv_delete(&tx, &key)?;
        } else {
            db::kv_put(&tx, &key, "null")?;
        }
        return Ok(tx.commit()?);
    }
    let mut exists = tx.prepare_cached("SELECT 1 FROM items WHERE server=sid() AND kind=2 AND id=?1")?;
    if let CreatePlaylist { song_ids, .. } | AddToPlaylist { song_ids, .. } | ReplacePlaylist { song_ids, .. } = &change {
        for song in song_ids {
            if !exists.exists([song])? {
                return Err(NetError::PlaylistReadOnly);
            }
        }
    }
    match change {
        CreatePlaylist { name, song_ids } => list = List { name, songs: song_ids },
        RenamePlaylist { name, .. } => list.name = name,
        AddToPlaylist { song_ids, .. } => list.songs.extend(song_ids),
        ReplacePlaylist { song_ids, .. } => list.songs = song_ids,
        RemoveFromPlaylist { index, .. } => {
            // The page skips files no longer indexed. Count only the rows it showed.
            let mut visible = 0;
            let mut remove = None;
            for (i, song) in list.songs.iter().enumerate() {
                if exists.exists([song])? {
                    if visible == index {
                        remove = Some(i);
                        break;
                    }
                    visible += 1;
                }
            }
            list.songs.remove(remove.ok_or(NetError::PlaylistReadOnly)?);
        }
        _ => unreachable!(),
    }
    drop(exists);
    list.name = list.name.trim().to_owned();
    if list.name.is_empty() {
        return Err(NetError::PlaylistReadOnly);
    }
    save(tx, &key, &list)
}

fn save(tx: rusqlite::Transaction<'_>, key: &str, list: &List) -> NetResult<()> {
    db::kv_put(&tx, key, &serde_json::to_string(list).expect("playlist is plain data"))?;
    Ok(tx.commit()?)
}

/// Check and edit the same snapshot. The user sees only indexed songs, so move the
/// corresponding stored entry without dropping unavailable files or merging repeats.
pub(crate) fn edit_row(client: &Client, id: &str, row: nori_remote::wire::PlaylistRow) -> NetResult<()> {
    let mut db = client.core.db.lock();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut list = get(&tx, id)?.ok_or(NetError::PlaylistChanged)?;
    let visible = {
        let mut st = tx.prepare_cached(
            "SELECT p.key FROM json_each(?1) p CROSS JOIN items i
             ON i.server=sid() AND i.kind=2 AND i.id=p.value ORDER BY p.key"
        )?;
        let ids = serde_json::to_string(&list.songs).expect("song ids are strings");
        let rows = st.query_map([ids], |r| r.get::<_, u32>(0).map(|pos| pos as usize))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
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
