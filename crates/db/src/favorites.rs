//! Favorites kept on this device, for a profile whose account can't keep them: each item's record as
//! named MessagePack (enough to draw its row and open it), by kind and id, with when it was sealed. Not the search
//! index: nothing here is searched or synced.
//!
//! The profile's own playlists are sealed here too, as no Subsonic server can star a playlist. A
//! playlist needs no record: its seal marks it where its source lists it.

use nori_model::Starrable;
use rusqlite::{params, Connection};

use crate::ItemKind;

pub(crate) const TABLE: &str =
    "CREATE TABLE IF NOT EXISTS favorites_here(server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL, sealed_ms INTEGER NOT NULL, packed BLOB, unreadable BLOB, PRIMARY KEY(server, kind, id)) WITHOUT ROWID, STRICT;";

/// One favorite kept here.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Favorite {
    pub kind: Starrable,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "nori_pack::binary::optional", deserialize_with = "nori_pack::binary::read_optional")]
    packed: Option<Vec<u8>>,
    pub sealed_ms: i64,
}

impl Favorite {
    pub fn new(kind: Starrable, id: String, record: &impl serde::Serialize, sealed_ms: i64) -> rusqlite::Result<Self> {
        let packed = crate::pack(record)?;
        Ok(Self { kind, id, packed: Some(packed), sealed_ms })
    }

    pub fn playlist(id: String, sealed_ms: i64) -> Self {
        Self { kind: Starrable::Playlist, id, packed: None, sealed_ms }
    }

    pub fn record<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        nori_pack::from_slice(self.packed.as_deref()?).ok()
    }
}

impl rusqlite::types::FromSql for ItemKind {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        match v.as_i64()? {
            0 => Ok(ItemKind::Artist),
            1 => Ok(ItemKind::Album),
            2 => Ok(ItemKind::Song),
            n => Err(rusqlite::types::FromSqlError::OutOfRange(n)),
        }
    }
}

/// How `kind` is stored: an item's as the index keeps its kind ([`ItemKind`]), a playlist's after them.
fn code(kind: Starrable) -> i64 {
    match kind {
        Starrable::Artist => ItemKind::Artist as i64,
        Starrable::Album => ItemKind::Album as i64,
        Starrable::Song => ItemKind::Song as i64,
        Starrable::Playlist => 3,
    }
}

fn kind_of(r: &rusqlite::Row, from: usize) -> rusqlite::Result<Starrable> {
    Ok(match r.get::<_, i64>(from)? {
        0 => Starrable::Artist,
        1 => Starrable::Album,
        2 => Starrable::Song,
        3 => Starrable::Playlist,
        n => return Err(rusqlite::Error::FromSqlConversionFailure(from, rusqlite::types::Type::Integer, Box::new(rusqlite::types::FromSqlError::OutOfRange(n)))),
    })
}

fn favorite(r: &rusqlite::Row, from: usize) -> rusqlite::Result<Favorite> {
    Ok(Favorite { kind: kind_of(r, from)?, id: r.get(from + 1)?, packed: r.get(from + 2)?, sealed_ms: r.get(from + 3)? })
}

/// Opening a profile only needs the keys and dates, never the records.
pub fn seals(c: &Connection, mut visit: impl FnMut(Starrable, &str, i64)) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached("SELECT kind, id, sealed_ms FROM favorites_here WHERE server=sid() AND (packed IS NOT NULL OR kind=3)")?;
    let mut rows = st.query([])?;
    let mut bad = crate::Undecodable::new("favorites");
    while let Some(row) = rows.next()? {
        let read = || Ok((kind_of(row, 0)?, row.get_ref(1)?.as_str()?, row.get(2)?));
        if let Some((kind, id, ms)) = bad.kept(read())? {
            visit(kind, id, ms);
        }
    }
    Ok(())
}

/// This profile's favorites kept here, the newest sealed first.
pub fn favorites(c: &Connection) -> rusqlite::Result<Vec<Favorite>> {
    let mut st = c.prepare_cached("SELECT kind, id, packed, sealed_ms FROM favorites_here WHERE server=sid() ORDER BY sealed_ms DESC, id")?;
    crate::read_rows(&mut st, [], "favorites", &mut |r| favorite(r, 0))
}

/// Keeps `f` for this profile, replacing one of its kind and id.
pub fn keep(c: &Connection, f: &Favorite) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO favorites_here(server, kind, id, packed, sealed_ms) VALUES(sid(), ?1, ?2, ?3, ?4)")?.execute(params![code(f.kind), f.id, f.packed, f.sealed_ms])?;
    Ok(())
}

/// Drops this profile's favorite of `kind` and `id`; whether there was one.
pub fn drop(c: &Connection, kind: Starrable, id: &str) -> rusqlite::Result<bool> {
    Ok(c.prepare_cached("DELETE FROM favorites_here WHERE server=sid() AND kind=?1 AND id=?2")?.execute(params![code(kind), id])? > 0)
}

/// Every profile's favorites kept here, by profile id, for a backup.
pub fn every(c: &Connection) -> rusqlite::Result<Vec<(String, Favorite)>> {
    let mut st = c.prepare("SELECT server, kind, id, packed, sealed_ms FROM favorites_here WHERE packed IS NOT NULL OR kind=3 ORDER BY server, sealed_ms DESC, id")?;
    crate::read_rows(&mut st, [], "favorites", &mut |r| Ok((r.get(0)?, favorite(r, 1)?)))
}

/// Keeps a backup's favorites, each under its profile id; one kept here already stays as it is.
pub fn restore(c: &mut Connection, favorites: &[(String, Favorite)]) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    kept_beside(&tx, favorites)?;
    tx.commit()
}

/// Keeps `favorites`, each under its profile id, in the transaction `c` is in; one kept here already
/// stays as it is.
pub fn kept_beside(c: &Connection, favorites: &[(String, Favorite)]) -> rusqlite::Result<()> {
    let mut st = c.prepare("INSERT OR IGNORE INTO favorites_here(server, kind, id, packed, sealed_ms) VALUES(?1, ?2, ?3, ?4, ?5)")?;
    for (server, f) in favorites {
        st.execute(params![server, code(f.kind), f.id, f.packed, f.sealed_ms])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fav(kind: Starrable, id: &str, ms: i64) -> Favorite {
        Favorite::new(kind, id.into(), &std::collections::BTreeMap::from([("id", id)]), ms).unwrap()
    }

    /// Each profile keeps its own, the newest first; a kind and id is kept once, and the same id of
    /// another kind is another favorite.
    #[test]
    fn favorites_are_kept_per_profile() {
        let dir = nori_testdir::TempDir::new("db-favorites");
        let path = dir.join("f.db").to_string_lossy().into_owned();
        let a = crate::open(&path, "a").unwrap();
        let b = crate::open(&path, "b").unwrap();
        keep(&a, &fav(Starrable::Song, "s1", 1)).unwrap();
        keep(&a, &fav(Starrable::Album, "s1", 2)).unwrap();
        keep(&a, &fav(Starrable::Song, "s2", 3)).unwrap();
        keep(&a, &fav(Starrable::Song, "s1", 4)).unwrap();
        keep(&b, &fav(Starrable::Artist, "r1", 5)).unwrap();
        let ids = |c: &Connection| favorites(c).unwrap().into_iter().map(|f| (f.kind, f.id)).collect::<Vec<_>>();
        assert_eq!(ids(&a), [(Starrable::Song, "s1".into()), (Starrable::Song, "s2".into()), (Starrable::Album, "s1".into())]);
        assert_eq!(ids(&b), [(Starrable::Artist, "r1".into())]);
        assert!(drop(&a, Starrable::Song, "s1").unwrap());
        assert!(!drop(&a, Starrable::Song, "s1").unwrap(), "already gone");
        assert_eq!(ids(&a), [(Starrable::Song, "s2".into()), (Starrable::Album, "s1".into())]);
        crate::db_forget_server(path.clone(), "a".into()).unwrap();
        assert!(favorites(&a).unwrap().is_empty(), "a removed profile's go with it");
        assert_eq!(ids(&b).len(), 1);
    }

    /// A playlist sealed here is kept apart from an item of the same id, and a kind this nori doesn't
    /// know (a newer one's) is left out of the list rather than failing it.
    #[test]
    fn a_playlist_is_kept_beside_the_items() {
        let c = crate::open("", "a").unwrap();
        keep(&c, &Favorite::playlist("p1".into(), 2)).unwrap();
        keep(&c, &fav(Starrable::Song, "p1", 1)).unwrap();
        c.execute("INSERT INTO favorites_here(server, kind, id, packed, sealed_ms) VALUES('a', 9, 'later', NULL, 3)", []).unwrap();
        c.execute("INSERT INTO favorites_here(server, kind, id, unreadable, sealed_ms) VALUES('b', 2, 'broken', x'FF', 4)", []).unwrap();
        let backup: Vec<_> = every(&c).unwrap().into_iter().map(|(_, f)| f.kind).collect();
        assert_eq!(backup, [Starrable::Playlist, Starrable::Song], "only playlists can be backed up without a record");
        let kept: Vec<(Starrable, String)> = favorites(&c).unwrap().into_iter().map(|f| (f.kind, f.id)).collect();
        assert_eq!(kept, [(Starrable::Playlist, "p1".into()), (Starrable::Song, "p1".into())]);
        assert!(drop(&c, Starrable::Playlist, "p1").unwrap());
        assert_eq!(favorites(&c).unwrap().len(), 1, "the song stays");
    }

    /// A restore adds the backup's favorites beside those here and keeps one here as it is.
    #[test]
    fn a_restore_keeps_those_here() {
        let mut c = crate::open("", "a").unwrap();
        keep(&c, &fav(Starrable::Song, "s1", 9)).unwrap();
        restore(&mut c, &[("a".into(), fav(Starrable::Song, "s1", 1)), ("a".into(), fav(Starrable::Album, "l1", 2)), ("z".into(), fav(Starrable::Song, "s1", 3))]).unwrap();
        let all: Vec<(String, Starrable, i64)> = every(&c).unwrap().into_iter().map(|(s, f)| (s, f.kind, f.sealed_ms)).collect();
        assert_eq!(all, [("a".into(), Starrable::Song, 9), ("a".into(), Starrable::Album, 2), ("z".into(), Starrable::Song, 3)]);
    }
}
