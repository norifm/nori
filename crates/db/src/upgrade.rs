//! One-time upgrades of JSON records to columns. Library and download rows predate 0.8.

use nori_model::{Album, Artist, Song};
use rusqlite::types::Value;
use rusqlite::Connection;

use crate::items::{self, Item};
use crate::ItemKind;

/// Column checks read the connection's own copy of the schema. Once the write lock is held, a
/// statement brings it up to date with what another client upgraded meanwhile.
fn refresh_schema(c: &Connection) -> rusqlite::Result<()> {
    c.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
}

/// Keep row numbers and retry times. Playlist rows and Jellyfin writes used to be
/// JSON inside a form. Unreadable text stays in place and is never sent as an empty form.
pub(crate) fn pending(c: &mut Connection) -> rusqlite::Result<()> {
    let current = |c: &Connection| c.column_exists(None, c"pending", c"playlist");
    if current(c)? {
        return Ok(());
    }
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    refresh_schema(&tx)?;
    if current(&tx)? {
        return Ok(());
    }
    if !tx.column_exists(None, c"pending", c"queued_ms")? {
        tx.execute_batch("ALTER TABLE pending ADD COLUMN queued_ms INTEGER NOT NULL DEFAULT 0;
                          ALTER TABLE pending ADD COLUMN tries INTEGER NOT NULL DEFAULT 0;
                          ALTER TABLE pending ADD COLUMN tried_ms INTEGER NOT NULL DEFAULT 0;")?;
        tx.execute("UPDATE pending SET queued_ms=?1", [crate::now_ms()])?;
    }
    tx.execute_batch("ALTER TABLE pending ADD COLUMN playlist TEXT;")?;
    {
        let mut read = tx.prepare("SELECT rowid, endpoint, params FROM pending ORDER BY rowid")?;
        let mut rows = read.query([])?;
        let mut put = tx.prepare("UPDATE pending SET params=?2, playlist=?3 WHERE rowid=?1")?;
        while let Some(row) = rows.next()? {
            let Ok(form) = serde_json::from_slice::<Vec<(String, String)>>(row.get_ref(2)?.as_bytes()?) else { continue };
            let (params, playlist) = match row.get_ref(1)?.as_str()? {
                "nori:playlistRow" => {
                    let get = |key: &str| form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
                    let (Some(id), Some(edit)) = (get("playlistId"), get("row")) else { continue };
                    let Ok(edit) = serde_json::from_str::<nori_model::RowEdit>(edit) else { continue };
                    (crate::pack(&edit)?, Some(id))
                }
                "jellyfin:change" => {
                    let [(key, data)] = form.as_slice() else { continue };
                    if key != "write" { continue }
                    let Ok(write) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(data) else { continue };
                    (crate::pack(&write)?, None)
                }
                _ => (crate::pack(&form)?, None),
            };
            put.execute(rusqlite::params![row.get::<_, i64>(0)?, params, playlist])?;
        }
    }
    tx.commit()
}

/// Convert each profile's structured values once, leaving damaged rows and scalar text alone.
/// Page bodies are migrated when opened to avoid unpacking a whole offline library at startup.
pub(crate) fn records(c: &mut Connection) -> rusqlite::Result<()> {
    let current = |c: &Connection| c.pragma_query_value(None, "user_version", |r| Ok(r.get::<_, i64>(0)? >= 1));
    if current(c)? {
        return Ok(());
    }
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // A second client could have completed the upgrade while this connection waited to write.
    if current(&tx)? {
        return Ok(());
    }
    revisions(&tx)?;
    tx.create_scalar_function("pack_record", 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8, |ctx| {
        let bytes = ctx.get_raw(0).as_bytes()?;
        serde_json::from_slice::<serde_json::Value>(bytes).ok().as_ref().map(crate::pack).transpose()
    })?;
    tx.execute_batch(
        "UPDATE kv SET value=coalesce(pack_record(value),value) WHERE typeof(value)='text' AND
            (key IN ('indexed_playlists','queue_seen','queue_pushed','plugin_shelves','discover_learned',
                     'mix_draws','local_playlists','local_lists_unread','local_found','downloads.library')
             OR key GLOB 'queue_seen:*' OR key GLOB 'local_list/*' OR key GLOB 'jam_share:*');
         UPDATE local_files SET tags=coalesce(pack_record(tags),tags) WHERE typeof(tags)='text';
         PRAGMA user_version=1;"
    )?;
    tx.remove_function("pack_record", 1)?;
    genres(&tx)?;
    tx.commit()
}

/// All three tables share the song columns. Leave unreadable lists intact for recovery.
fn genres(c: &Connection) -> rusqlite::Result<()> {
    c.create_scalar_function("pack_genres", 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8, |ctx| {
        let bytes = ctx.get_raw(0).as_bytes()?;
        serde_json::from_slice::<Vec<String>>(bytes).ok().as_ref().map(crate::pack).transpose()
    })?;
    for table in ["items", "downloads", "stream_cached"] {
        c.execute(&format!("UPDATE {table} SET genres=coalesce(pack_genres(genres),genres) WHERE typeof(genres)='text'"), [])?;
    }
    c.remove_function("pack_genres", 1)
}

/// A saved view names the revisions it matched, which may already differ from the
/// live ones. Convert each independently so an offline pair is still valid only
/// if both sources are unchanged.
fn revisions(c: &Connection) -> rusqlite::Result<()> {
    #[derive(serde::Deserialize)]
    struct Revision {
        generation: String,
        previous: Option<i64>,
        first: i64,
        last: i64,
        totals: Option<crate::SongTotals>,
    }
    fn revision(bytes: &[u8]) -> Option<crate::SongRevision> {
        let old: Revision = serde_json::from_slice(bytes).ok()?;
        let generation = u128::from_str_radix(&old.generation, 16).ok()?;
        Some(crate::SongRevision { generation, previous: old.previous, first: old.first, last: old.last, totals: old.totals })
    }

    #[derive(serde::Deserialize)]
    struct Member {
        source: Option<String>,
        device: bool,
        revision: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct View {
        members: Vec<Member>,
        matched: u32,
        extra: u32,
        by_file: Option<u32>,
    }
    fn view(bytes: &[u8]) -> Option<items::CopyView> {
        let old: View = serde_json::from_slice(bytes).ok()?;
        let mut members = Vec::with_capacity(old.members.len());
        for m in old.members {
            let revision = match m.revision {
                Some(json) => Some(revision(json.as_bytes())?),
                None => None,
            };
            members.push(items::CopyMember { source: m.source, device: m.device, revision });
        }
        Some(items::CopyView { members, matched: old.matched, extra: old.extra, by_file: old.by_file })
    }

    c.create_scalar_function("pack_revision", 2, rusqlite::functions::FunctionFlags::SQLITE_UTF8, |ctx| {
        let bytes = ctx.get_raw(1).as_bytes()?;
        if ctx.get_raw(0).as_str()? == crate::SONG_REVISION {
            revision(bytes).as_ref().map(crate::pack_index).transpose()
        } else {
            view(bytes).as_ref().map(crate::pack_index).transpose()
        }
    })?;
    c.execute("UPDATE kv SET value=coalesce(pack_revision(key,value),value) WHERE key IN (?1,?2) AND typeof(value)='text'",
        [crate::SONG_REVISION, items::COPY_VIEW])?;
    c.remove_function("pack_revision", 2)
}

/// The queue is also opened by the settings migration, in its transaction and before any
/// profile has registered sid(). Check SQLite's schema cache before taking the write lock.
pub(crate) fn queue(c: &Connection) -> rusqlite::Result<()> {
    if c.table_exists(None, c"queue_place")? && c.column_exists(None, c"queue_songs", c"song_id")? {
        return Ok(());
    }
    let tx = c.is_autocommit().then(|| c.unchecked_transaction()).transpose()?;
    refresh_schema(c)?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS queue_place(server TEXT PRIMARY KEY, stamp TEXT, song_index INTEGER NOT NULL, position INTEGER NOT NULL) WITHOUT ROWID, STRICT;"
    )?;
    let json = c.column_exists(None, c"queue_songs", c"song")?;
    if json {
        c.execute_batch("ALTER TABLE queue_songs RENAME TO queue_songs_json;")?;
    }
    c.execute_batch(items::QUEUE_SONGS)?;
    if json {
        {
            let mut songs = c.prepare("SELECT server, id, CAST(song AS BLOB) FROM queue_songs_json")?;
            let mut rows = songs.query([])?;
            let mut put = items::QueueWriter::new(c)?;
            while let Some(row) = rows.next()? {
                let (Ok(server), Ok(id)) = (row.get_ref(0)?.as_str(), row.get::<_, u32>(1)) else { continue };
                let bytes = row.get_ref(2)?.as_blob()?;
                match serde_json::from_slice(bytes) {
                    Ok(song) => put.write(server, id, &song)?,
                    Err(_) => unreadable_song(c, server, id, bytes)?,
                }
            }
        }
        c.execute_batch("DROP TABLE queue_songs_json;")?;
    }
    queue_lists(c)?;
    // Leave unreadable entries in place.
    c.execute("DELETE FROM kv WHERE key='queue_place' AND server IN (SELECT server FROM queue_place)", [])?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

// Even a damaged last row counts toward the bound on the queue's length.
fn unreadable_song(c: &Connection, server: &str, id: u32, bytes: &[u8]) -> rusqlite::Result<()> {
    c.execute("INSERT OR REPLACE INTO queue_songs(server, id, unreadable) VALUES(?1, ?2, ?3)", rusqlite::params![server, id, bytes]).map(drop)
}

fn queue_lists(c: &Connection) -> rusqlite::Result<()> {
    #[derive(serde::Deserialize)]
    struct Place {
        index: u32,
        position: u64,
        stamp: Option<String>,
    }
    let mut packed = Vec::new();
    let mut entries = c.prepare("SELECT server, key, CAST(value AS BLOB) FROM kv WHERE key IN ('queue', 'queue_place', 'queue_previous', 'queue_previous_songs') AND typeof(value)='text'")?;
    let mut rows = entries.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(server) = row.get_ref(0)?.as_str() else { continue };
        let bytes = row.get_ref(2)?.as_blob()?;
        let key = row.get_ref(1)?.as_str()?;
        if key == "queue_place" {
            if let Ok(p) = serde_json::from_slice::<Place>(bytes) {
                c.execute("INSERT OR IGNORE INTO queue_place VALUES(?1, ?2, ?3, ?4)", rusqlite::params![server, p.stamp, p.index, p.position as i64])?;
            }
            continue;
        }
        // Keep unknown fields, including new kinds of page and filter.
        let Ok(mut list) = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(bytes) else { continue };
        // The previous queue keeps its songs in the list.
        let inline = key == "queue" && list.get("rows").and_then(|v| v.as_array()).is_none_or(Vec::is_empty);
        if inline && list.contains_key("songs") {
            let Some(serde_json::Value::Array(songs)) = list.remove("songs") else { continue };
            let mut put = items::QueueWriter::new(c)?;
            if !songs.is_empty() {
                list.insert("rows".into(), serde_json::json!([[0, songs.len()]]));
            }
            for (id, value) in (0..).zip(songs) {
                match <Song as serde::Deserialize>::deserialize(&value) {
                    Ok(song) => put.write(server, id, &song)?,
                    Err(_) => unreadable_song(c, server, id, value.to_string().as_bytes())?,
                }
            }
        }
        packed.push((server.to_owned(), key.to_owned(), crate::pack(&list)?));
    }
    for (server, key, data) in packed {
        c.execute("UPDATE kv SET value=?3 WHERE server=?1 AND key=?2", rusqlite::params![server, key, data])?;
    }
    Ok(())
}

/// The app opens favorites for backup and settings before opening any profile.
pub(crate) fn favorites(c: &Connection) -> rusqlite::Result<()> {
    if c.column_exists(None, c"favorites_here", c"packed")? {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    refresh_schema(&tx)?;
    let legacy = tx.column_exists(None, c"favorites_here", c"record")?;
    if legacy {
        tx.execute_batch("ALTER TABLE favorites_here RENAME TO favorites_json;")?;
    }
    tx.execute_batch(crate::favorites::TABLE)?;
    if legacy {
        repack(
            &tx,
            "SELECT server, kind, id, CAST(sealed_ms AS INTEGER), CAST(record AS BLOB) FROM favorites_json
             WHERE typeof(server)='text' AND typeof(kind)='integer' AND typeof(id)='text'",
            "INSERT INTO favorites_here(server, kind, id, sealed_ms, packed, unreadable) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        tx.execute_batch("DROP TABLE favorites_json;")?;
    }
    tx.commit()
}

const SMART: &str = "CREATE TABLE IF NOT EXISTS smart_playlists(
    server TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, updated_ms INTEGER NOT NULL,
    packed BLOB, unreadable BLOB, CHECK((packed IS NULL) = (unreadable IS NOT NULL)), PRIMARY KEY(server, id)) WITHOUT ROWID;";

const IMPORTS: &str = "CREATE TABLE IF NOT EXISTS imported_playlists(
    server TEXT NOT NULL, mixed INTEGER NOT NULL, id TEXT NOT NULL, link TEXT NOT NULL, checked_ms INTEGER NOT NULL,
    packed BLOB, unreadable BLOB, CHECK((packed IS NULL) = (unreadable IS NOT NULL)), PRIMARY KEY(server, mixed, id)) WITHOUT ROWID, STRICT;";

/// A group can be made from an older profile inside the settings transaction.
pub(crate) fn playlists(c: &Connection) -> rusqlite::Result<()> {
    if c.column_exists(None, c"mixed_playlist_songs", c"song_id")?
        && c.column_exists(None, c"imported_playlists", c"packed")?
        && c.column_exists(None, c"smart_playlists", c"packed")?
    {
        return Ok(());
    }
    let tx = c.is_autocommit().then(|| c.unchecked_transaction()).transpose()?;
    refresh_schema(c)?;
    let smart = c.column_exists(None, c"smart_playlists", c"json")?;
    if smart {
        c.execute_batch("ALTER TABLE smart_playlists RENAME TO smart_json;")?;
    }
    c.execute_batch(SMART)?;
    if smart {
        repack(
            c,
            "SELECT server, id, name, updated_ms, CAST(json AS BLOB) FROM smart_json",
            "INSERT INTO smart_playlists(server, id, name, updated_ms, packed, unreadable) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        c.execute_batch("DROP TABLE smart_json;")?;
    }
    let mixed = c.column_exists(None, c"mixed_playlist_songs", c"song")?;
    let imported = c.column_exists(None, c"imported_playlists", c"songs")?;
    if mixed {
        c.execute_batch("ALTER TABLE mixed_playlist_songs RENAME TO mixed_json;")?;
    }
    c.execute_batch(items::MIXED_SONGS)?;
    if mixed {
        {
            let mut songs = c.prepare("SELECT server, playlist, at, CAST(song AS BLOB) FROM mixed_json")?;
            let mut rows = songs.query([])?;
            let mut put = items::MixedWriter::new(c)?;
            while let Some(row) = rows.next()? {
                let (Ok(server), Ok(playlist), Ok(at)) = (row.get_ref(0)?.as_str(), row.get_ref(1)?.as_str(), row.get::<_, i64>(2)) else { continue };
                let bytes = row.get_ref(3)?.as_blob()?;
                match serde_json::from_slice(bytes) {
                    Ok(song) => put.write(server, playlist, at, &song)?,
                    Err(_) => {
                        c.execute("INSERT INTO mixed_playlist_songs(server, playlist, at, unreadable) VALUES(?1, ?2, ?3, ?4)", rusqlite::params![server, playlist, at, bytes])?;
                    }
                }
            }
        }
        c.execute_batch("DROP TABLE mixed_json;")?;
    }
    if imported {
        c.execute_batch("ALTER TABLE imported_playlists RENAME TO imported_json;")?;
    }
    c.execute_batch(IMPORTS)?;
    if imported {
        repack(
            c,
            "SELECT server, mixed, id, CAST(link AS TEXT), CAST(checked_ms AS INTEGER), CAST(songs AS BLOB) FROM imported_json
             WHERE typeof(server)='text' AND typeof(mixed)='integer' AND typeof(id)='text'",
            "INSERT INTO imported_playlists(server, mixed, id, link, checked_ms, packed, unreadable) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        c.execute_batch("DROP TABLE imported_json;")?;
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

/// Keep fields from newer versions too. Leave malformed bytes apart from the
/// packed data so an unreadable import never becomes an empty list on update.
fn repack(c: &Connection, select: &str, insert: &str) -> rusqlite::Result<()> {
    let mut read = c.prepare(select)?;
    let payload = read.column_count() - 1;
    let mut rows = read.query([])?;
    let mut put = c.prepare(insert)?;
    let mut buf = Vec::new();
    while let Some(row) = rows.next()? {
        for col in 0..payload {
            put.raw_bind_parameter(col + 1, rusqlite::types::ToSqlOutput::Borrowed(row.get_ref(col)?))?;
        }
        let bytes = row.get_ref(payload)?.as_blob()?;
        let packed = match serde_json::from_slice::<serde_json::Value>(bytes) {
            Ok(value) => {
                buf.clear();
                rmp_serde::encode::write_named(&mut buf, &value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                Some(&buf)
            }
            Err(_) => None,
        };
        put.raw_bind_parameter(payload + 1, packed)?;
        put.raw_bind_parameter(payload + 2, packed.is_none().then_some(bytes))?;
        put.raw_execute()?;
    }
    Ok(())
}

/// The library index: rowids kept, so the search index still points at its rows.
pub(crate) fn items(c: &Connection) -> rusqlite::Result<()> {
    if !has_json(c, "items")? {
        return Ok(());
    }
    pack_gain(c)?;
    c.create_scalar_function("natural_key", 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        Ok(ctx.get::<Option<String>>(0)?.map(|t| crate::natural_key(&t)))
    })?;
    let copy = |kind: ItemKind, cols: &[&str], sorted: &[&str]| {
        let keys: Vec<String> = sorted.iter().map(|c| format!("{c}_key")).collect();
        let key_values: Vec<String> = sorted.iter().map(|c| format!("natural_key({})", value(c))).collect();
        format!(
            "INSERT INTO items(rowid, server, kind, id, {}, {}) SELECT o.rowid, o.server, o.kind, o.id, {}, {} FROM items_json o WHERE o.kind={};",
            cols.join(", "),
            keys.join(", "),
            values(cols),
            key_values.join(", "),
            kind as i64
        )
    };
    let tx = c.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE items RENAME TO items_json;")?;
    // The old album sort expression and today's album_id lookup share a name.
    // Drop it only while replacing the JSON table, never on a normal profile open.
    for index in ["items_title", "items_by_artist", "items_album", "items_genre", "items_artist", "items_year", "items_duration", "items_created", "items_plays", "items_starred", "items_rated", "items_title_natural", "items_artist_natural", "items_album_natural"] {
        tx.execute_batch(&format!("DROP INDEX IF EXISTS {index};"))?;
    }
    tx.execute_batch(items::TABLE)?;
    tx.execute_batch(&copy(ItemKind::Song, Song::COLUMNS, Song::SORTED))?;
    tx.execute_batch(&copy(ItemKind::Album, Album::COLUMNS, Album::SORTED))?;
    tx.execute_batch(&copy(ItemKind::Artist, Artist::COLUMNS, Artist::SORTED))?;
    tx.execute_batch("DROP TABLE items_json;")?;
    tx.commit()
}

/// The downloads, each with the song it keeps.
pub(crate) fn downloads(c: &Connection) -> rusqlite::Result<()> {
    if !has_json(c, "downloads")? {
        return Ok(());
    }
    pack_gain(c)?;
    let tx = c.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE downloads RENAME TO downloads_json;")?;
    tx.execute_batch(items::DOWNLOADS)?;
    tx.execute_batch(&format!(
        "INSERT INTO downloads(server, id, ts, done, {}) SELECT o.server, o.id, o.ts, o.done, {} FROM downloads_json o; DROP TABLE downloads_json;",
        Song::COLUMNS.join(", "),
        values(Song::COLUMNS)
    ))?;
    tx.commit()
}

fn has_json(c: &Connection, table: &str) -> rusqlite::Result<bool> {
    Ok(crate::column_names(c, table)?.iter().any(|n| n == "json"))
}

/// The column values read from the old row `o`'s JSON, in `cols`' order.
fn values(cols: &[&str]) -> String {
    cols.iter().map(|c| value(c)).collect::<Vec<_>>().join(", ")
}

fn value(col: &str) -> String {
    // `o.json`: json_each has a hidden column of that name.
    let j = |path: &str| format!("json_extract(o.json, '$.{path}')");
    match col {
        // Written by nori's own serializer: booleans.
        "starred" | "is_external" | "is_compilation" => format!("coalesce({}, 0)", j(&camel(col))),
        "explicit_status" => format!("CASE {} WHEN 'clean' THEN 1 WHEN 'explicit' THEN 2 ELSE 0 END", j("explicitStatus")),
        "replay_gain" => {
            let f = |k: &str| j(&format!("replayGain.{k}"));
            format!("CASE WHEN {} IS NULL THEN NULL ELSE pack_gain({}, {}, {}, {}, {}, {}) END", j("replayGain"), f("trackGain"), f("albumGain"), f("trackPeak"), f("albumPeak"), f("baseGain"), f("fallbackGain"))
        }
        "artists" => "(SELECT group_concat(json_extract(value, '$.id') || char(31) || json_extract(value, '$.name'), char(30)) FROM json_each(o.json, '$.artists'))".to_string(),
        "release_types" => "(SELECT group_concat(value, char(30)) FROM json_each(o.json, '$.releaseTypes'))".to_string(),
        "moods" => "(SELECT group_concat(value, char(30)) FROM json_each(o.json, '$.moods'))".to_string(),
        "release_date" | "original_release_date" => {
            let part = |k: &str| j(&format!("{}.{k}", camel(col)));
            format!("{}*10000 + coalesce({}, 0)*100 + coalesce({}, 0)", part("year"), part("month"), part("day"))
        }
        _ => j(&camel(col)),
    }
}

/// A column's name as serde wrote it (camelCase).
fn camel(col: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for ch in col.chars() {
        if ch == '_' {
            up = true;
        } else if up {
            out.extend(ch.to_uppercase());
            up = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// `pack_gain(six gains)`: the replay gain blob [`items`] keeps, NaN for a missing one.
fn pack_gain(c: &Connection) -> rusqlite::Result<()> {
    c.create_scalar_function("pack_gain", 6, rusqlite::functions::FunctionFlags::SQLITE_UTF8, |ctx| {
        let mut out = Vec::with_capacity(24);
        for k in 0..6 {
            let v = match ctx.get::<Value>(k)? {
                Value::Real(f) => f as f32,
                Value::Integer(n) => n as f32,
                _ => f32::NAN,
            };
            out.extend(v.to_le_bytes());
        }
        Ok(out)
    })
}
