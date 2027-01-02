//! The live settings: loaded from the app database's `settings` table (one row per key), kept in memory
//! and written back on the background thread after each change.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nori_db as db;
use nori_db::background::Writer;
use nori_model::alog;
use parking_lot::{Mutex, RwLock};
use rusqlite::types::{FromSql, ToSqlOutput, Type, Value as SqlValue, ValueRef};
use rusqlite::{params, Connection, OptionalExtension, Statement, ToSql};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::settings::{ServerList, band_typed, band_with, save, set_band, BandField, set_by_name, set_level, EqLevel, PrefRecord, PrefValue, SettingChange, SoundBand, SoundError, SoundProfile, SoundSettings, StoredPrefs};

// Effect bits: what a settings change asks the player (or client) to apply again.
/// Which parts of the output chain may run, speed and pitch.
pub const APPLY_AUDIO: u32 = 1;
/// The ReplayGain volume.
pub const APPLY_GAIN: u32 = 2;
/// The transition plan for the playing song.
pub const REPLAN: u32 = 4;
/// The sound chain's values (bands, pre-amp, balance, crossfeed, limiter, effects).
pub const SOUND: u32 = 8;
/// The player's fades and high quality output.
pub const PLAYER: u32 = 16;
/// The stream cache's size limit, applied at once.
pub const CACHE_LIMIT: u32 = 32;
/// Whether a replaced queue is offered back (`Core::previous_offer_changed`).
pub const PREVIOUS_OFFER: u32 = 64;

/// `app_kv` key for the sound from before a bound device took over.
pub const LOOSE_SOUND: &str = "looseSound";
/// `app_kv` key for the outputs never offered a curve.
pub const QUIET: &str = "quietOutputs";
/// `app_kv` key for the profile that receives edits to the current sound.
pub const PLAYING_PROFILE: &str = "playingProfile";

/// Only writes that have not reached this database yet. A queued deletion shadows the old row too.
type AppWrites = Mutex<HashMap<&'static str, Arc<Option<SqlValue>>>>;

/// The open settings and the database they are kept in.
struct SettingsStore {
    db: Arc<Mutex<Connection>>,
    pending: Arc<AppWrites>,
    /// The database's path as asked for, and where it is: the in-memory database holding it for the
    /// run when it can't be written ([`db::repair`]).
    asked: String,
    at: String,
    /// Where the database's files are kept, for a repair while the app runs.
    files: Arc<dyn db::repair::Files>,
    /// The settings' [`Settings::writer`].
    writer: Writer,
    prefs: StoredPrefs,
    /// The output has changed, but the client hasn't applied its sound to `prefs` yet.
    loading_sound: Option<SoundSettings>,
    /// Missing profiles cannot authorize cleanup of their pictures, certificates or waiting plays.
    profiles_read: bool,
    /// Bumped per change; a queued write skips itself when a newer one is queued behind it.
    writes: Arc<AtomicU64>,
    /// The settings as this app last read or wrote them; a write changes only the keys that differ from
    /// them, so another app over the same database keeps its own changes.
    written: Arc<Mutex<StoredPrefs>>,
}

#[cfg(test)]
fn to_json(v: &PrefValue) -> String {
    use serde_json::json;
    match v {
        PrefValue::Flag { v } => json!({ "b": v }),
        PrefValue::Number { v } => json!({ "i": v }),
        PrefValue::Big { v } => json!({ "l": v }),
        PrefValue::Decimal { v } => json!({ "f": v }),
        PrefValue::Text { v } => json!({ "s": v }),
        PrefValue::Record { v } => {
            let old = match v.as_ref() {
                PrefRecord::Servers(servers) => Value::Array(servers.iter().map(crate::settings::server_json).collect()),
                PrefRecord::Support(s) => json!(s),
                PrefRecord::DownloadFolders(f) => json!([f.selected, f.previous]),
                PrefRecord::ListPrefs(m) => json!(m),
                PrefRecord::AutoDownloadLibraries(ids) => json!(ids),
            };
            json!({ "s": old.to_string() })
        }
    }.to_string()
}

fn from_json(text: &str) -> Option<PrefValue> {
    value_from(serde_json::from_str(text).ok()?)
}

fn value_from(v: Value) -> Option<PrefValue> {
    let Value::Object(o) = v else { return None };
    if o.len() != 1 {
        return None;
    }
    let (t, v) = o.into_iter().next()?;
    Some(match (t.as_str(), v) {
        ("b", Value::Bool(v)) => PrefValue::Flag { v },
        ("i", Value::Number(n)) => PrefValue::Number { v: n.as_i64()?.try_into().ok()? },
        ("l", Value::Number(n)) => PrefValue::Big { v: n.as_i64()? },
        ("f", Value::Number(n)) => decimal(n.as_f64()?)?,
        ("s", Value::String(v)) => PrefValue::Text { v },
        _ => return None,
    })
}

fn decimal(value: f64) -> Option<PrefValue> {
    let v = value as f32;
    v.is_finite().then_some(PrefValue::Decimal { v })
}

fn stored(row: &rusqlite::Row<'_>) -> rusqlite::Result<PrefValue> {
    let kind = row.get_ref(1)?.as_str()?;
    let data = row.get_ref(2)?;
    let invalid = || rusqlite::Error::InvalidColumnType(2, "data".into(), data.data_type());
    Ok(match (kind, data) {
        ("b", ValueRef::Integer(v @ (0 | 1))) => PrefValue::Flag { v: v == 1 },
        ("i", ValueRef::Integer(v)) => PrefValue::Number { v: v.try_into().map_err(|_| invalid())? },
        ("l", ValueRef::Integer(v)) => PrefValue::Big { v },
        ("f", ValueRef::Real(v)) => decimal(v).ok_or_else(invalid)?,
        ("s", ValueRef::Text(v)) => PrefValue::Text { v: std::str::from_utf8(v)?.into() },
        ("r", ValueRef::Blob(_)) => PrefValue::Record { v: Box::new(db::unpack::<PrefRecord>(row, 2)?.checked()) },
        _ => return Err(invalid()),
    })
}

fn read(c: &Connection) -> rusqlite::Result<HashMap<String, PrefValue>> {
    let mut st = c.prepare("SELECT key, kind, data FROM settings")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, stored(r)?)))?;
    let mut left = db::Undecodable::new("settings");
    let mut raw = HashMap::with_capacity(crate::settings::ROWS.len() + 3);
    for row in rows {
        if let Some((key, value)) = left.kept(row)? {
            raw.insert(key, value);
        }
    }
    Ok(raw)
}

/// Keep unreadable rows verbatim. Retrying or applying defaults to them on every launch could
/// hide the only copy of a profile from a later build able to read it.
fn read_old(c: &Connection, merges: &mut Vec<(String, Vec<String>)>) -> rusqlite::Result<HashMap<String, PrefValue>> {
    let mut st = c.prepare("SELECT key, value FROM old_settings")?;
    let mut rows = st.query([])?;
    let mut raw = HashMap::with_capacity(crate::settings::ROWS.len() + 3);
    let mut left = db::Undecodable::new("setting keys");
    while let Some(row) = rows.next()? {
        let Some(key) = left.kept(row.get::<_, String>(0))? else { continue };
        let data = row.get_ref(1)?;
        let value = data.as_str().ok().and_then(from_json).and_then(|v| crate::settings::upgrade_value(&key, v, merges));
        if let Some(value) = value {
            raw.insert(key, value);
        } else {
            c.execute("INSERT INTO settings(key, kind, data) VALUES(?1, 'unreadable', ?2)", params![key, ToSqlOutput::Borrowed(data)])?;
        }
    }
    Ok(raw)
}

/// Convert all generations of profiles once, regardless of the age of the other settings.
/// Leave unreadable values in place. Normal reads only accept packed sounds.
pub fn migrate_profiles(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    if !db::old_profiles(tx)? {
        return Ok(());
    }
    db::upgrade_profiles(tx)?;
    {
        let mut st = tx.prepare("SELECT name, json FROM old_profiles")?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(sound) = row.get_ref(1)?.as_str().ok().and_then(crate::settings::legacy_sound) {
                tx.execute("UPDATE profiles SET sound=?1 WHERE name=?2", params![db::pack(&sound)?, ToSqlOutput::Borrowed(row.get_ref(0)?)])?;
            }
        }
    }
    for key in [LOOSE_SOUND, QUIET] {
        let old = tx.query_row("SELECT value FROM app_kv WHERE key=?1", [key], |r| Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))).optional()?.flatten();
        let Some(old) = old else { continue };
        let packed = if key == LOOSE_SOUND {
            crate::settings::legacy_sound(&old).as_ref().map(db::pack)
        } else {
            serde_json::from_str::<Vec<String>>(&old).ok().as_ref().map(db::pack)
        };
        if let Some(bytes) = packed {
            tx.execute("UPDATE app_kv SET value=?1 WHERE key=?2", params![bytes?, key])?;
        }
    }
    tx.execute_batch("DROP TABLE old_profiles")
}

/// The same profile records are used by the core and backups.
pub fn read_sound_profiles(c: &Connection) -> rusqlite::Result<Vec<SoundProfile>> {
    let mut st = c.prepare_cached("SELECT name, sound, outputs FROM profiles ORDER BY name")?;
    let rows = st.query_map([], |r| Ok(SoundProfile {
        name: r.get(0)?,
        sound: db::unpack(r, 1)?,
        outputs: r.get::<_, String>(2)?.lines().filter(|l| !l.is_empty()).map(str::to_string).collect(),
    }))?;
    db::decoded(rows, "sound profiles")
}

pub fn write_sound_profile(c: &Connection, profile: &SoundProfile) -> rusqlite::Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO profiles(name, sound, outputs) VALUES(?1, ?2, ?3)")?
        .execute(params![profile.name, db::pack(&profile.sound)?, profile.outputs.join("\n")])?;
    Ok(())
}

/// Set once, before retiring the old LAN keys.
const MOVED_NOTICE: &str = "syncV2Notice";

/// Whether these settings could reach other devices without pairing: signed in to the same server, they
/// found each other while remote control was on, and left no other trace. It was on by default, so this
/// also counts those who never used it.
fn found_devices_by_account(p: &StoredPrefs) -> bool {
    p.remote_control && p.servers.iter().any(|s| s.kind == crate::settings::ServerKind::Subsonic)
}

/// Decides who is told that devices now pair (`by_account`: [`found_devices_by_account`]). Opening the old
/// pairing screen alone could create a LAN secret, so that says nothing.
fn migrate_pairings(tx: &Connection, by_account: bool) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO app_kv(key, value)
         SELECT ?1, CASE WHEN ?2 OR EXISTS (
             SELECT 1 FROM app_kv WHERE
               (key IN ('remoteHostedInvites', 'host.beforeJam') AND value <> '')
               OR (key = 'remotePaired' AND value LIKE '[{%')
         ) THEN 'due' ELSE 'seen' END",
        params![MOVED_NOTICE, by_account],
    )?;
    tx.execute("DELETE FROM app_kv WHERE key IN ('remotePaired', 'remoteLanSecret', 'movedNotice')", [])?;
    Ok(())
}

fn insert(st: &mut Statement<'_>, k: &str, value: &PrefValue) -> rusqlite::Result<()> {
    let bytes;
    let (kind, data): (&str, &dyn ToSql) = match value {
        PrefValue::Flag { v } => ("b", v),
        PrefValue::Number { v } => ("i", v),
        PrefValue::Big { v } => ("l", v),
        PrefValue::Decimal { v } => ("f", v),
        PrefValue::Text { v } => ("s", v),
        PrefValue::Record { v } => {
            bytes = db::pack(v)?;
            ("r", &bytes)
        }
    };
    st.execute(params![k, kind, data])?;
    Ok(())
}

/// Restore this run's settings after repair, preserving any unreadable rows from an upgrade.
fn write(c: &mut Connection, prefs: &StoredPrefs) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    // SQLite can clear the whole table at once when there are no rows to preserve.
    let unreadable: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM settings WHERE kind='unreadable')", [], |r| r.get(0))?;
    tx.execute(if unreadable { "DELETE FROM settings WHERE kind != 'unreadable'" } else { "DELETE FROM settings" }, [])?;
    put(&tx, &save(prefs))?;
    tx.commit()
}

/// Leave any unreadable rows set aside by the migration until their setting changes.
fn put(c: &Connection, values: &HashMap<String, PrefValue>) -> rusqlite::Result<()> {
    let mut st = c.prepare("INSERT INTO settings(key, kind, data) VALUES(?1, ?2, ?3) ON CONFLICT(key) DO NOTHING")?;
    for (k, v) in values {
        insert(&mut st, k, v)?;
    }
    Ok(())
}

/// Only encode changed fields. A quality spans two keys and the automatic preamp omits its key.
fn put_changes(c: &Connection, before: &StoredPrefs, after: &StoredPrefs) -> rusqlite::Result<()> {
    let (mut old, mut new) = (HashMap::new(), HashMap::new());
    for row in crate::settings::ROWS.iter().filter(|row| (row.changed)(before, after)) {
        (row.save)(before, &mut old);
        (row.save)(after, &mut new);
    }
    let mut put = c.prepare_cached("INSERT OR REPLACE INTO settings(key, kind, data) VALUES(?1, ?2, ?3)")?;
    for (k, v) in new.iter().filter(|(k, v)| old.get(*k) != Some(v)) {
        insert(&mut put, k, v)?;
    }
    for k in old.keys().filter(|k| !new.contains_key(*k)) {
        c.execute("DELETE FROM settings WHERE key=?1", [k])?;
    }
    Ok(())
}

fn write_changes(c: &mut Connection, before: &StoredPrefs, after: &StoredPrefs) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    put_changes(&tx, before, after)?;
    tx.commit()
}

fn unpacked<T: DeserializeOwned>(bytes: &[u8]) -> rusqlite::Result<T> {
    nori_pack::from_slice(bytes).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Blob, Box::new(e)))
}

/// What a change from `a` to `b` asks the player to apply again: each changed setting's effect bits, plus
/// [`APPLY_AUDIO`] when the sound chain starts or stops being needed.
fn effects(a: &StoredPrefs, b: &StoredPrefs) -> u32 {
    let chain = if a.sound_chain_on() != b.sound_chain_on() { APPLY_AUDIO } else { 0 };
    crate::settings::ROWS.iter().filter(|r| r.effect != 0 && (r.changed)(a, b)).fold(chain, |e, r| e | r.effect)
}

impl SettingsStore {
    #[cfg(test)]
    fn open(db_path: &str, writer: Writer) -> nori_model::Result<Self> {
        Self::over(db::open_app(db_path)?, db_path, db_path.into(), Arc::new(db::repair::Disk::default()), writer)
    }

    /// The settings in the app database `c`, asked for at `asked` and opened at `at` in `files`; the
    /// defaults are written the first time.
    fn over(mut c: Connection, asked: &str, at: String, files: Arc<dyn db::repair::Files>, writer: Writer) -> nori_model::Result<Self> {
        // The immediate transaction also serializes two apps opening the old database together.
        let tx = c.transaction()?;
        let old = db::upgrade_settings(&tx)?;
        db::repair::upgrade_notice(&tx)?;
        migrate_profiles(&tx)?;
        let mut merges = Vec::new();
        let raw = if old { read_old(&tx, &mut merges)? } else { read(&tx)? };
        let profiles_read = match raw.get("servers") {
            Some(PrefValue::Record { v }) => matches!(**v, PrefRecord::Servers(_)),
            Some(_) => false,
            None => !tx.query_row("SELECT EXISTS(SELECT 1 FROM settings WHERE key='servers')", [], |r| r.get::<_, bool>(0))?,
        };
        let mut prefs = crate::settings::load_with_groups(&raw, &merges);
        // Stored before the equalizer had a graphic mode: a saved profile with a parametric curve keeps
        // the parametric equalizer too. The choice is written at once.
        let chosen = raw.contains_key(crate::settings::EQ_MODE_KEY);
        if !raw.is_empty() && !chosen && read_sound_profiles(&tx)?.iter().any(|p| crate::settings::profile_parametric(&p.sound)) {
            prefs.eq_mode = crate::settings::EqMode::Parametric;
        }
        // A damaged mode is also absent from `raw`. It must not trigger a rewrite on every open.
        let missing_mode = !chosen && !tx.query_row("SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1)", [crate::settings::EQ_MODE_KEY], |r| r.get::<_, bool>(0))?;
        if missing_mode || crate::settings::legacy(&raw) || !merges.is_empty() || crate::settings::retired_keys(&raw) {
            if !old {
                let mut delete = tx.prepare("DELETE FROM settings WHERE key=?1")?;
                for key in raw.keys() {
                    delete.execute([key])?;
                }
            }
            put(&tx, &save(&prefs))?;
            // Pinned playlists are sealed on this device now, written with the settings that drop the pins.
            db::favorites::kept_beside(&tx, &pins_sealed(&crate::settings::pinned_playlists(&raw, &prefs.servers), db::now_ms()))?;
            // A profile that merged others in (1.2.1) is a group now: what it kept of listening goes with
            // it, written with the settings that make it one, so an upgrade that stops is made again whole.
            for (from, _) in merges {
                db::rows_grouped(&tx, &crate::settings::server_db_id(&from), &crate::settings::server_db_id(&crate::settings::group_of_merged(&from)))?;
            }
        } else if old {
            // Changing storage alone must not clamp values, fill missing keys, or drop unfamiliar ones.
            put(&tx, &raw)?;
        }
        // The relay moved. Change only its row, so the others stay as they were stored.
        if let Some(PrefValue::Text { v }) = raw.get("syncServer") {
            if nori_model::current_relay(v.trim()) != v.trim() {
                tx.execute("UPDATE settings SET data=?1 WHERE key='syncServer'", [nori_model::NORI_SERVER])?;
            }
        }
        if old || raw.is_empty() {
            // A repair may have recovered app_kv without the old settings table.
            migrate_removals(&tx)?;
        }
        if old {
            tx.execute_batch("DROP TABLE old_settings")?;
        }
        migrate_pairings(&tx, found_devices_by_account(&prefs))?;
        tx.commit()?;
        Ok(SettingsStore { db: Arc::new(Mutex::new(c)), pending: Arc::default(), asked: asked.into(), at, files, writer, loading_sound: None, profiles_read, written: Arc::new(Mutex::new(prefs.clone())), prefs, writes: Arc::new(AtomicU64::new(0)) })
    }

    /// Replaces the settings with what `make` makes of them and queues the write. Returns the effect
    /// bits, or None when nothing changed.
    fn edit(&mut self, make: impl FnOnce(&StoredPrefs) -> StoredPrefs) -> Option<u32> {
        let mut prefs = make(&self.prefs);
        if let Some(server) = &mut prefs.sync_server {
            nori_model::migrate_relay(server);
        }
        if prefs == self.prefs {
            return None;
        }
        // The client applied the device sound or a later sound edit superseded a canceled step.
        if self.loading_sound.is_some() && self.prefs.sound() != prefs.sound() {
            self.loading_sound = None;
        }
        let effect = effects(&self.prefs, &prefs);
        self.prefs = prefs;
        let (db, writes, written, prefs) = (self.db.clone(), self.writes.clone(), self.written.clone(), self.prefs.clone());
        let data_dir = self.data_dir();
        let n = writes.fetch_add(1, Ordering::SeqCst) + 1;
        self.writer.run(move || {
            // Checked under the lock: a write made at once ([`SettingsStore::write_now`]) holds it.
            let mut written = written.lock();
            if writes.load(Ordering::SeqCst) != n {
                return;
            }
            match write_changes(&mut db.lock(), &written, &prefs) {
                Ok(()) => {
                    // The pictures the written settings no longer name go once those that named them are replaced.
                    if let Some(dir) = &data_dir {
                        crate::pictures::forget_pictures(dir, &crate::pictures::pictures_dropped(&written.servers, &prefs.servers));
                    }
                    *written = prefs
                }
                Err(e) => alog::info(&format!("settings: could not write: {e}")),
            }
        });
        Some(effect)
    }

    /// The data directory, where the database is the file asked for: what an in-memory copy no longer
    /// names may still be named in the file.
    fn data_dir(&self) -> Option<std::path::PathBuf> {
        (self.at == self.asked).then(|| std::path::Path::new(&self.asked).parent().map(std::path::Path::to_path_buf)).flatten()
    }

    /// The saved profiles as `change` makes them, written now with what else changed here and is not
    /// written yet; nothing when `change` makes nothing (None). Nothing changes here when the write fails.
    fn profiles_written(&mut self, change: impl FnOnce(ServerList) -> Option<ServerList>) -> nori_model::Result<Option<ProfilesChanged>> {
        let before = ServerList { servers: self.prefs.servers.clone(), active_server_id: self.prefs.active_server_id.clone() };
        let Some(after) = change(before.clone()) else { return Ok(None) };
        let prefs = StoredPrefs { servers: after.servers, active_server_id: after.active_server_id, ..self.prefs.clone() };
        // Pairing a library in use creates and enters a group in one edit.
        // Never overwrite an existing group's own listening session.
        let creating = prefs.active_server().filter(|g| g.is_group() && g.members.contains(&before.active_server_id)
            && !before.servers.iter().any(|s| s.id == g.id)).map(|g| g.id.clone());
        let change = self.write_now(prefs, |tx| {
            if let Some(group) = creating {
                db::copy_group_queue(tx, &before.active_server_id, &group)?;
            }
            Ok(())
        })?;
        Ok(Some(ProfilesChanged { before, change }))
    }

    /// Publish the settings only once they and any accompanying rows have committed together.
    fn write_now(&mut self, prefs: StoredPrefs, beside: impl FnOnce(&Connection) -> rusqlite::Result<()>) -> nori_model::Result<SettingChange> {
        let mut written = self.written.lock();
        {
            let mut db = self.db.lock();
            let tx = db.transaction()?;
            beside(&tx)?;
            put_changes(&tx, &written, &prefs)?;
            tx.commit()?;
        }
        // A write queued before this one would write the settings it read.
        self.writes.fetch_add(1, Ordering::SeqCst);
        if let Some(dir) = self.data_dir() {
            // The superseded edit may name pictures that never reached the database.
            let mut dropped = crate::pictures::pictures_dropped(&written.servers, &prefs.servers);
            dropped.extend(crate::pictures::pictures_dropped(&self.prefs.servers, &prefs.servers));
            dropped.sort_unstable();
            dropped.dedup();
            crate::pictures::forget_pictures(&dir, &dropped);
        }
        *written = prefs.clone();
        let effect = effects(&self.prefs, &prefs);
        let server = prefs.active_server_id != self.prefs.active_server_id;
        self.prefs = prefs.clone();
        Ok(SettingChange { prefs, server, effect })
    }

    fn edit_sound(&mut self, sound: SoundSettings) -> Option<u32> {
        self.edit(|p| p.clone().with_sound(sound))
    }

    fn edit_band(&mut self, index: u32, asked: SoundBand) -> Option<(u32, SoundBand)> {
        let s = set_band(self.prefs.sound(), index, asked);
        let kept = *s.eq_bands.get(index as usize)?;
        Some((self.edit_sound(s)?, kept))
    }

    fn edit_graphic(&mut self, index: u32, gain_db: f32) -> Option<(u32, f32)> {
        let s = crate::settings::set_graphic(self.prefs.sound(), index, gain_db);
        let kept = *s.eq_graphic.get(index as usize)?;
        Some((self.edit_sound(s)?, kept))
    }

    fn edit_point(&mut self, index: u32, point: BandPoint) -> Option<u32> {
        if self.prefs.eq_mode == crate::settings::EqMode::Graphic {
            return self.edit_graphic(index, point.gain_db).map(|e| e.0);
        }
        let b = *self.prefs.eq_bands.get(index as usize)?;
        let freq = crate::dsp::band_moved(b.freq, point.pos);
        self.edit_band(index, crate::settings::band_from(point.kind, freq, point.gain_db, point.q, point.channel)).map(|e| e.0)
    }

    fn edit_typed(&mut self, index: u32, field: BandField, text: &str) -> Option<u32> {
        let v = band_typed(field, text.to_string())?;
        if self.prefs.eq_mode == crate::settings::EqMode::Graphic {
            return (field == BandField::Gain).then(|| self.edit_graphic(index, v)).flatten().map(|e| e.0);
        }
        let b = *self.prefs.eq_bands.get(index as usize)?;
        self.edit_band(index, band_with(b, field, v)).map(|e| e.0)
    }

    fn edit_level(&mut self, level: EqLevel, value: f32) -> Option<(u32, f32)> {
        let s = set_level(self.prefs.sound(), level, value);
        let kept = match level {
            EqLevel::Preamp => s.eq_preamp_db.unwrap_or(value),
            other => other.of(&s),
        };
        Some((self.edit_sound(s)?, kept))
    }

    /// Applies a change by name and keeps it; `SettingChange::server` tells the caller to push the
    /// active profile's network fields to its client too.
    fn edit_by_name(&mut self, name: &str, value: &str) -> Option<SettingChange> {
        let mut change = set_by_name(&self.prefs, name, value)?;
        change.effect = self.edit(|_| change.prefs.clone()).unwrap_or(0);
        Some(change)
    }

    fn sound_tool(&mut self, tool: SoundTool) -> Result<Option<SoundChange>, SoundError> {
        let sound = tool.apply(self.prefs.sound())?;
        Ok(self.edit_sound(sound.clone()).map(|effect| SoundChange { sound, effect }))
    }

    fn app_value<T: FromSql>(&self, key: &str) -> rusqlite::Result<Option<T>> {
        if let Some(value) = self.pending.lock().get(key).cloned() {
            return Ok(value.as_ref().as_ref().map(|v| T::column_result(v.into())).transpose()?);
        }
        self.db.lock().prepare_cached("SELECT value FROM app_kv WHERE key=?1")?.query_row([key], |r| r.get(0)).optional()
    }

    // Until the output changes, the playing profile's edits live in settings and the
    // sound for unbound outputs is set aside. Put both back in place in the copy only.
    fn backup_prefs(&self, sound_profiles: &mut [SoundProfile]) -> rusqlite::Result<StoredPrefs> {
        let prefs = match &self.loading_sound {
            Some(sound) => self.prefs.clone().with_sound(sound.clone()),
            None => self.prefs.clone(),
        };
        if !prefs.profile_per_output {
            return Ok(prefs);
        }
        if let Some(name) = self.app_value::<String>(PLAYING_PROFILE)? {
            if let Some(profile) = sound_profiles.iter_mut().find(|p| p.name == name) {
                profile.sound = prefs.sound();
            }
        }
        // Deleting the playing profile clears its name but leaves the speaker sound set aside.
        Ok(match self.app_value(LOOSE_SOUND)? {
            Some(SqlValue::Blob(sound)) => prefs.with_sound(unpacked(&sound)?),
            // Text is an old value the migration could not read.
            _ => prefs,
        })
    }
}

/// One app's settings. The platform shares them with the queue's session.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Settings {
    kept: RwLock<Option<SettingsStore>>,
    /// Prevents output changes while a backup reads or restores the current sound and its profile.
    output_change: Mutex<()>,
    /// Order transfer starts with a folder selection without holding the
    /// settings read lock while a download waits for a database writer.
    download_start: RwLock<()>,
    /// Where the settings' writes run, and other app database writes off the caller's thread.
    pub writer: Writer,
    /// What enabled plugins lay over the settings; never stored.
    layer: Mutex<crate::overrides::Layer>,
    /// Told the settings before and after each change, while a plugin hears of them.
    watch: RwLock<Option<Watch>>,
    /// What a repair a profile's core asked for kept in memory for the run, the file held open
    /// elsewhere ([`Settings::repair_now`]); the settings' own database doesn't have it.
    kept_in_memory: Mutex<Option<db::repair::Repair>>,
    /// Told after each change of the saved profiles, while profile sync runs.
    profiles_watch: RwLock<Option<ProfilesWatch>>,
    /// Told after AutoMix or autofill changed, while this device's remote tells others of them.
    modes_watch: RwLock<Option<ProfilesWatch>>,
    /// The pictures of profiles a browser handed.
    pictures: crate::pictures::Pictures,
}

/// See [`Settings::watch`].
pub type Watch = Arc<dyn Fn(&StoredPrefs, &StoredPrefs) + Send + Sync>;

/// See [`Settings::watch_profiles`].
pub type ProfilesWatch = Arc<dyn Fn() + Send + Sync>;

/// One backup snapshot. The server profiles identify the pictures and certificates to include.
pub struct BackupSettings {
    pub values: HashMap<String, PrefValue>,
    pub servers: Vec<crate::settings::SavedServer>,
    pub sound_profiles: Vec<SoundProfile>,
}

// A folder or a file name can itself contain a colon.
fn removal_prefix(folder: &str) -> String {
    format!("removeDownload:{}:{folder}:", folder.len())
}

/// Older releases quoted the folder as JSON. Leave malformed keys alone: they must never
/// cause a removal on a different drive.
fn migrate_removals(c: &Connection) -> rusqlite::Result<()> {
    let mut st = c.prepare(r#"SELECT key, value FROM app_kv WHERE key GLOB 'removeDownload:"*'"#)?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for (key, name) in db::decoded(rows, "deferred removals")? {
        let Some(quoted) = key.strip_prefix("removeDownload:").and_then(|s| s.strip_suffix(&name)).and_then(|s| s.strip_suffix(':')) else { continue };
        let Ok(folder) = serde_json::from_str::<String>(quoted) else { continue };
        if serde_json::to_string(&folder).as_deref().ok() != Some(quoted) {
            continue;
        }
        c.execute("UPDATE OR IGNORE app_kv SET key=?1 || value WHERE key=?2", params![removal_prefix(&folder), key])?;
    }
    Ok(())
}

impl Settings {
    pub fn with_download_folder<R>(&self, start: impl FnOnce(Option<&str>) -> R) -> R {
        let _starting = self.download_start.read();
        let folder = self.prefs(|p| p.download_folders.selected.clone());
        start(folder.as_deref())
    }

    fn change_removals(&self, folder: &str, names: &[String], sql: &str) -> nori_model::Result<()> {
        let Some(db) = self.app_db() else { return Ok(()) };
        let mut db = db.lock();
        let tx = db.transaction()?;
        let prefix = removal_prefix(folder);
        {
            let mut change = tx.prepare_cached(sql)?;
            for name in names {
                change.execute([&prefix, name])?;
            }
        }
        Ok(tx.commit()?)
    }

    /// What enabled plugins lay over the settings now: nothing while the switch turns every plugin off.
    pub fn layer(&self) -> crate::overrides::Layer {
        if self.with_prefs(|p| p.plugins_off) == Some(true) {
            return crate::overrides::Layer::default();
        }
        self.layer.lock().clone()
    }

    /// The plugin host's new layer; what it asks the player to apply again, as a settings change's effect.
    pub fn set_layer(&self, layer: crate::overrides::Layer) -> u32 {
        use crate::overrides::{effective, Tunables};
        let mut held = self.layer.lock();
        if *held == layer {
            return 0;
        }
        let (was, now) = (Tunables::with(&held.overrides), Tunables::with(&layer.overrides));
        let sound = |t: Tunables| Tunables { mix: Default::default(), ..t };
        let audio = if held.stages != layer.stages || held.preparing != layer.preparing || sound(was) != sound(now) { APPLY_AUDIO } else { 0 };
        let mix = if was.mix != now.mix { REPLAN } else { 0 };
        let settings = self.with_prefs(|p| effects(&effective(p, &held.overrides), &effective(p, &layer.overrides))).unwrap_or(0);
        *held = layer;
        audio | mix | settings
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Settings {
    /// A copy of the settings as the user set them, which the settings screens show and edits start
    /// from; None before they are open. What nori does reads [`Settings::effective`].
    pub fn current(&self) -> Option<StoredPrefs> {
        self.with_prefs(StoredPrefs::clone)
    }

    /// Commit the new location and the user's Move or Keep choice together.
    /// No file I/O starts until both can be recovered after a restart.
    pub fn select_download_folder(&self, path: &str, move_existing: bool) -> nori_model::Result<Option<SettingChange>> {
        self.writer.flush();
        let _changing = self.download_start.write();
        self.write(|kept| {
            let Some(store) = kept.as_mut().filter(|s| s.at == s.asked) else { return Ok(None) };
            let Some(change) = set_by_name(&store.prefs, "downloadFolder", path) else { return Ok(None) };
            store.write_now(change.prefs, |tx| {
                // App settings can open before the first profile creates the table.
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='downloads')", [], |r| r.get::<_, bool>(0))? {
                    if move_existing {
                        tx.execute("UPDATE downloads SET move_folder=?1 WHERE done=1 OR partial_folder IS NOT NULL", [path])?;
                    } else {
                        tx.execute("UPDATE downloads SET move_folder=NULL WHERE move_folder IS NOT NULL", [])?;
                    }
                }
                Ok(())
            }).map(Some)
        })
    }

    /// Before moving files, make sure the app can find both locations after a restart.
    pub fn download_location_saved(&self) -> bool {
        self.writer.flush();
        self.kept.read().as_ref().is_some_and(|s| s.at == s.asked && s.written.lock().download_folders == s.prefs.download_folders)
    }

    /// Downloads removed while their drive was absent. Only that drive's copies may go.
    pub fn pending_download_removals(&self, folder: &str) -> nori_model::Result<Vec<String>> {
        let Some(db) = self.app_db() else { return Ok(Vec::new()) };
        let db = db.lock();
        let mut rows = db.prepare_cached("SELECT value FROM app_kv WHERE key GLOB 'removeDownload:*' AND key = ?1 || value")?;
        let names = rows.query_map([removal_prefix(folder)], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Keep a batch until the client confirms that the files are gone.
    pub fn defer_download_removals(&self, folder: &str, names: Vec<String>) -> nori_model::Result<()> {
        self.change_removals(folder, &names, "INSERT OR IGNORE INTO app_kv(key, value) VALUES(?1 || ?2, ?2)")
    }

    pub fn downloads_deleted(&self, folder: &str, names: Vec<String>) -> nori_model::Result<()> {
        self.change_removals(folder, &names, "DELETE FROM app_kv WHERE key = ?1 || ?2")
    }

    /// Empty (the defaults) until [`Settings::open`].
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new() -> Arc<Settings> {
        Arc::default()
    }

    /// Opens the settings kept in the app database at `db_path` and makes them the live ones. A damaged
    /// database is repaired first, and one that can't be written is kept in memory for the run:
    /// [`Settings::repair`] says so.
    pub fn open(&self, db_path: &str) -> nori_model::Result<StoredPrefs> {
        self.open_in(db_path, Arc::new(db::repair::Disk::default()))
    }

    /// What the app database's repair did, for the client to show over every screen until the user
    /// closes it ([`Settings::repair_said`]), each start again until then; None when it needed none.
    pub fn repair(&self) -> Option<db::repair::Repair> {
        self.repair_notice().ok().flatten()
    }

    /// The saved profiles as the database has them, for what is removed for being named by none of them (a
    /// client certificate or picture no profile uses): a change kept here may not be written yet, or its
    /// write may have failed. None while these settings may not be the saved ones ([`Settings::saved`]).
    pub fn saved_servers(&self) -> Option<Vec<crate::settings::SavedServer>> {
        if !self.saved() {
            return None;
        }
        let saved: PrefRecord = self.app_db()?.lock().query_row("SELECT data FROM settings WHERE key='servers' AND kind='r'", [], |row| db::unpack(row, 0)).ok()?;
        match saved.checked() {
            PrefRecord::Servers(servers) => Some(servers),
            _ => None,
        }
    }

    /// The user closed what [`Settings::repair`] did. Showing it is not saying it: a notice another
    /// message replaced, or one on a screen the user never saw, has not been read.
    pub fn repair_said(&self) {
        *self.kept_in_memory.lock() = None;
        self.forget_app_value(db::repair::REPAIR_KEY);
    }

    /// The transitions as the planner plans them: the settings in effect, with AutoMix's limits
    /// plugins set; None before they are open.
    pub fn transition_prefs(&self) -> Option<nori_model::TransitionPrefs> {
        let mix = crate::overrides::Tunables::with(&self.layer().overrides).mix;
        self.with_effective(|p| mix.over(p.transition_prefs()))
    }

    /// A copy of the settings in effect: the user's with what the enabled plugins override laid over
    /// them; None before they are open.
    pub fn effective(&self) -> Option<StoredPrefs> {
        self.with_effective(StoredPrefs::clone)
    }

    /// Whether enabled plugins override some settings, also while every plugin is off; while none do,
    /// the settings in effect are the stored ones.
    pub fn overridden(&self) -> bool {
        !self.layer.lock().overrides.is_empty()
    }

    /// Moves what the app database's log holds into its file, after the writes queued, on their thread:
    /// a log lost or damaged later then takes nothing with it. Asked as the app leaves sight or quits,
    /// never on a timer; with nothing new in the log it writes nothing. The databases' cache goes too, read again
    /// from the file as it is needed. The caller waits for nothing, a repair holding the settings
    /// included: the database is found on the writes' thread.
    pub fn checkpoint(self: Arc<Self>) {
        let writer = self.writer.clone();
        writer.run(move || {
            let Some(db) = self.app_db() else { return };
            // Passive: it waits for no reader or writer, and moves what they let it: (busy, pages in the
            // log, pages moved).
            let moved = db.lock().query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| Ok((r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)));
            // SQLite as it is built here (ENABLE_MEMORY_MANAGEMENT) keeps one page cache for all connections: this
            // empties the open profile's too.
            if let Err(e) = db.lock().execute_batch("PRAGMA shrink_memory") {
                alog::info(&format!("db: the page cache stays: {e}"));
            }
            nori_audio::heap::give_memory_back();
            match moved {
                Ok((logged, moved)) if moved < logged => alog::info(&format!("db: a reader held {} of {logged} pages in the log", logged - moved)),
                Ok(_) => {}
                Err(e) => alog::info(&format!("db: the log stays as it is: {e}")),
            }
        });
    }

    /// Replaces the settings. Returns the effect bits; 0 when nothing changed or the settings are not open.
    pub fn put(&self, prefs: StoredPrefs) -> u32 {
        self.with_store(|s| s.edit(|_| prefs)).unwrap_or(0)
    }

    /// Applies a screen edit only if its saved profiles and selection are current. Sync may
    /// already have changed them while the notification is waiting for the UI thread. On
    /// None the client reads the current settings and reapplies just its edit.
    ///
    /// For an edit to the profiles themselves, pass the list shown before the edit in
    /// `before`. Other edits already carry the unchanged list in `prefs`.
    pub fn put_if_profiles(&self, prefs: StoredPrefs, before: Option<ServerList>) -> Option<u32> {
        self.with_store(|s| {
            let (servers, active) = match &before {
                Some(list) => (&list.servers, &list.active_server_id),
                None => (&prefs.servers, &prefs.active_server_id),
            };
            if *active != s.prefs.active_server_id || *servers != s.prefs.servers {
                return None;
            }
            Some(s.edit(|_| prefs).unwrap_or(0))
        })
    }

    /// Saved profile `id` moved into a group or out of every group, and the groups it empties, `agreed`,
    /// removed with it ([`crate::settings::servers_profile_placed`]), written at once over the profiles in
    /// the database ([`Settings::profiles_change`]). None when it moves nowhere there: the profiles changed
    /// since the user was asked. What the removed groups kept is forgotten only once this returns.
    pub fn profile_place(&self, id: String, to: crate::settings::ProfilePlace, agreed: Vec<String>) -> nori_model::Result<Option<ProfilesChanged>> {
        self.profiles_change(|list| crate::settings::servers_profile_placed(list, id, to, agreed))
    }

    /// Saved profile `id` removed ([`crate::settings::servers_removed`]), written at once over the profiles
    /// in the database ([`Settings::profiles_change`]); None when it isn't saved there. What it kept is
    /// forgotten only once this returns.
    pub fn profile_remove(&self, id: String) -> nori_model::Result<Option<ProfilesChanged>> {
        self.profiles_change(|list| list.servers.iter().any(|s| s.id == id).then(|| crate::settings::servers_removed(list, id)))
    }

    /// Applies an equalizer tool to the live settings. None when nothing changed or the settings are not
    /// open; an import without filters is an error.
    pub fn sound_tool(&self, tool: SoundTool) -> Result<Option<SoundChange>, SoundError> {
        self.write(|k| k.as_mut().map_or(Ok(None), |s| s.sound_tool(tool)))
    }
}

impl Settings {
    fn repair_notice(&self) -> rusqlite::Result<Option<db::repair::Repair>> {
        // Let go before the settings are read: a repair holds them as it keeps its copy's.
        if let Some(repair) = self.kept_in_memory.lock().clone() {
            return Ok(Some(repair));
        }
        let open = self.kept.read();
        let Some(store) = open.as_ref() else { return Ok(None) };
        // A pending dismissal takes effect immediately, before the writer reaches the database.
        if store.pending.lock().contains_key(db::repair::REPAIR_KEY) {
            return Ok(None);
        }
        let db = store.db.lock();
        db::repair::notice(&db)
    }

    /// Whether these are the saved settings: opened from the database asked for (or one in memory by
    /// design, which is all there is), and no repair lost them. A copy in memory of a file that wouldn't
    /// open, or what a repair read back of settings it lost, may lack profiles the saved ones have: nothing
    /// is removed for not being named in them.
    pub fn saved(&self) -> bool {
        // Each lock let go before the next is taken.
        let from_file = matches!(self.kept.read().as_ref(), Some(s) if s.at == s.asked && s.profiles_read);
        from_file && self.repair_notice().is_ok_and(|notice| notice.is_none_or(|r| r.saved && !r.lost.contains(&db::repair::UserData::Settings)))
    }

    /// [`Settings::open`] over `files`, where the platform keeps them.
    pub fn open_in(&self, db_path: &str, files: Arc<dyn db::repair::Files>) -> nori_model::Result<StoredPrefs> {
        let ready = db::repair::first(db_path, &*files)?;
        let store = match SettingsStore::over(ready.connection, db_path, ready.path, files.clone(), self.writer.clone()) {
            Ok(store) => store,
            Err(e) => {
                alog::info(&format!("settings: cannot open, kept in memory: {e}"));
                let ready = db::repair::unsaved(db_path, &*files)?;
                SettingsStore::over(ready.connection, db_path, ready.path, files, self.writer.clone())?
            }
        };
        let prefs = store.prefs.clone();
        self.write(|k| *k = Some(store));
        Ok(prefs)
    }

    /// A profile's core met damage in the app database asked for at `db_path` as it opened it: repaired
    /// now ([`db::repair::now`]), the settings' own connection closing for it and opening again on the
    /// repaired file, the settings of this run kept. Where another connection holds the file, what of it
    /// reads is copied into memory for the core instead, held open until the core has opened it, and the
    /// next start repairs the file.
    pub fn repair_now(&self, db_path: &str) -> nori_model::Result<Option<db::repair::Ready>> {
        self.repair_in(db_path, true)
    }

    /// Checks all of the app database at `db_path` where a read of an earlier run met damage, and repairs it when
    /// it is damaged ([`Settings::repair_now`]); held open elsewhere, it stays as it is until a start finds it
    /// free. The settings are held only for a repair, not while every page is read. Not for the main thread: a
    /// profile's core does this as it opens.
    pub fn check_marked(&self, db_path: &str) {
        // Several cores open together (a group's members): one checks, the rest find it done.
        static CHECKING: Mutex<()> = Mutex::new(());
        let _checking = CHECKING.lock();
        let files = match self.kept.read().as_ref() {
            Some(s) if s.asked == db_path && s.at == s.asked => s.files.clone(),
            Some(s) if s.asked == db_path => return,
            _ => Arc::new(db::repair::Disk::default()) as Arc<dyn db::repair::Files>,
        };
        if !db::repair::marked(db_path, &*files) || db::repair::sound(db_path, &*files) {
            return;
        }
        if let Err(e) = self.repair_in(db_path, false) {
            alog::info(&format!("db: not repaired: {e}"));
        }
    }

    /// Repairs the file at `db_path`; where another connection holds it, a copy in memory with `copy`, else None.
    fn repair_in(&self, db_path: &str, copy: bool) -> nori_model::Result<Option<db::repair::Ready>> {
        // The writes queued hold the connection.
        self.writer.flush();
        let copy = self.write(|kept| {
            let files = kept.as_ref().filter(|s| s.asked == db_path).map_or_else(|| Arc::new(db::repair::Disk::default()) as Arc<dyn db::repair::Files>, |s| s.files.clone());
            // Closed: a repair moves no file a connection holds.
            let ours = kept.take_if(|s| s.at == db_path).map(|SettingsStore { db, asked, writer, prefs, profiles_read, writes, written, .. }| {
                drop(db);
                (asked, writer, prefs, profiles_read, writes, written)
            });
            let moved = db::repair::now(db_path, &*files);
            if let Some((asked, writer, prefs, profiles_read, writes, written)) = ours {
                let opened = match &moved {
                    Ok(Some(ready)) => db::open_app(&ready.path).map(|c| (c, ready.path.clone())),
                    _ => db::open_app(db_path).map(|c| (c, db_path.to_string())),
                };
                let (mut c, at) = match opened {
                    Ok(opened) => opened,
                    Err(e) => {
                        alog::info(&format!("settings: cannot open again, kept in memory: {e}"));
                        let ready = db::repair::unsaved(db_path, &*files)?;
                        (ready.connection, ready.path)
                    }
                };
                if matches!(moved, Ok(Some(_))) {
                    // This run's settings, whatever of them the repair could not read back.
                    match write(&mut c, &prefs) {
                        Ok(()) => *written.lock() = prefs.clone(),
                        Err(e) => alog::info(&format!("settings: could not write: {e}")),
                    }
                }
                *kept = Some(SettingsStore { db: Arc::new(Mutex::new(c)), pending: Arc::default(), asked, at, files: files.clone(), writer, prefs, loading_sound: None, profiles_read, writes, written });
            }
            Ok::<_, rusqlite::Error>(match moved? {
                None if copy => Some(db::repair::unsaved(db_path, &*files)?),
                _ => None,
            })
        })?;
        // Kept once the settings are let go: no lock is taken while another is held.
        if let Some(copy) = &copy {
            let notice = db::repair::notice(&copy.connection)?;
            *self.kept_in_memory.lock() = notice;
        }
        Ok(copy)
    }

    /// Where the app database asked for at `db_path` is open: there, or in memory for the run.
    pub fn database(&self, db_path: &str) -> String {
        match self.kept.read().as_ref() {
            Some(s) if s.asked == db_path => s.at.clone(),
            _ => db_path.into(),
        }
    }

    /// Notify the watcher after releasing the settings lock.
    fn write<R>(&self, f: impl FnOnce(&mut Option<SettingsStore>) -> R) -> R {
        let watch = self.watch.read().clone();
        let profiles_watch = self.profiles_watch.read().clone();
        let modes_watch = self.modes_watch.read().clone();
        let modes = |k: &Option<SettingsStore>| k.as_ref().map(|s| (s.prefs.auto_mix, s.prefs.auto_fill));
        let mut k = self.kept.write();
        let modes_before = modes(&k);
        let before = watch.as_ref().and_then(|_| Some(k.as_ref()?.prefs.clone()));
        let servers_before = profiles_watch.as_ref().and_then(|_| Some(k.as_ref()?.prefs.servers.clone()));
        let r = f(&mut k);
        let after = before.as_ref().and_then(|_| Some(k.as_ref()?.prefs.clone()));
        let servers_changed = servers_before.is_some_and(|b| k.as_ref().is_some_and(|s| s.prefs.servers != b));
        let modes_changed = modes(&k) != modes_before;
        drop(k);
        if let Some(told) = modes_watch.filter(|_| modes_changed) {
            told();
        }
        if let (Some(watch), Some(before), Some(after)) = (watch, before, after) {
            if before != after {
                watch(&before, &after);
            }
        }
        if let Some(told) = profiles_watch.filter(|_| servers_changed) {
            told();
        }
        r
    }

    /// The saved profiles as `change` makes them, written at once with the changes queued here: None when
    /// `change` makes nothing of them, an error when the write failed (nothing changed). Before the settings
    /// are open, None.
    pub fn profiles_change(&self, change: impl FnOnce(ServerList) -> Option<ServerList>) -> nori_model::Result<Option<ProfilesChanged>> {
        // The writes queued go first, so none of them is written over what this writes.
        self.writer.flush();
        self.write(|k| k.as_mut().map_or(Ok(None), |s| s.profiles_written(change)))
    }

    /// Tells `watch` of every change from now on; None stops.
    pub fn watch(&self, watch: Option<Watch>) {
        *self.watch.write() = watch;
    }

    /// Tells `watch` after every change of the saved profiles from now on, on the changing thread; None
    /// stops.
    pub fn watch_profiles(&self, watch: Option<ProfilesWatch>) {
        *self.profiles_watch.write() = watch;
    }

    /// Tells `watch` after every change of AutoMix or autofill from now on, on the changing thread, in place
    /// of the one told before.
    pub fn watch_queue_modes(&self, watch: ProfilesWatch) {
        *self.modes_watch.write() = Some(watch);
    }

    fn with_store<R>(&self, f: impl FnOnce(&mut SettingsStore) -> Option<R>) -> Option<R> {
        self.write(|k| k.as_mut().and_then(f))
    }

    /// A value from the app database's `app_kv` table; None before the settings are open.
    pub fn app_value(&self, key: &str) -> Option<String> {
        self.kept.read().as_ref()?.app_value(key).ok().flatten()
    }

    /// Gives what the user did in profile `old` to `into`, which sync found to be the same account
    /// (`db::merge_server`). Whether `old` has to stay: it holds files, or the database cannot say.
    pub fn merge_profile(&self, old: &str, into: &str) -> bool {
        // A listen waiting on the writer still names the old profile.
        self.writer.flush();
        let Some(db) = self.app_db() else { return true };
        let merged = db::merge_server(&mut db.lock(), &crate::settings::server_db_id(old), &crate::settings::server_db_id(into));
        merged.unwrap_or_else(|e| {
            nori_model::alog::info(&format!("sync: a merged profile's data stays with it: {e}"));
            true
        })
    }

    /// Check for either format without loading the value.
    pub fn has_app_value(&self, key: &str) -> bool {
        let open = self.kept.read();
        let Some(store) = open.as_ref() else { return false };
        if let Some(value) = store.pending.lock().get(key) {
            return value.is_some();
        }
        let db = store.db.lock();
        db.query_row("SELECT EXISTS(SELECT 1 FROM app_kv WHERE key=?1)", [key], |r| r.get(0)).unwrap_or(false)
    }

    /// A packed record, including one still waiting for the writer.
    pub fn app_blob(&self, key: &str) -> Option<Vec<u8>> {
        self.kept.read().as_ref()?.app_value(key).ok().flatten()
    }

    /// Structured values used to be JSON text. Only migrate a record its owner could read.
    pub fn app_record<T: DeserializeOwned + Serialize>(&self, key: &'static str) -> rusqlite::Result<Option<T>> {
        self.app_record_from(key, |text| serde_json::from_str(text).ok())
    }

    /// A record whose old text also carried data outside the JSON.
    pub fn app_record_from<T: DeserializeOwned + Serialize>(&self, key: &'static str, legacy: impl FnOnce(&str) -> Option<T>) -> rusqlite::Result<Option<T>> {
        let open = self.kept.read();
        let Some(store) = open.as_ref() else { return Ok(None) };
        let old = |text: &str| legacy(text).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, "unreadable app record".into()));
        let pending = store.pending.lock().get(key).cloned();
        if let Some(value) = pending {
            let Some(value) = &*value else { return Ok(None) };
            if let SqlValue::Text(text) = value {
                return old(text).map(Some);
            }
            return unpacked(ValueRef::from(value).as_blob()?).map(Some);
        }
        let db = store.db.lock();
        let mut read = db.prepare_cached("SELECT value FROM app_kv WHERE key=?1")?;
        read.query_row([key], |row| {
            let ValueRef::Text(bytes) = row.get_ref(0)? else { return db::unpack(row, 0) };
            let text = std::str::from_utf8(bytes)?;
            let record = old(text)?;
            // A second app may have changed or removed the row since we read it.
            let saved = db::pack(&record).and_then(|packed| db.execute("UPDATE app_kv SET value=?1 WHERE key=?2 AND value=?3", params![packed, key, text]));
            if let Err(e) = saved {
                alog::info(&format!("{key}: could not migrate: {e}"));
            }
            Ok(record)
        }).optional()
    }

    /// The app database the settings were opened from, for other app-wide tables; None before it is open.
    pub fn app_db(&self) -> Option<Arc<Mutex<Connection>>> {
        self.kept.read().as_ref().map(|k| k.db.clone())
    }

    /// Stores an `app_kv` value on the background thread.
    pub fn keep_app_value(&self, key: &'static str, value: String) {
        self.set_app_value(key, Some(SqlValue::Text(value)));
    }

    pub fn keep_app_blob(&self, key: &'static str, value: Vec<u8>) {
        self.set_app_value(key, Some(SqlValue::Blob(value)));
    }

    pub fn keep_app_record(&self, key: &'static str, value: &(impl Serialize + ?Sized)) {
        match db::pack(value) {
            Ok(bytes) => self.keep_app_blob(key, bytes),
            Err(e) => alog::info(&format!("{key}: could not pack: {e}")),
        }
    }

    /// This device is owed its one notice after the update that made devices pair.
    pub fn moved_notice_due(&self) -> bool {
        self.app_value(MOVED_NOTICE).as_deref() == Some("due")
    }

    /// The user answered that notice.
    pub fn moved_notice_seen(&self) {
        self.keep_app_value(MOVED_NOTICE, "seen".into());
    }

    /// Removes an `app_kv` value on the background thread.
    pub fn forget_app_value(&self, key: &'static str) {
        self.set_app_value(key, None);
    }

    // Reopening a sync session can follow pairing immediately. Let readers see the new group
    // without waiting for the writer. Compare by identity so an older job cannot clear a later edit.
    fn set_app_value(&self, key: &'static str, value: Option<SqlValue>) {
        let open = self.kept.read();
        let Some(store) = open.as_ref() else { return };
        let (db, pending) = (store.db.clone(), store.pending.clone());
        let next = Arc::new(value);
        pending.lock().insert(key, next.clone());
        self.writer.run(move || {
            let current = |v: &Arc<Option<SqlValue>>| Arc::ptr_eq(v, &next);
            if !pending.lock().get(key).is_some_and(current) {
                return;
            }
            let result = match next.as_ref() {
                Some(value) => db.lock().execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", params![key, value]),
                None => db.lock().execute("DELETE FROM app_kv WHERE key=?1", [key]),
            };
            if let Err(e) = result {
                alog::info(&format!("{key}: could not write: {e}"));
                return;
            }
            let mut writes = pending.lock();
            if writes.get(key).is_some_and(current) {
                writes.remove(key);
            }
        });
    }

    /// One parametric band changed (`settings::set_band`): the effect bits and the band as kept (held in
    /// range); None when nothing changed.
    pub fn edit_band(&self, index: u32, asked: SoundBand) -> Option<(u32, SoundBand)> {
        self.with_store(|s| s.edit_band(index, asked))
    }

    /// One graphic slider changed (`settings::set_graphic`): the effect bits and the value as kept.
    pub fn edit_graphic(&self, index: u32, gain_db: f32) -> Option<(u32, f32)> {
        self.with_store(|s| s.edit_graphic(index, gain_db))
    }

    /// Band `index` as the equalizer's curve or its editor left it, in the mode the equalizer is in: the
    /// effect bits; None when nothing changed.
    pub fn edit_point(&self, index: u32, point: BandPoint) -> Option<u32> {
        self.with_store(|s| s.edit_point(index, point))
    }

    /// What was typed for `field` of band `index` (`settings::band_typed`), in the mode the equalizer is in
    /// (a graphic band has only its gain): the effect bits; None when it reads as nothing or changed nothing.
    pub fn edit_typed(&self, index: u32, field: BandField, text: &str) -> Option<u32> {
        self.with_store(|s| s.edit_typed(index, field, text))
    }

    /// A level slider changed (`settings::set_level`): the effect bits and the value as kept (held in
    /// range and snapped).
    pub fn edit_level(&self, level: EqLevel, value: f32) -> Option<(u32, f32)> {
        self.with_store(|s| s.edit_level(level, value))
    }

    /// A change by name (`settings::set_by_name`), kept, with the settings after it and the effect bits.
    /// None for an unknown name. Before the settings are open it is applied to the defaults and not kept.
    pub fn edit_by_name(&self, name: &str, value: &str) -> Option<SettingChange> {
        self.write(|k| match k.as_mut() {
            Some(s) => s.edit_by_name(name, value),
            None => set_by_name(&StoredPrefs::default(), name, value),
        })
    }

    /// The settings changed by `make` and kept, as a change by name is: None when nothing changed or the
    /// settings are not open.
    pub fn change(&self, make: impl FnOnce(&StoredPrefs) -> StoredPrefs) -> Option<SettingChange> {
        self.with_store(|s| {
            let effect = s.edit(make)?;
            Some(SettingChange { prefs: s.prefs.clone(), server: false, effect })
        })
    }

    /// Makes a local edit to the current settings and returns its result, or None before
    /// opening them. Sync can change profiles between `current` and `put`. Keep the edit
    /// in memory here and do any I/O or callbacks after it returns.
    pub fn update<R>(&self, edit: impl FnOnce(&mut StoredPrefs) -> R) -> Option<R> {
        self.with_store(|store| {
            let mut next = store.prefs.clone();
            let result = edit(&mut next);
            store.edit(|_| next);
            Some(result)
        })
    }

    /// Hold while switching, backing up or restoring the playing profile and its fallback.
    pub fn output_change(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.output_change.lock()
    }

    /// Android applies a device step after it returns over FFI. A backup in between must
    /// see the incoming sound with its profile, even if the client hasn't run yet.
    pub fn loading_sound(&self, sound: Option<&SoundSettings>) {
        if let Some(store) = self.kept.write().as_mut() {
            store.loading_sound = sound.filter(|s| **s != store.prefs.sound()).cloned();
        }
    }

    /// Read the settings and profiles together, including edits to the playing sound profile. Access
    /// granted on this device and where it downloads stay out.
    pub fn backed_up_profiles(&self) -> nori_model::Result<BackupSettings> {
        let (prefs, sound_profiles) = {
            let _change = self.output_change();
            let mut profiles = self.sound_profiles()?;
            let prefs = self.kept.read().as_ref().map(|s| s.backup_prefs(&mut profiles)).transpose()?.unwrap_or_default();
            (prefs, profiles)
        };
        let mut values = save(&prefs);
        for key in ["downloadFolders", "autoDownloadLibraries", "localApi"] {
            values.remove(key);
        }
        Ok(BackupSettings { values, servers: prefs.servers, sound_profiles })
    }

    /// Keep the profiles here beside the backup's (`settings::servers_restored`). `keep_pictures` keeps the
    /// pictures they show and names those it couldn't: a profile showing one of those shows its letter.
    /// Download choices and local API access stay as they are on this device. The sound profiles replace
    /// those of the same name in the same transaction as the settings.
    pub fn restore(&self, mut restored: StoredPrefs, sound_profiles: &[SoundProfile], keep_pictures: impl FnOnce(&[crate::settings::SavedServer]) -> Vec<String>) -> nori_model::Result<SettingChange> {
        restored.servers.iter_mut().for_each(crate::settings::SavedServer::check);
        let here = self.prefs(StoredPrefs::clone);
        let list = crate::settings::servers_restored(ServerList { servers: here.servers, active_server_id: here.active_server_id.clone() }, ServerList { servers: restored.servers, active_server_id: restored.active_server_id });
        let unkept = keep_pictures(&list.servers);
        let servers = list.servers.into_iter().map(|s| match &s.own_picture {
            Some(name) if unkept.contains(name) => crate::settings::profile_with_icon(s, crate::settings::ProfileIcon::Letter),
            _ => s,
        });
        let prefs = StoredPrefs { local_api: here.local_api, auto_download_libraries: here.auto_download_libraries, download_folders: here.download_folders, servers: servers.collect(), active_server_id: list.active_server_id, ..restored };
        let output = self.output_change();
        self.write(move |store| {
            // Release the output before notifying watchers.
            let _output = output;
            let s = store.as_mut().ok_or_else(|| nori_model::CoreError::Db { reason: "settings are not open".into() })?;
            // Restore replaces the playing sound before the next output change can save its edits.
            // During a pending device switch the settings still belong to the previous output.
            let edited = (s.prefs.profile_per_output && s.loading_sound.is_none()).then(|| s.prefs.sound());
            let change = s.write_now(prefs, |tx| {
                if let Some(sound) = edited {
                    tx.execute("UPDATE profiles SET sound=?1 WHERE name=(SELECT value FROM app_kv WHERE key=?2)", params![db::pack(&sound)?, PLAYING_PROFILE])?;
                }
                for p in sound_profiles {
                    write_sound_profile(tx, p)?;
                }
                // The next output must neither save the restored settings into the previous
                // profile nor bring back its old fallback sound.
                tx.execute("DELETE FROM app_kv WHERE key IN (?1, ?2)", [PLAYING_PROFILE, LOOSE_SOUND])?;
                Ok(())
            })?;
            s.loading_sound = None;
            Ok(change)
        })
    }

    /// The saved sound profiles, by name; none before the settings are open.
    pub fn sound_profiles(&self) -> nori_model::Result<Vec<SoundProfile>> {
        let Some(db) = self.app_db() else { return Ok(Vec::new()) };
        let connection = db.lock();
        Ok(read_sound_profiles(&connection)?)
    }

    /// The directory of the app database, which holds the app's other files (its client certificates);
    /// None before the settings are open, or with the database in memory.
    pub fn data_dir(&self) -> Option<std::path::PathBuf> {
        self.kept.read().as_ref().and_then(|k| std::path::Path::new(&k.asked).parent().map(std::path::Path::to_path_buf))
    }

    /// Where the pictures picked for profiles are. Taken before a change to the settings, not within one.
    pub fn pictures(&self) -> crate::pictures::Pictures {
        self.pictures.at(self.data_dir())
    }

    /// `f` applied to the settings as the user set them, without copying them; None before they are open.
    pub fn with_prefs<R>(&self, f: impl FnOnce(&StoredPrefs) -> R) -> Option<R> {
        self.kept.read().as_ref().map(|k| f(&k.prefs))
    }

    /// `f` applied to the settings as the user set them, or to the defaults before they are open.
    pub fn prefs<R>(&self, f: impl FnOnce(&StoredPrefs) -> R) -> R {
        match self.kept.read().as_ref() {
            Some(k) => f(&k.prefs),
            None => f(&StoredPrefs::default()),
        }
    }

    /// `f` applied to the settings in effect: the user's with what the enabled plugins override laid
    /// over them; None before they are open.
    pub fn with_effective<R>(&self, f: impl FnOnce(&StoredPrefs) -> R) -> Option<R> {
        let overrides = self.layer.lock().overrides.clone();
        self.with_prefs(|p| laid_over(p, &overrides, f))
    }

    /// `f` applied to the settings in effect, or to the defaults before they are open.
    pub fn in_effect<R>(&self, f: impl FnOnce(&StoredPrefs) -> R) -> R {
        let overrides = self.layer.lock().overrides.clone();
        self.prefs(|p| laid_over(p, &overrides, f))
    }
}

/// `f` applied to `stored` with `overrides` laid over it, copied only when there are some.
fn laid_over<R>(stored: &StoredPrefs, overrides: &[(String, String)], f: impl FnOnce(&StoredPrefs) -> R) -> R {
    if stored.plugins_off || overrides.is_empty() {
        return f(stored);
    }
    f(&crate::overrides::effective(stored, overrides))
}

/// Old JSON backups wrapped each setting in an object tagged with its type.
pub fn legacy_settings(backed: serde_json::Map<String, Value>) -> HashMap<String, PrefValue> {
    backed.into_iter().filter_map(|(k, v)| Some((k, value_from(v)?))).collect()
}

/// `pins` as playlists sealed on this device, each under the profile that keeps it, in their order: the
/// first sealed last, at `now`, so it leads the Favorite order as it led the pins.
pub fn pins_sealed(pins: &[nori_model::ItemKey], now: i64) -> Vec<(String, db::favorites::Favorite)> {
    pins.iter()
        .zip(0..)
        .filter_map(|(pin, at)| {
            let profile = crate::settings::server_db_id(pin.source.as_deref()?);
            Some((profile, db::favorites::Favorite::playlist(pin.id.clone(), now - at)))
        })
        .collect()
}

/// An equalizer screen tool (sliders are [`Settings::edit_band`] and [`Settings::edit_level`]).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SoundTool {
    Preset { preset: nori_model::NamedPreset },
    AutoPreamp { automatic: bool },
    /// A peaking band at `freq`, `gain_db`, after the others.
    AddBand { freq: f32, gain_db: f32 },
    RemoveBand { index: u32 },
    ResetBands,
    /// AutoEQ "ParametricEQ.txt" or Equalizer APO text.
    Import { text: String },
}

/// The sound after a [`SoundTool`], and the effect bits.
/// A change to the saved profiles written at once ([`Settings::profiles_change`]): the profiles in the
/// database it started from, and the settings after it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfilesChanged {
    pub before: ServerList,
    pub change: SettingChange,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SoundChange {
    pub sound: SoundSettings,
    pub effect: u32,
}

impl SoundTool {
    fn apply(self, s: SoundSettings) -> Result<SoundSettings, SoundError> {
        use crate::settings as st;
        Ok(match self {
            SoundTool::Preset { preset } => st::apply_preset(s, &preset),
            SoundTool::AutoPreamp { automatic } => st::set_auto_preamp(s, automatic),
            SoundTool::AddBand { freq, gain_db } => st::add_band(s, freq, gain_db),
            SoundTool::RemoveBand { index } => st::remove_band(s, index),
            SoundTool::ResetBands => st::eq_reset_bands(s),
            SoundTool::Import { text } => st::import(s, &text)?,
        })
    }
}

/// A band's point on the equalizer's curve and its editor: `pos` across the curve (0..1, which a graphic
/// band ignores), its gain, Q, and `EqKind` and `BandChannel` ordinals (which only a parametric band has).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandPoint {
    pub pos: f32,
    pub gain_db: f32,
    pub q: f32,
    pub kind: i32,
    pub channel: i32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{band_from, backup_sound, load, AutoFillKind, CompressorPreset, EqMode, GainMode, HeadphoneSound, Level, SavedServer, ThemeMode, EQ_MODE_KEY, EQ_RANGES};

    fn open(dir: &nori_testdir::TempDir) -> SettingsStore {
        SettingsStore::open(&dir.join("nori.db").display().to_string(), Writer::default()).unwrap()
    }

    #[test]
    fn deferred_removals_survive_a_restart_and_only_apply_to_their_drive() {
        let dir = nori_testdir::TempDir::new("download-removals");
        let open = || {
            let settings = Settings::new();
            settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
            settings
        };
        {
            let c = db::open_app(&dir.join("app.db").to_string_lossy()).unwrap();
            old_table(&c, &save(&StoredPrefs::default()));
            c.execute_batch(r#"INSERT INTO app_kv VALUES('removeDownload:"/old:音":a:b', 'a:b'), ('removeDownload:"/card":other', 'bad')"#).unwrap();
        }
        let settings = open();
        assert_eq!(settings.pending_download_removals("/old:音").unwrap(), ["a:b"]);
        settings.downloads_deleted("/old:音", vec!["a:b".into()]).unwrap();
        settings.defer_download_removals("/card", vec!["a".into(), "b".into()]).unwrap();
        settings.defer_download_removals("/card:2", vec!["b".into()]).unwrap();
        settings.downloads_deleted("/card", vec!["b".into()]).unwrap();
        drop(settings);
        let reopened = open();
        assert!(reopened.pending_download_removals("/old:音").unwrap().is_empty());
        assert_eq!(reopened.pending_download_removals("/card").unwrap(), ["a"]);
        assert_eq!(reopened.pending_download_removals("/card:2").unwrap(), ["b"]);
    }

    #[test]
    fn download_folders_and_local_api_access_stay_on_this_device() {
        let dir = nori_testdir::TempDir::new("download-folders");
        let settings = Settings::new();
        settings.open(&dir.path().join("prefs").to_string_lossy()).unwrap();
        let music = dir.path().join("music").to_string_lossy().into_owned();
        let card = dir.path().join("card").to_string_lossy().into_owned();
        let change = |path: &str| settings.edit_by_name("downloadFolder", path).expect("a download folder");
        change(&music);
        change(&card);
        change("");
        settings.edit_by_name("localApi", "true").unwrap();
        settings.update(|p| p.auto_download_libraries.push("here".into()));
        let mut saved = settings.backed_up_profiles().unwrap().values;
        assert!(!saved.contains_key("autoDownloadLibraries"));
        assert!(!saved.contains_key("downloadFolders"));
        assert!(!saved.contains_key("localApi"));
        settings.edit_by_name("localApi", "false").unwrap();
        saved.insert("localApi".into(), PrefValue::Flag { v: true });
        assert!(settings.edit_by_name("downloadFolder", "relative").is_none());
        let again = change(&card).prefs;
        assert_eq!(again.download_folders.previous, [music]);
        assert_eq!(again.download_folders.selected, Some(card));
        let restored = settings.restore(load(&saved), &[], |_| Vec::new()).unwrap();
        assert_eq!(restored.prefs, again);
    }

    #[test]
    fn round_trips() {
        for v in [
            PrefValue::Flag { v: true },
            PrefValue::Number { v: -3 },
            PrefValue::Big { v: 1 << 40 },
            PrefValue::Decimal { v: 0.1 },
            PrefValue::Text { v: "x\"y".into() },
        ] {
            assert_eq!(from_json(&to_json(&v)), Some(v));
        }

        // Saved settings load back.
        let dir = nori_testdir::TempDir::new("settings");
        let s = open(&dir);
        assert_eq!(s.prefs, StoredPrefs::default());
        write(&mut s.db.lock(), &StoredPrefs { crossfade_sec: 4, ..s.prefs.clone() }).unwrap();
        drop(s);
        assert_eq!(open(&dir).prefs.crossfade_sec, 4);
    }

    #[test]
    fn legacy_relay_is_migrated_on_open() {
        let old = "https://sync.norifm.com/";
        let current = "https://sync.nori.fm";
        let mut raw = save(&StoredPrefs::default());
        raw.insert("syncServer".into(), PrefValue::Text { v: old.into() });
        let (prefs, saved) = open_old("settings-relay", &raw);
        assert_eq!(prefs.sync_server.as_deref(), Some(current));
        assert_eq!(saved["syncServer"], PrefValue::Text { v: current.into() });
    }

    #[test]
    fn a_profile_change_that_cant_be_written_changes_nothing() {
        let dir = nori_testdir::TempDir::new("settings-profiles-unwritten");
        let a = Settings::default();
        a.open(&dir.join("nori.db").display().to_string()).unwrap();
        let g = SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, members: vec!["m".into()], ..SavedServer::default() };
        a.put(StoredPrefs { servers: vec![g, SavedServer { id: "m".into(), ..SavedServer::default() }], ..StoredPrefs::default() });
        a.writer.flush();
        let before = a.current().unwrap();
        a.app_db().unwrap().lock().execute("DROP TABLE settings", []).unwrap();
        assert!(a.profile_remove("g".into()).is_err());
        assert_eq!(a.current().unwrap(), before);
    }

    #[test]
    fn a_profile_merge_takes_a_listen_waiting_to_be_written() {
        let dir = nori_testdir::TempDir::new("merge-listens");
        let path = dir.join("nori.db").display().to_string();
        let settings = Settings { writer: Writer::held(), ..Settings::default() };
        settings.open(&path).unwrap();
        let old = db::open(&path, "other").unwrap();
        settings.writer.run(move || {
            old.execute("INSERT INTO plays VALUES(NULL,sid(),'song',1,1,1,1,0,0,0)", []).unwrap();
        });
        assert!(!settings.merge_profile("other", "home"));
        settings.writer.flush();
        let db = settings.app_db().unwrap();
        assert_eq!(db.lock().query_row("SELECT server FROM plays", [], |r| r.get::<_, String>(0)).unwrap(), "home");
    }

    #[test]
    fn a_write_queued_before_a_profile_change_doesnt_undo_it() {
        let dir = nori_testdir::TempDir::new("settings-profiles-queued");
        let path = dir.join("nori.db").display().to_string();
        let s = Settings { writer: Writer::held(), ..Settings::default() };
        s.open(&path).unwrap();
        s.put(StoredPrefs { servers: vec![SavedServer { id: "a".into(), ..SavedServer::default() }], crossfade_sec: 3, ..StoredPrefs::default() });
        s.profile_remove("a".into()).unwrap().unwrap();
        s.writer.flush();
        let kept = Settings::default().open(&path).unwrap();
        assert_eq!((kept.servers.len(), kept.crossfade_sec), (0, 3));
    }

    #[test]
    fn a_backup_reports_an_unreadable_speaker_fallback() {
        let dir = nori_testdir::TempDir::new("settings-backup-sound");
        let s = Settings::default();
        let prefs = s.open(&dir.join("nori.db").display().to_string()).unwrap();
        s.put(StoredPrefs { profile_per_output: true, ..prefs });
        let db = s.app_db().unwrap();
        write_sound_profile(&db.lock(), &SoundProfile { name: "Warm".into(), sound: StoredPrefs::default().sound(), outputs: Vec::new() }).unwrap();
        db.lock().execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, 'Warm'), (?2, x'ff')", [PLAYING_PROFILE, LOOSE_SOUND]).unwrap();
        assert!(s.backed_up_profiles().is_err());
    }

    #[test]
    fn pending_app_values_belong_to_the_open_database() {
        let dir = nori_testdir::TempDir::new("settings-pending");
        let path = dir.join("nori.db").display().to_string();
        let s = Settings { writer: Writer::held(), ..Settings::default() };
        let other = Settings::default();
        s.open(&path).unwrap();
        other.open(&path).unwrap();
        s.keep_app_value("group", "one".into());
        s.forget_app_value("group");
        s.keep_app_value("group", "two".into());
        assert_eq!(s.app_value("group").as_deref(), Some("two"));
        assert_eq!(other.app_value("group"), None);
        s.keep_app_record("record", &["first"]);
        s.forget_app_value("record");
        s.keep_app_record("record", &["second"]);
        let record = |settings: &Settings| settings.app_record::<Vec<String>>("record").unwrap();
        assert_eq!(record(&s).unwrap(), ["second"]);
        assert!(s.app_value("record").is_none());
        assert_eq!(record(&other), None);
        s.writer.flush();
        assert_eq!(other.app_value("group").as_deref(), Some("two"));
        s.forget_app_value("group");
        assert_eq!(s.app_value("group"), None);
        assert_eq!(other.app_value("group").as_deref(), Some("two"));
        assert_eq!(record(&other).unwrap(), ["second"]);
        s.forget_app_value("record");
        assert_eq!(record(&s), None);
        assert!(!s.has_app_value("record"));
        assert!(other.has_app_value("record"));
        s.keep_app_record("elsewhere", &["first database"]);
        s.keep_app_value("other", "first database".into());
        s.open(&dir.join("second.db").display().to_string()).unwrap();
        assert_eq!(s.app_value("other"), None);
        s.writer.flush();
        assert_eq!(other.app_value("group"), None);
        assert_eq!(record(&other), None);
        assert_eq!(other.app_record::<Vec<String>>("elsewhere").unwrap().unwrap(), ["first database"]);
        assert!(!s.has_app_value("elsewhere"));
        assert_eq!(other.app_value("other").as_deref(), Some("first database"));
        assert_eq!(s.app_value("other"), None);
    }

    #[test]
    fn the_saved_profiles_are_those_written() {
        let dir = nori_testdir::TempDir::new("settings-saved-servers");
        let s = Settings { writer: Writer::held(), ..Settings::default() };
        s.open(&dir.join("nori.db").display().to_string()).unwrap();
        let shows = |name: &str| vec![crate::settings::profile_with_picture(SavedServer { id: "a".into(), ..SavedServer::default() }, name.into())];
        s.put(StoredPrefs { servers: shows("a-1.png"), ..StoredPrefs::default() });
        s.writer.flush();
        s.put(StoredPrefs { servers: shows("a-2.png"), ..StoredPrefs::default() });
        assert_eq!(s.saved_servers().unwrap(), shows("a-1.png"), "the new picture's write is still queued");
        s.writer.flush();
        assert_eq!(s.saved_servers().unwrap(), shows("a-2.png"));
    }

    #[test]
    fn removing_a_profile_retires_its_saved_and_queued_pictures_only_after_commit() {
        let dir = nori_testdir::TempDir::new("settings-pictures-queued");
        let mut s = SettingsStore::open(&dir.join("nori.db").display().to_string(), Writer::held()).unwrap();
        let kept = |name: &str| dir.join("pictures").join(name).exists();
        for name in ["a-1.png", "a-2.png", "shared.png"] {
            crate::pictures::keep_picture_file(dir.path(), name, b"png").unwrap();
        }
        let shows = |id: &str, name: &str| crate::settings::profile_with_picture(SavedServer { id: id.into(), ..SavedServer::default() }, name.into());
        s.edit(|p| StoredPrefs { servers: vec![shows("a", "a-1.png"), shows("b", "shared.png")], ..p.clone() });
        s.writer.flush();
        s.edit(|p| StoredPrefs { servers: vec![shows("a", "a-2.png"), shows("b", "shared.png")], ..p.clone() });

        // Model an edit queued between profiles_change's flush and its acquisition of the store.
        let remove = |list| Some(crate::settings::servers_removed(list, "a".into()));
        s.db.lock().execute_batch("CREATE TRIGGER reject_setting BEFORE INSERT ON settings BEGIN SELECT RAISE(ABORT, 'disk error'); END").unwrap();
        assert!(s.profiles_written(remove).is_err());
        assert!(kept("a-1.png") && kept("a-2.png") && kept("shared.png"));
        assert_eq!(s.prefs.servers[0].own_picture.as_deref(), Some("a-2.png"));
        assert_eq!(s.written.lock().servers[0].own_picture.as_deref(), Some("a-1.png"));

        s.db.lock().execute_batch("DROP TRIGGER reject_setting").unwrap();
        s.profiles_written(remove).unwrap().unwrap();
        assert!(!kept("a-1.png") && !kept("a-2.png"));
        assert!(kept("shared.png"));
        s.writer.flush();
        assert_eq!(s.written.lock().servers, [shows("b", "shared.png")]);
    }

    /// A picture goes once the settings written no longer name it; one picked and not yet saved stays.
    #[test]
    fn a_picture_let_go_is_removed_once_written() {
        let dir = nori_testdir::TempDir::new("settings-pictures-written");
        // Held: a write lands only at a flush, so the assertion before one sees the picture still named.
        let mut s = SettingsStore::open(&dir.join("nori.db").display().to_string(), Writer::held()).unwrap();
        let kept = |name: &str| dir.join("pictures").join(name).exists();
        for name in ["a-1.png", "a-2.png", "picked.png"] {
            crate::pictures::keep_picture_file(dir.path(), name, b"png").unwrap();
        }
        let shows = |name: &str| SavedServer { id: "a".into(), ..crate::settings::profile_with_picture(SavedServer::default(), name.into()) };
        s.edit(|p| StoredPrefs { servers: vec![shows("a-1.png")], ..p.clone() });
        s.writer.flush();
        s.edit(|p| StoredPrefs { servers: vec![shows("a-2.png")], ..p.clone() });
        assert!(kept("a-1.png"), "named in the file until the change is written");
        s.writer.flush();
        assert_eq!((kept("a-1.png"), kept("a-2.png"), kept("picked.png")), (false, true, true));
        s.edit(|p| StoredPrefs { servers: Vec::new(), ..p.clone() });
        s.writer.flush();
        assert!(!kept("a-2.png"), "its profile removed");
    }

    #[test]
    fn devices_paired_over_the_local_network_are_forgotten_on_opening() {
        let dir = nori_testdir::TempDir::new("settings-lan-pairings");
        let s = open(&dir);
        for key in ["remotePaired", "remoteLanSecret", "syncGroup"] {
            s.db.lock().execute("INSERT INTO app_kv(key, value) VALUES(?1, 'x')", [key]).unwrap();
        }
        drop(s);
        let s = open(&dir);
        let kept: Vec<String> = s.db.lock().prepare("SELECT key FROM app_kv WHERE key IN ('remotePaired', 'remoteLanSecret', 'syncGroup')").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(kept, ["syncGroup"], "a sync pairing stays");
    }

    #[test]
    fn who_used_the_old_sync_gets_the_upgrade_notice_once() {
        let server = |kind| StoredPrefs { servers: vec![SavedServer { id: "home".into(), kind, url: "https://music.example".into(), ..SavedServer::default() }], ..StoredPrefs::default() };
        let subsonic = || server(crate::settings::ServerKind::Subsonic);
        let none = StoredPrefs::default;
        for (prefs, key, value, due) in [
            (none(), "remoteLanSecret", "opened", false),
            (none(), "remotePaired", "[]", false),
            (none(), "remotePaired", r#"[{"id":"desk"}]"#, true),
            (none(), "remoteHostedInvites", "invite", true),
            (none(), "host.beforeJam", "home", true),
            // Devices signed in to one server found each other without pairing.
            (subsonic(), "unrelated", "x", true),
            (StoredPrefs { remote_control: false, ..subsonic() }, "unrelated", "x", false),
            (server(crate::settings::ServerKind::Local), "unrelated", "x", false),
        ] {
            let dir = nori_testdir::TempDir::new("settings-moved-notice");
            let path = dir.join("nori.db").display().to_string();
            let fresh = Settings::new();
            fresh.open(&path).unwrap();
            assert!(!fresh.moved_notice_due(), "a new install used nothing before");
            fresh.put(prefs);
            fresh.writer.flush();
            let db = fresh.app_db().unwrap();
            db.lock().execute("DELETE FROM app_kv WHERE key=?1", [MOVED_NOTICE]).unwrap();
            db.lock().execute("INSERT INTO app_kv(key, value) VALUES(?1, ?2)", [key, value]).unwrap();
            drop(db);
            drop(fresh);
            let updated = Settings::new();
            updated.open(&path).unwrap();
            assert_eq!(updated.moved_notice_due(), due, "{key} {value}");
            updated.moved_notice_seen();
            updated.writer.flush();
            drop(updated);
            let again = Settings::new();
            again.open(&path).unwrap();
            assert!(!again.moved_notice_due(), "shown once, even with {key} still present");
        }
    }

    #[test]
    fn a_settings_screen_cannot_put_back_profiles_that_sync_changed() {
        let dir = nori_testdir::TempDir::new("settings-screen-edit");
        let settings = Settings::new();
        settings.open(&dir.join("nori.db").display().to_string()).unwrap();
        let server = |id: &str| SavedServer { id: id.into(), name: id.into(), ..Default::default() };
        let list = |p: &StoredPrefs| ServerList { servers: p.servers.clone(), active_server_id: p.active_server_id.clone() };
        let shown = StoredPrefs { servers: vec![server("Home"), server("Office")], active_server_id: "Home".into(), ..settings.current().unwrap() };
        settings.put(shown.clone());

        // Sync changed the first profile. The main thread has yet to reload its screen.
        let mut synced = shown.clone();
        synced.servers[0].name = "Records".into();
        settings.put(synced.clone());
        let toggle = |p: &StoredPrefs| StoredPrefs { offline_mode: !p.offline_mode, ..p.clone() };
        let stale = settings.put_if_profiles(toggle(&shown), None);
        assert_eq!(settings.current().unwrap().servers[0].name, "Records");
        assert_eq!(stale, None);
        assert!(settings.put_if_profiles(toggle(&synced), None).is_some());
        assert_eq!(settings.current().unwrap(), toggle(&synced));

        // A profile edit supplies the list it started with. Reapplying it to the current
        // list keeps both edits and never restores a profile another device removed.
        let rename = |mut prefs: StoredPrefs| {
            prefs.servers.last_mut().unwrap().name = "Studio".into();
            prefs
        };
        assert_eq!(settings.put_if_profiles(rename(toggle(&shown)), Some(list(&shown))), None);
        let fresh = settings.current().unwrap();
        assert!(settings.put_if_profiles(rename(fresh.clone()), Some(list(&fresh))).is_some());
        let now = settings.current().unwrap();
        assert_eq!(now.servers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Records", "Studio"]);
        let switched = StoredPrefs { active_server_id: "Office".into(), ..now.clone() };
        settings.put(switched.clone());
        assert_eq!(settings.put_if_profiles(toggle(&now), None), None);
        settings.profile_remove("Home".into()).unwrap().unwrap();
        assert_eq!(settings.put_if_profiles(toggle(&switched), None), None);
        let kept = settings.current().unwrap();
        assert_eq!(kept.active_server_id, "Office");
        assert_eq!(kept.servers.len(), 1);
        assert_eq!(kept.servers[0].name, "Studio");
    }

    #[test]
    fn the_profiles_watch_hears_changes_of_the_saved_profiles_only() {
        let dir = nori_testdir::TempDir::new("settings-profiles-watch");
        let settings = Settings::new();
        settings.open(&dir.join("nori.db").display().to_string()).unwrap();
        let told = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = told.clone();
        settings.watch_profiles(Some(Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })));
        let with = |name: &str| StoredPrefs { servers: vec![SavedServer { id: "a".into(), name: name.into(), ..Default::default() }], ..settings.current().unwrap() };
        settings.put(with("Home"));
        settings.put(StoredPrefs { crossfade_sec: 3, ..settings.current().unwrap() });
        settings.put(with("Home"));
        settings.put(with("Music"));
        assert_eq!(told.load(std::sync::atomic::Ordering::Relaxed), 2, "added, then renamed");
        settings.watch_profiles(None);
        settings.put(with("Work"));
        assert_eq!(told.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    #[test]
    fn effects_and_rebuilds() {
        let a = StoredPrefs::default();
        let cases = [
            (StoredPrefs { theme: ThemeMode::Midnight, ..a.clone() }, 0),
            (StoredPrefs { eq_bands: vec![band_from(0, 100.0, 3.0, 1.0, 0)], ..a.clone() }, SOUND),
            (StoredPrefs { eq_enabled: true, ..a.clone() }, APPLY_AUDIO | SOUND),
            (StoredPrefs { replay_gain: GainMode::Track, ..a.clone() }, APPLY_GAIN | REPLAN | SOUND),
            (StoredPrefs { headphone: HeadphoneSound::Natural, ..a.clone() }, APPLY_AUDIO | SOUND),
            (StoredPrefs { level: Level::Loud, ..a.clone() }, APPLY_GAIN),
            (StoredPrefs { crossfade_sec: 6, ..a.clone() }, APPLY_AUDIO | REPLAN),
            (StoredPrefs { auto_mix: crate::settings::AutoMixMode::Dj, ..a.clone() }, APPLY_AUDIO | REPLAN),
            (StoredPrefs { hi_res: !a.hi_res, ..a.clone() }, PLAYER),
            (StoredPrefs { cache_mb: 4096, ..a.clone() }, CACHE_LIMIT),
            (StoredPrefs { offer_previous_queue: false, ..a.clone() }, PREVIOUS_OFFER),
        ];
        for (b, want) in cases {
            assert_eq!(effects(&a, &b), want, "{b:?}");
        }

        // Balance and crossfeed rebuild only when chain toggles.
        let a = StoredPrefs::default();
        assert!(!a.sound_chain_on());
        let off_centre = StoredPrefs { balance: -0.4, ..a.clone() };
        assert_eq!(effects(&a, &off_centre), APPLY_AUDIO | SOUND, "chain starts");
        assert_eq!(effects(&off_centre, &StoredPrefs { balance: -0.5, ..a.clone() }), SOUND, "drag step");
        assert_eq!(effects(&off_centre, &a), APPLY_AUDIO | SOUND, "chain stops");
        let feed = StoredPrefs { headphone: HeadphoneSound::Natural, ..a.clone() };
        assert_eq!(effects(&feed, &StoredPrefs { headphone: HeadphoneSound::Wide, ..a.clone() }), SOUND, "the chain keeps running");
        let eq = StoredPrefs { eq_enabled: true, ..a.clone() };
        assert_eq!(effects(&eq, &StoredPrefs { balance: 0.3, ..eq.clone() }), SOUND, "chain already running");
        assert_eq!(effects(&eq, &StoredPrefs { limiter_threshold_db: -3.0, ..eq.clone() }), SOUND);
    }

    #[test]
    fn a_point_moves_the_band_of_the_mode_the_equalizer_is_in() {
        let dir = nori_testdir::TempDir::new("settings-point");
        let mut s = open(&dir);
        s.sound_tool(SoundTool::AddBand { freq: 1000.0, gain_db: 0.0 }).unwrap();
        let at = |freq| crate::dsp::band_position(freq);
        let point = |pos, gain_db| BandPoint { pos, gain_db, q: 2.0, kind: 1, channel: 2 };
        // Graphic: only the slider's gain, whatever the point's place.
        assert!(s.edit_point(3, point(at(8000.0), 4.0)).is_some());
        assert_eq!(s.prefs.eq_graphic[3], 4.0);
        assert_eq!(s.prefs.eq_bands[0].freq, 1000.0, "the parametric bands stay");
        // Parametric: the band moves along the curve and takes the editor's kind, width and side.
        s.edit_by_name(EQ_MODE_KEY, "PARAMETRIC").unwrap();
        assert!(s.edit_point(0, point(at(4000.0), -3.0)).is_some());
        let b = s.prefs.eq_bands[0];
        assert!((b.freq - 4000.0).abs() < 40.0, "{b:?}");
        assert_eq!((b.gain_db, b.q, b.kind as i32, b.channel as i32), (-3.0, 2.0, 1, 2));
        assert_eq!(s.prefs.eq_graphic[3], 4.0);
        assert_eq!(s.edit_point(0, point(at(b.freq), -3.0)), None, "nothing changed");
        assert_eq!(s.edit_point(5, point(0.5, 0.0)), None, "no such band");
    }

    #[test]
    fn a_typed_value_sets_that_field_of_the_band_in_the_mode_the_equalizer_is_in() {
        let dir = nori_testdir::TempDir::new("settings-typed");
        let mut s = open(&dir);
        s.sound_tool(SoundTool::AddBand { freq: 1000.0, gain_db: 0.0 }).unwrap();
        // Graphic: a gain, nothing else.
        assert!(s.edit_typed(2, BandField::Gain, "-4.5 dB").is_some());
        assert_eq!(s.prefs.eq_graphic[2], -4.5);
        assert_eq!(s.edit_typed(2, BandField::Frequency, "2k"), None, "a graphic band keeps its frequency");
        // Parametric: the typed field alone, exactly as typed.
        s.edit_by_name(EQ_MODE_KEY, "PARAMETRIC").unwrap();
        assert!(s.edit_typed(0, BandField::Frequency, "1234 Hz").is_some());
        assert!(s.edit_typed(0, BandField::Q, "2,5").is_some());
        let b = s.prefs.eq_bands[0];
        assert_eq!((b.freq, b.gain_db, b.q), (1234.0, 0.0, 2.5));
        assert_eq!(s.edit_typed(0, BandField::Gain, "loud"), None, "unreadable");
        assert_eq!(s.edit_typed(4, BandField::Gain, "3"), None, "no such band");
    }

    #[test]
    fn slider_edits() {
        let dir = nori_testdir::TempDir::new("settings-edit");
        let mut s = open(&dir);
        for freq in [100.0, 1000.0, 5000.0] {
            s.sound_tool(SoundTool::AddBand { freq, gain_db: 0.0 }).unwrap();
        }
        let band = s.prefs.eq_bands[2];
        let (effect, kept) = s.edit_band(2, SoundBand { gain_db: 99.0, ..band }).unwrap();
        assert_eq!(effect, SOUND);
        assert_eq!(kept.gain_db, EQ_RANGES.gain.max, "held in range");
        assert_eq!(s.prefs.eq_bands[2], kept);
        assert_eq!(s.edit_band(2, kept), None, "unchanged");
        assert_eq!(s.edit_band(99, band), None, "no such band");
        assert_eq!(s.edit_graphic(0, 20.0), Some((SOUND, 12.0)), "held in range");
        assert_eq!(s.prefs.eq_graphic[0], 12.0);
        assert_eq!(s.edit_level(EqLevel::Balance, 0.02), None, "snaps to the centre");
        assert_eq!(s.edit_level(EqLevel::Balance, -0.5), Some((APPLY_AUDIO | SOUND, -0.5)));
        assert_eq!(s.prefs.balance, -0.5);
        assert_eq!(s.edit_level(EqLevel::Balance, -0.6), Some((SOUND, -0.6)));
        assert_eq!(s.edit_level(EqLevel::VolumeBoost, 20.0), Some((SOUND, 12.0)), "held in range");
        assert_eq!(s.prefs.volume_boost_db, 12.0);
    }

    #[test]
    fn two_apps_over_one_database_keep_each_others_changes() {
        let dir = nori_testdir::TempDir::new("settings-shared");
        let (mut a, mut b) = (open(&dir), open(&dir));
        a.edit(|p| StoredPrefs { crossfade_sec: 4, wifi: crate::settings::SavedQuality { bit_rate: 128, ..p.wifi.clone() }, ..p.clone() });
        a.writer.flush();
        b.edit(|p| StoredPrefs { theme: ThemeMode::Light, wifi: crate::settings::SavedQuality { format: "opus".into(), ..p.wifi.clone() }, ..p.clone() });
        b.edit(|p| StoredPrefs { cache_mb: 4096, ..p.clone() });
        b.writer.flush();
        let kept = open(&dir).prefs;
        assert_eq!((kept.crossfade_sec, kept.theme, kept.cache_mb), (4, ThemeMode::Light, 4096));
        assert_eq!((kept.wifi.bit_rate, kept.wifi.format.as_str()), (128, "opus"), "each quality key is independent");
    }

    /// The one scrobbling switch, off, turns every saved profile's off, once: a profile turned on again
    /// stays on.
    #[test]
    fn the_old_scrobbling_switch_moves_into_each_profile_once() {
        let dir = nori_testdir::TempDir::new("scrobble-migration");
        let path = dir.join("nori.db").display().to_string();
        let servers = ["a", "b"].map(|id| crate::settings::SavedServer { id: id.into(), ..Default::default() }).to_vec();
        for (old, off) in [(true, false), (false, true)] {
            {
                let mut c = db::open_app(&path).unwrap();
                write(&mut c, &StoredPrefs { servers: servers.clone(), ..Default::default() }).unwrap();
                c.execute("INSERT INTO settings VALUES ('scrobble', 'b', ?1)", [old]).unwrap();
            }
            let mut migrated = SettingsStore::open(&path, Writer::default()).unwrap();
            assert!(migrated.prefs.servers.iter().all(|s| s.scrobble_off == off), "old switch {old}");
            assert!(!read(&migrated.db.lock()).unwrap().contains_key("scrobble"));
            migrated.prefs.servers[0].scrobble_off = false;
            write(&mut migrated.db.lock(), &migrated.prefs).unwrap();
            assert!(!SettingsStore::open(&path, Writer::default()).unwrap().prefs.servers[0].scrobble_off);
        }
    }

    /// Pinned playlists, Home's and the All list's, are sealed on this device in their order; the All
    /// list's albums and artists go, and the settings are written again without any pin, once.
    #[test]
    fn pinned_playlists_are_sealed_here_once() {
        let dir = nori_testdir::TempDir::new("all-list-pins");
        let path = dir.join("nori.db").display().to_string();
        let pin = |source: &str, id: &str| nori_model::ItemKey { source: Some(source.into()), id: id.into() };
        let servers = ["a"].map(|id| crate::settings::SavedServer { id: id.into(), ..Default::default() }).to_vec();
        {
            let mut c = db::open_app(&path).unwrap();
            write(&mut c, &StoredPrefs { servers, ..Default::default() }).unwrap();
            let text = |pins: &[nori_model::ItemKey]| pins.iter().map(|k| k.text().into_owned()).collect::<Vec<_>>().join("\n");
            c.execute("INSERT INTO settings VALUES ('pinnedPlaylists', 's', ?1)", [text(&[pin("a", "p1")])]).unwrap();
            c.execute("INSERT INTO settings VALUES ('libraryPinnedPlaylists', 's', ?1)", [text(&[pin("a", "p1"), pin("a", "p2")])]).unwrap();
            c.execute("INSERT INTO settings VALUES ('libraryPinnedAlbums', 's', ?1)", [text(&[pin("a", "al1")])]).unwrap();
            c.execute("INSERT INTO settings VALUES ('libraryPinnedArtists', 's', ?1)", [text(&[pin("a", "ar1")])]).unwrap();
        }
        let sealed = || -> Vec<String> {
            let c = db::open(&path, "a").unwrap();
            db::favorites::favorites(&c).unwrap().into_iter().map(|f| format!("{:?} {}", f.kind, f.id)).collect()
        };
        let migrated = SettingsStore::open(&path, Writer::default()).unwrap();
        assert_eq!(sealed(), ["Playlist p1", "Playlist p2"], "Home's first, the All list's after, each once");
        let stored = read(&migrated.db.lock()).unwrap();
        assert!(!["pinnedPlaylists", "libraryPinnedPlaylists", "libraryPinnedAlbums", "libraryPinnedArtists"].iter().any(|k| stored.contains_key(*k)), "{stored:?}");
        drop(migrated);
        db::favorites::drop(&db::open(&path, "a").unwrap(), nori_model::Starrable::Playlist, "p1").unwrap();
        SettingsStore::open(&path, Writer::default()).unwrap();
        assert_eq!(sealed(), ["Playlist p2"], "once: a seal let go stays so");
    }

    #[test]
    fn remote_migration_is_saved_once() {
        let dir = nori_testdir::TempDir::new("remote-migration");
        let path = dir.join("nori.db").display().to_string();
        {
            let mut c = db::open_app(&path).unwrap();
            write(&mut c, &StoredPrefs { remote_control: false, ..Default::default() }).unwrap();
            c.execute("INSERT INTO settings VALUES ('jam', 'b', 1)", []).unwrap();
        }
        let mut migrated = SettingsStore::open(&path, Writer::default()).unwrap();
        assert!(migrated.prefs.remote_control);
        assert!(!read(&migrated.db.lock()).unwrap().contains_key("jam"));
        migrated.prefs.remote_control = false;
        write(&mut migrated.db.lock(), &migrated.prefs).unwrap();
        assert!(!SettingsStore::open(&path, Writer::default()).unwrap().prefs.remote_control);
    }

    #[test]
    fn both_legacy_automix_modes_open_as_dj_and_keep_its_storage_code() {
        for (old, on) in [(0, false), (1, true), (2, true), (3, false), (-1, false)] {
            let raw = HashMap::from([("autoMix".into(), PrefValue::Number { v: old })]);
            let (prefs, saved) = open_old("automix-mode", &raw);
            assert_eq!(prefs.auto_mix.on(), on, "{old}");
            if on || old == 0 {
                assert_eq!(saved["autoMix"], PrefValue::Number { v: if on { 2 } else { 0 } });
            }
        }
    }

    /// AutoMix stored as a switch: on is DJ, off is Off, and the choice is written at once.
    #[test]
    fn auto_mix_switch_becomes_its_mode() {
        for (on, mode) in [(true, crate::settings::AutoMixMode::Dj), (false, crate::settings::AutoMixMode::Off)] {
            let dir = nori_testdir::TempDir::new(&format!("automix-switch-{on}"));
            let path = dir.join("nori.db").display().to_string();
            {
                let mut c = db::open_app(&path).unwrap();
                write(&mut c, &StoredPrefs { auto_mix: crate::settings::AutoMixMode::Dj, ..Default::default() }).unwrap();
                c.execute("UPDATE settings SET kind='b', data=?1 WHERE key='autoMix'", [on]).unwrap();
            }
            let migrated = SettingsStore::open(&path, Writer::default()).unwrap();
            assert_eq!(migrated.prefs.auto_mix, mode);
            assert_eq!(read(&migrated.db.lock()).unwrap().get("autoMix"), Some(&PrefValue::Number { v: if on { 2 } else { 0 } }), "written as the mode");
        }
    }

    /// An install from before the graphic equalizer: the mode is chosen from its settings and sound
    /// profiles, and written at once.
    #[test]
    fn old_install_keeps_parametric() {
        let open_with = |name: &str, prefs: &StoredPrefs, profile: Option<String>| {
            let dir = nori_testdir::TempDir::new(name);
            let path = dir.join("nori.db").display().to_string();
            {
                let mut c = db::open_app(&path).unwrap();
                write(&mut c, &StoredPrefs { eq_mode: EqMode::Graphic, ..prefs.clone() }).unwrap();
                c.execute("DELETE FROM settings WHERE key = ?1", [EQ_MODE_KEY]).unwrap();
                if let Some(json) = profile {
                    old_profiles(&c);
                    c.execute("INSERT INTO profiles(name, json) VALUES('Mine', ?1)", [json]).unwrap();
                }
            }
            let opened = SettingsStore::open(&path, Writer::default()).unwrap().prefs.eq_mode;
            let raw = read(&db::open_app(&path).unwrap()).unwrap();
            (opened, raw.contains_key(EQ_MODE_KEY), load(&raw).eq_mode)
        };
        let d = StoredPrefs::default();
        assert_eq!(open_with("settings-old-flat", &d, None), (EqMode::Graphic, true, EqMode::Graphic));
        let with_bands = StoredPrefs { eq_enabled: true, eq_bands: vec![band_from(1, 100.0, 6.0, 0.7, 0)], ..d.clone() };
        assert_eq!(open_with("settings-old-bands", &with_bands, None), (EqMode::Parametric, true, EqMode::Parametric));
        let profile = backup_sound(&with_bands.sound());
        assert_eq!(open_with("settings-old-profile", &d, Some(profile)), (EqMode::Parametric, true, EqMode::Parametric));
        let dir = nori_testdir::TempDir::new("settings-new-install");
        let s = open(&dir);
        assert_eq!(s.prefs.eq_mode, EqMode::Graphic);
        assert!(read(&s.db.lock()).unwrap().contains_key(EQ_MODE_KEY), "a new install writes the mode");
    }

    #[test]
    fn an_old_repair_notice_survives_the_upgrade_and_restart_until_dismissed() {
        for old_settings in [true, false] {
            let dir = nori_testdir::TempDir::new("repair-notice");
            let path = dir.join("nori.db").display().to_string();
            let c = db::open_app(&path).unwrap();
            if old_settings {
                old_table(&c, &save(&StoredPrefs::default()));
            }
            c.execute_batch(r#"INSERT INTO app_kv VALUES('repair', '{"lost":["Settings","Queue"],"saved":true}')"#).unwrap();
            drop(c);
            let notice = db::repair::Repair { lost: vec![db::repair::UserData::Settings, db::repair::UserData::Queue], saved: true };
            for restart in [false, true] {
                let s = Settings::new();
                s.open(&path).unwrap();
                assert_eq!(s.repair().as_ref(), Some(&notice));
                assert!(!s.saved());
                assert_eq!(db::repair::notice(&s.app_db().unwrap().lock()).unwrap().as_ref(), Some(&notice));
                if restart {
                    s.repair_said();
                    assert_eq!(s.repair(), None);
                    s.writer.flush();
                }
            }
            assert_eq!(db::repair::notice(&db::open_app(&path).unwrap()).unwrap(), None);
        }
    }

    /// A database whose header is overwritten opens with the settings kept in it, says it was repaired
    /// until the client has said so, then never again.
    /// The repair is there to say at every start until it is said.
    #[test]
    fn a_damaged_database_opens_repaired_and_says_so_until_said() {
        use std::io::{Seek, Write};
        let dir = nori_testdir::TempDir::new("settings-repaired");
        let path = dir.join("nori.db").display().to_string();
        let s = Settings::new();
        s.open(&path).unwrap();
        let profile = SavedServer { id: "p".into(), name: "Library".into(), ..Default::default() };
        s.put(StoredPrefs { remote_control: false, balance: -0.5, servers: vec![profile.clone()], ..Default::default() });
        s.keep_app_record("record", &["kept"]);
        s.keep_app_value("legacy", r#"["recovered"]"#.into());
        s.keep_app_value("damaged", "{".into());
        s.keep_app_blob("partial", vec![0x91]);
        s.writer.flush();
        drop(s);
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(std::io::SeekFrom::Start(0)).unwrap();
        f.write_all(&[0xa5; 100]).unwrap();
        let s = Settings::new();
        let restored = s.open(&path).unwrap();
        assert!(!restored.remote_control, "the setting is back");
        assert_eq!(restored.balance, -0.5);
        assert_eq!(restored.servers, [profile]);
        assert_eq!(s.app_record::<Vec<String>>("record").unwrap().unwrap(), ["kept"]);
        assert_eq!(s.app_record::<Vec<String>>("legacy").unwrap().unwrap(), ["recovered"]);
        assert!(s.app_blob("legacy").is_some());
        assert!(s.app_record::<Vec<String>>("damaged").is_err());
        assert!(s.app_record::<Vec<String>>("partial").is_err());
        assert_eq!(s.app_value("damaged").as_deref(), Some("{"));
        assert_eq!(s.app_blob("partial").unwrap(), [0x91]);
        assert_eq!(s.repair(), Some(db::repair::Repair { lost: vec![], saved: true }));
        assert_eq!(s.database(&path), path);
        drop(s);
        let s = Settings::new();
        s.open(&path).unwrap();
        assert_eq!(s.repair(), Some(db::repair::Repair { lost: vec![], saved: true }), "not said yet: there at the next start");
        assert_eq!(s.app_record::<Vec<String>>("legacy").unwrap().unwrap(), ["recovered"]);
        s.repair_said();
        s.writer.flush();
        assert_eq!(s.repair(), None);
        let again = Settings::new();
        again.open(&path).unwrap();
        assert_eq!(again.repair(), None);
    }

    /// A profile's core that meets damage while another connection holds the file gets a copy in memory
    /// for the run: the settings say so, until said.
    /// Reading the repair while a profile's core has one kept in memory: each takes the settings and the
    /// notice in its own order, and neither waits for the other for good.
    #[test]
    fn reading_the_repair_beside_a_repair_waits_for_neither() {
        let dir = nori_testdir::TempDir::new("settings-repair-both");
        let path = dir.join("nori.db").display().to_string();
        let s = Settings::new();
        s.open(&path).unwrap();
        // Held, so each repair keeps a copy in memory and says so.
        let elsewhere = db::open_app(&path).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let (reader, repairer) = (s.clone(), s.clone());
        let read_done = done.clone();
        std::thread::spawn(move || {
            for _ in 0..2000 {
                reader.repair();
            }
            let _ = read_done.send("read");
        });
        let at = path.clone();
        std::thread::spawn(move || {
            for _ in 0..20 {
                repairer.repair_now(&at).unwrap();
            }
            let _ = done.send("repaired");
        });
        // What isn't back by then waits on the other.
        for _ in 0..2 {
            finished.recv_timeout(nori_testdir::STUCK).expect("one waits for the other");
        }
        assert_eq!(s.repair(), Some(db::repair::Repair { lost: vec![], saved: false }));
        drop(elsewhere);
    }

    /// A file marked by a read that failed once opens without all of it being read; checked as a profile opens
    /// and found sound, its mark goes, and the settings never closed for it.
    #[test]
    fn a_marked_file_that_is_sound_is_only_checked() {
        let dir = nori_testdir::TempDir::new("settings-marked");
        let path = dir.join("nori.db").display().to_string();
        let mark = format!("{path}-check");
        Settings::new().open(&path).unwrap();
        std::fs::File::create(&mark).unwrap();
        let s = Settings::new();
        s.open(&path).unwrap();
        assert!(std::path::Path::new(&mark).exists(), "opening looked at no more than it reads");
        let reading = s.kept.read();
        std::thread::scope(|t| {
            let (s, path) = (s.clone(), path.clone());
            t.spawn(move || s.check_marked(&path)).join().unwrap();
        });
        assert!(reading.is_some() && !std::path::Path::new(&mark).exists());
        drop(reading);
        assert_eq!(s.repair(), None);
    }

    #[test]
    fn a_repair_kept_in_memory_for_a_core_is_said() {
        let dir = nori_testdir::TempDir::new("settings-repair-held");
        let path = dir.join("nori.db").display().to_string();
        let s = Settings::new();
        s.open(&path).unwrap();
        let elsewhere = db::open_app(&path).unwrap();
        let copy = s.repair_now(&path).unwrap().expect("a copy in memory");
        assert!(copy.path.ends_with("vfs=memdb"), "{}", copy.path);
        assert_eq!(s.repair(), Some(db::repair::Repair { lost: vec![], saved: false }));
        s.repair_said();
        s.writer.flush();
        assert_eq!(s.repair(), None);
        drop(elsewhere);
    }

    /// Where the app database can't be made at all, the settings still open, in memory, and say so; the
    /// profiles' cores open the same database.
    #[test]
    fn settings_that_cannot_be_written_open_in_memory() {
        let dir = nori_testdir::TempDir::new("settings-unwritable");
        // Even a privileged process cannot create the database under a regular file.
        let parent = dir.join("blocked");
        std::fs::write(&parent, b"keep").unwrap();
        let path = parent.join("nori.db").display().to_string();
        let s = Settings::new();
        s.open(&path).unwrap();
        assert_eq!(std::fs::read(parent).unwrap(), b"keep");
        assert_eq!(s.repair(), Some(db::repair::Repair { lost: vec![], saved: false }));
        let at = s.database(&path);
        assert_ne!(at, path);
        db::open(&at, "s").unwrap().execute("INSERT INTO kv VALUES('s', 'k', 'v')", []).unwrap();
        let kept: String = s.app_db().unwrap().lock().query_row("SELECT value FROM kv", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, "v");
    }

    /// A sound profile whose row doesn't decode (a value not of its column's kind, as a damaged file
    /// SQLite still reads leaves it) is left out; the others are listed.
    #[test]
    fn a_damaged_sound_profile_leaves_the_others() {
        let dir = nori_testdir::TempDir::new("settings-damaged-profile");
        let s = Settings::new();
        s.open(dir.path().join("app.db").to_str().unwrap()).unwrap();
        write_sound_profile(&s.app_db().unwrap().lock(), &SoundProfile { name: "good".into(), sound: StoredPrefs::default().sound(), outputs: vec![] }).unwrap();
        s.app_db().unwrap().lock().execute_batch("INSERT INTO profiles(name, sound) VALUES('bad', x'00')").unwrap();
        assert_eq!(s.sound_profiles().unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>(), ["good"]);
    }

    #[test]
    fn a_layer_asks_what_its_values_change() {
        use crate::overrides::Layer;
        let dir = nori_testdir::TempDir::new("settings-layer");
        let s = Settings::new();
        s.open(dir.path().join("app.db").to_str().unwrap()).unwrap();
        let laid = |pairs: &[(&str, &str)]| Layer { overrides: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Layer::default() };
        assert_eq!(s.set_layer(laid(&[("playback.speed", "1.25")])), APPLY_AUDIO, "a tunable");
        assert_eq!(s.set_layer(laid(&[("playback.speed", "1.25")])), 0, "the same layer");
        assert_eq!(s.set_layer(laid(&[("playback.speed", "1.25"), ("crossfadeSec", "6")])), APPLY_AUDIO | REPLAN, "a setting's own effect");
        assert_eq!(s.set_layer(laid(&[("playback.speed", "1.25"), ("crossfadeSec", "6"), ("autoMix.longestSec", "20")])), REPLAN, "AutoMix's limits replan");
        assert_eq!(s.transition_prefs().map(|p| p.auto_mix_max_s), Some(20));
        assert_eq!(s.set_layer(Layer::default()), APPLY_AUDIO | REPLAN, "turned off, both go back");
    }

    #[test]
    fn what_plugins_override_is_in_effect_while_the_stored_settings_stay() {
        use crate::overrides::Layer;
        let dir = nori_testdir::TempDir::new("settings-in-effect");
        let s = Settings::new();
        s.open(dir.path().join("app.db").to_str().unwrap()).unwrap();
        s.set_layer(Layer { overrides: vec![("remoteControl".into(), "false".into())], ..Layer::default() });
        assert_eq!((s.with_prefs(|p| p.remote_control), s.with_effective(|p| p.remote_control)), (Some(true), Some(false)));
        assert!(!s.in_effect(|p| p.remote_control) && s.overridden());
        s.edit_by_name("pluginsOff", "true").unwrap();
        assert_eq!(s.effective().map(|p| p.remote_control), Some(true), "every plugin off");
    }

    #[test]
    fn the_switch_turning_every_plugin_off_leaves_their_layer_out_until_it_goes_back() {
        use crate::overrides::Layer;
        let dir = nori_testdir::TempDir::new("settings-plugins-off");
        let s = Settings::new();
        s.open(dir.path().join("app.db").to_str().unwrap()).unwrap();
        let laid = Layer { overrides: vec![("crossfadeSec".into(), "6".into())], ..Layer::default() };
        s.set_layer(laid.clone());
        let off = s.edit_by_name("pluginsOff", "true").unwrap();
        assert_ne!(off.effect & REPLAN, 0, "what a plugin overrides is applied again");
        assert_eq!(s.layer(), Layer::default());
        s.edit_by_name("pluginsOff", "false").unwrap();
        assert_eq!(s.layer(), laid, "kept while off");
    }

    #[test]
    fn edit_by_name_and_sound_tools() {
        let dir = nori_testdir::TempDir::new("settings-by-name");
        let mut s = open(&dir);
        let c = s.edit_by_name("limiter", "true").unwrap();
        assert!(c.prefs.limiter && s.prefs.limiter);
        assert_eq!(c.effect, APPLY_AUDIO | SOUND);
        assert_eq!(c.prefs, s.prefs);
        assert_eq!(s.edit_by_name("limiter", "true").unwrap().effect, 0, "unchanged");
        assert_eq!(s.edit_by_name("cacheMb", "512").unwrap().effect, CACHE_LIMIT);
        assert!(s.edit_by_name("noSuchSetting", "1").is_none());
        // The active server's own settings are kept and marked as a server change.
        let with_server = StoredPrefs { servers: vec![SavedServer { id: "s1".into(), ..Default::default() }], active_server_id: "s1".into(), ..s.prefs.clone() };
        s.edit(|_| with_server.clone());
        let c = s.edit_by_name("musicFolders", "7").unwrap();
        assert!(c.server);
        assert_eq!(c.prefs.servers[0].music_folder_ids, ["7"]);
        assert_eq!(s.prefs, c.prefs);
        assert_eq!(c.effect, 0);

        let tool = s.sound_tool(SoundTool::AddBand { freq: 1000.0, gain_db: 0.0 }).unwrap().unwrap();
        assert_eq!(tool.sound, s.prefs.sound());
        assert_eq!(tool.effect, SOUND);
        let n = tool.sound.eq_bands.len();
        assert_eq!(s.sound_tool(SoundTool::RemoveBand { index: n as u32 - 1 }).unwrap().unwrap().sound.eq_bands.len(), n - 1);
        assert!(matches!(s.sound_tool(SoundTool::Import { text: "nothing here".into() }), Err(SoundError::NoFilters)));
        assert_eq!(s.prefs.eq_bands.len(), n - 1, "a failed import changes nothing");
        assert_eq!(s.sound_tool(SoundTool::RemoveBand { index: 999 }).unwrap(), None);
    }

    /// Settings as 0.6.2 stored them (testdata/stored_0.6.2.txt): its defaults, or every setting changed.
    fn stored_062(changed: bool) -> HashMap<String, PrefValue> {
        stored_in(include_str!("../testdata/stored_0.6.2.txt"), changed)
    }

    /// Settings as a version stored them, as its golden `file` has them: its defaults, or every setting
    /// changed.
    fn stored_in(file: &str, changed: bool) -> HashMap<String, PrefValue> {
        let section = file.split("## ").filter(|s| !s.is_empty()).nth(if changed { 0 } else { 1 }).unwrap();
        section
            .lines()
            .skip(1)
            .filter(|l| !l.is_empty())
            .map(|l| {
                let (key, stored) = l.split_once(" = ").unwrap();
                let (kind, v) = stored.split_once(' ').unwrap();
                let value = match kind {
                    "flag" => PrefValue::Flag { v: v == "true" },
                    "int" => PrefValue::Number { v: v.parse().unwrap() },
                    "long" => PrefValue::Big { v: v.parse().unwrap() },
                    "float" => PrefValue::Decimal { v: v.parse().unwrap() },
                    "text" => PrefValue::Text { v: serde_json::from_str(v).unwrap() },
                    _ => PrefValue::Text { v: v.to_string() },
                };
                (key.to_string(), value)
            })
            .collect()
    }

    /// A profile that merged another in, as 1.2.1 stored it (testdata/stored_1.2.1.txt), opens as a group
    /// of the two, stored so at once. Its saved queue, nori's own playlists and searches go with the group,
    /// each of its own songs naming it; the profile alone keeps no queue of them. An open that fails as it
    /// moves them leaves the profile as 1.2.1 stored it, for the next open to make the group whole.
    #[test]
    fn a_merged_profile_of_1_2_1_opens_as_a_group() {
        let dir = nori_testdir::TempDir::new("merged-1.2.1");
        let path = dir.join("nori.db").display().to_string();
        {
            let c = db::open(&path, "a1").unwrap();
            db::kv_put(&c, "queue", r#"{"songs":[{"id":"s1","title":"Own","coverArt":"c1"},{"id":"y1","source":"b2","coverArt":"c9\u001fb2"}],"index":1,"stamp":"x"}"#).unwrap();
            c.execute_batch("DROP TABLE queue_place; DROP TABLE queue_songs;
                             CREATE TABLE queue_songs(server TEXT, id INTEGER, song TEXT NOT NULL, PRIMARY KEY(server,id)) WITHOUT ROWID;").unwrap();
            db::kv_put(&c, "queue_place", r#"{"index":1,"position":5,"stamp":"x"}"#).unwrap();
            // As a nori since then stores the queue's songs, before settings of 1.2.1 were put back.
            c.execute(r#"INSERT INTO queue_songs(server, id, song) VALUES('a1', 3, '{"id":"s1","coverArt":"c1"}')"#, []).unwrap();
            db::kv_put(&c, "lyrics_timing:s1:00000000000000aa", "250").unwrap();
            db::kv_put(&c, "lyrics_timing:y1\u{1f}b2:00000000000000bb", "-80").unwrap();
            c.execute("INSERT INTO mixed_playlists(server, id, name, changed_ms) VALUES('a1', 'm1', 'Both', 1)", []).unwrap();
            c.execute_batch("DROP TABLE smart_playlists;
                             CREATE TABLE smart_playlists(server TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL, updated_ms INTEGER NOT NULL, PRIMARY KEY(server,id)) WITHOUT ROWID;
                             DROP TABLE mixed_playlist_songs;
                             CREATE TABLE mixed_playlist_songs(server TEXT, playlist TEXT, at INTEGER, song TEXT NOT NULL, PRIMARY KEY(server,playlist,at)) WITHOUT ROWID;").unwrap();
            c.execute(r#"INSERT INTO mixed_playlist_songs(server, playlist, at, song) VALUES('a1', 'm1', 0, '{"id":"s1","coverArt":"c1"}')"#, []).unwrap();
            c.execute("INSERT INTO smart_playlists(server, id, name, json, updated_ms) VALUES('a1', 'sm1', 'Loud', '{}', 1)", []).unwrap();
            c.execute("INSERT INTO scrobbles_waiting(server, account, artist, title, album, duration, track, at_ms) VALUES('a1', 'c3', 'Ann', 'Up', 'Hits', 200, 1, 5)", []).unwrap();
            c.execute("INSERT INTO searches(server, query, ts) VALUES('a1', 'blue', 1)", []).unwrap();
            old_table(&c, &stored_in(include_str!("../testdata/stored_1.2.1.txt"), true));
        }
        db::open_app(&path).unwrap().execute_batch("CREATE TRIGGER fails BEFORE INSERT ON kv WHEN NEW.server='a1-group' BEGIN SELECT RAISE(ABORT, 'the write fails'); END;").unwrap();
        assert!(SettingsStore::open(&path, Writer::default()).is_err());
        let servers: String = db::open_app(&path).unwrap().query_row("SELECT value FROM settings WHERE key='servers'", [], |r| r.get(0)).unwrap();
        assert_eq!(servers, to_json(&stored_in(include_str!("../testdata/stored_1.2.1.txt"), true)["servers"]), "still as 1.2.1 stored it");
        assert!(db::open_app(&path).unwrap().column_exists(None, c"mixed_playlist_songs", c"song").unwrap(), "the song migration rolled back too");
        db::open_app(&path).unwrap().execute_batch("DROP TRIGGER fails").unwrap();
        let prefs = SettingsStore::open(&path, Writer::default()).unwrap().prefs;
        let shown: Vec<(&str, Vec<String>)> = prefs.servers.iter().map(|s| (s.id.as_str(), s.members.clone())).collect();
        assert_eq!(shown, [("a1-group", vec!["a1".to_string(), "b2".to_string()]), ("a1", vec![]), ("b2", vec![])]);
        assert_eq!(prefs.active_server_id, "a1-group");
        assert!(crate::settings::merged_profiles(&read(&db::open_app(&path).unwrap()).unwrap()).is_empty(), "stored as a group at once");

        let group = db::open(&path, "a1-group").unwrap();
        let mut songs = Vec::new();
        db::items::queued(&group, |id, song| songs.push((id, song.id, song.source.unwrap(), song.cover_art.unwrap()))).unwrap();
        let queued = |id, song: &str, source: &str, cover: &str| (id, song.to_string(), source.to_string(), cover.to_string());
        assert_eq!(songs, [queued(0, "s1", "a1", "c1\u{1f}a1"), queued(1, "y1", "b2", "c9\u{1f}b2"), queued(3, "s1", "a1", "c1\u{1f}a1")]);
        let place: (u32, i64) = group.query_row("SELECT song_index, position FROM queue_place WHERE server=sid()", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(place, (1, 5));
        assert_eq!(db::kv_get(&group, "server").unwrap().as_deref(), Some("group:a1-group"), "opening the group keeps them");
        let mixed = db::items::mixed_songs(&group, "m1").unwrap();
        assert_eq!((mixed[0].source.as_deref(), mixed[0].cover_art.as_deref()), (Some("a1"), Some("c1\u{1f}a1")));
        assert_eq!(group.query_row("SELECT count(*) FROM searches WHERE server='a1-group'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let kept = |sql: &str| -> Vec<String> { group.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect() };
        assert_eq!(kept("SELECT server || '/' || id FROM smart_playlists WHERE typeof(packed)='blob'"), ["a1-group/sm1"], "the smart playlists go with the group");
        assert_eq!(kept("SELECT server || '/' || account FROM scrobbles_waiting"), ["a1-group/c3"], "the plays still to scrobble are the group's to send");
        assert_eq!(
            kept("SELECT key || '=' || value FROM kv WHERE server='a1-group' AND key LIKE 'lyrics_timing:%' ORDER BY key"),
            ["lyrics_timing:s1\u{1f}a1:00000000000000aa=250", "lyrics_timing:y1\u{1f}b2:00000000000000bb=-80"],
            "a lyric timing set in the merged profile holds in the group",
        );
        let sealed: Vec<(nori_model::Starrable, String)> = db::favorites::favorites(&group).unwrap().into_iter().map(|f| (f.kind, f.id)).collect();
        assert!(sealed.contains(&(nori_model::Starrable::Playlist, "p1".into())), "a pinned playlist of nori's own is sealed in the group: {sealed:?}");
        let names: Vec<&str> = prefs.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names[..2], ["Home", ""], "the name is the group's alone");
        assert_eq!(kept("SELECT server FROM kv WHERE key='queue'"), ["a1-group"], "the profile alone keeps no queue of them");
    }

    /// A local profile's favorites, which 1.2.1 kept in its index alone, are kept apart as a 1.2.1 merged
    /// profile becomes a group: the next scan, which makes the index again, keeps them.
    #[test]
    fn a_merged_profile_of_1_2_1_keeps_the_local_favorites() {
        let dir = nori_testdir::TempDir::new("merged-1.2.1-seals");
        let path = dir.join("nori.db").display().to_string();
        {
            let c = db::open(&path, "l").unwrap();
            c.execute_batch(
                "DROP TABLE local_sealed;
                 INSERT INTO local_files(server, path, size, modified, added) VALUES('l', '/m/a.flac', 1, 1, 1);
                 INSERT INTO items(server, kind, id, title, starred) VALUES('l', 2, 'local-1', 'A', 1), ('l', 0, 'local-ar-1', 'Ann', 1);",
            )
            .unwrap();
            old_table(&c, &stored_in(include_str!("../testdata/stored_1.2.1.txt"), true));
        }
        SettingsStore::open(&path, Writer::default()).unwrap();
        let c = db::open(&path, "l").unwrap();
        let sealed: Vec<String> = c.prepare("SELECT id FROM local_sealed WHERE server='l' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(sealed, ["local-1", "local-ar-1"]);
    }

    /// 0.6.2's defaults with `changes`.
    fn old(changes: &[(&str, PrefValue)]) -> HashMap<String, PrefValue> {
        let mut raw = stored_062(false);
        raw.extend(changes.iter().map(|(k, v)| (k.to_string(), v.clone())));
        raw
    }

    fn old_table(c: &Connection, raw: &HashMap<String, PrefValue>) {
        c.execute_batch("DROP TABLE settings; CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;").unwrap();
        for (k, v) in raw {
            c.execute("INSERT INTO settings(key, value) VALUES(?1, ?2)", params![k, to_json(v)]).unwrap();
        }
    }

    /// Settings stored as `raw` opened: what they are, and what is stored after.
    fn open_old(name: &str, raw: &HashMap<String, PrefValue>) -> (StoredPrefs, HashMap<String, PrefValue>) {
        let dir = nori_testdir::TempDir::new(name);
        let path = dir.join("nori.db").display().to_string();
        {
            let c = db::open_app(&path).unwrap();
            old_table(&c, raw);
        }
        let prefs = SettingsStore::open(&path, Writer::default()).unwrap().prefs;
        (prefs, read(&db::open_app(&path).unwrap()).unwrap())
    }

    fn flag(v: bool) -> PrefValue {
        PrefValue::Flag { v }
    }
    fn number(v: i32) -> PrefValue {
        PrefValue::Number { v }
    }
    fn decimal(v: f32) -> PrefValue {
        PrefValue::Decimal { v }
    }

    #[test]
    fn old_values_move_once_without_changing_the_backup() {
        let dir = nori_testdir::TempDir::new("settings-typed");
        let path = dir.join("nori.db").display().to_string();
        let prefs = StoredPrefs {
            servers: vec![SavedServer { id: "p".into(), user: "a\\b".into(), password: "p\0w".into(), ..Default::default() }],
            active_server_id: "p".into(),
            eq_preamp_db: Some(-3.25),
            list_prefs: [("a".into(), "x\ny".into())].into(),
            ..Default::default()
        };
        let mut raw = save(&prefs);
        raw.insert("large".into(), PrefValue::Big { v: i64::MAX });
        raw.insert("future".into(), PrefValue::Text { v: "0123".into() });
        let c = db::open_app(&path).unwrap();
        old_table(&c, &raw);
        let s = Settings::new();
        assert_eq!(s.open(&path).unwrap(), prefs);
        assert_eq!(read(&c).unwrap(), raw);
        assert_eq!(load(&s.backed_up_profiles().unwrap().values), prefs);
        assert!(c.prepare("SELECT value FROM settings").is_err(), "an old reader cannot reset the upgraded database");
        let records = raw.values().filter(|v| matches!(v, PrefValue::Record { .. })).count();
        assert_eq!(c.query_row("SELECT count(*) FROM settings WHERE kind='r' AND typeof(data)='blob'", [], |r| r.get::<_, i64>(0)).unwrap(), records as i64);
        c.execute_batch("CREATE TRIGGER no_rewrite BEFORE INSERT ON settings WHEN NEW.key!='eqPreampDb' BEGIN SELECT RAISE(ABORT, 'unexpected rewrite'); END;").unwrap();
        let mut next = SettingsStore::open(&path, Writer::default()).unwrap();
        assert_eq!(next.prefs, prefs);
        next.edit(|p| StoredPrefs { eq_preamp_db: None, ..p.clone() });
        next.writer.flush();
        raw.remove("eqPreampDb");
        assert_eq!(read(&c).unwrap(), raw);
    }

    #[test]
    fn unreadable_rows_survive_the_upgrade_and_unrelated_edits() {
        let dir = nori_testdir::TempDir::new("settings-bad-rows");
        let path = dir.join("nori.db").display().to_string();
        let mut c = db::open_app(&path).unwrap();
        old_table(&c, &save(&StoredPrefs { crossfade_sec: 4, ..Default::default() }));
        let broken = r#"{"s":"[{\"id\":\"p\"},"}"#;
        c.execute("UPDATE settings SET value=?1 WHERE key='servers'", [broken]).unwrap();
        c.execute_batch("UPDATE settings SET value='?' WHERE key='eqMode'").unwrap();
        c.execute_batch(r#"INSERT INTO settings VALUES('future', '{"i":42}'), ('later', '{"new":42}'), ('bad', x'80FF'), (x'FF', '{}')"#).unwrap();
        for level in [1, 2] {
            let s = Settings::new();
            assert_eq!(s.open(&path).unwrap().crossfade_sec, 4);
            assert!(!s.saved() && s.saved_servers().is_none(), "no cleanup based on an unreadable profile list");
            s.edit_by_name("crossfadeSec", &level.to_string()).unwrap();
            s.writer.flush();
            assert_eq!(c.query_row("SELECT data FROM settings WHERE key='servers'", [], |r| r.get::<_, String>(0)).unwrap(), broken);
            assert_eq!(c.query_row("SELECT count(*) FROM settings WHERE kind='unreadable'", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
            assert_eq!(c.query_row("SELECT data FROM settings WHERE key='future'", [], |r| r.get::<_, i64>(0)).unwrap(), 42);
            assert_eq!(read(&c).unwrap()["crossfadeSec"], number(level));
            s.edit_by_name("crossfadeSec", "4").unwrap();
            s.writer.flush();
        }
        let prefs = load(&read(&c).unwrap());
        write(&mut c, &prefs).unwrap();
        assert_eq!(c.query_row("SELECT data FROM settings WHERE key='servers'", [], |r| r.get::<_, String>(0)).unwrap(), broken);
        c.execute_batch("UPDATE settings SET kind='r', data=x'81' WHERE key='servers'; UPDATE settings SET data=2 WHERE key='remoteControl'").unwrap();
        let s = Settings::new();
        let restored = s.open(&path).unwrap();
        assert!(!s.saved() && s.saved_servers().is_none());
        assert_eq!(restored.crossfade_sec, 4);
        assert_eq!(restored.remote_control, StoredPrefs::default().remote_control);
    }

    #[test]
    fn screen_defaults_migrate_once() {
        use crate::settings::DimIdle;
        for (dim, want) in [(0, DimIdle::Never), (1, DimIdle::HalfMinute), (2, DimIdle::Never), (3, DimIdle::FiveMinutes)] {
            let raw = old(&[("burnInProtection", flag(true)), ("dimWhenIdle", number(dim))]);
            let (prefs, stored) = open_old("screen-defaults", &raw);
            assert_eq!((prefs.burn_in_protection, prefs.dim_when_idle), (false, want));
            assert!(!stored.contains_key("burnInProtection") && !stored.contains_key("dimWhenIdle"));
            let chosen = StoredPrefs { burn_in_protection: true, dim_when_idle: DimIdle::Minute, ..prefs };
            assert_eq!(open_old("screen-chosen", &save(&chosen)).0, chosen);
        }
    }

    #[test]
    fn old_settings_are_stored_without_removed_keys() {
        for changed in [false, true] {
            let (prefs, stored) = open_old("old-keys", &stored_062(changed));
            let left: Vec<&String> = stored.keys().filter(|k| crate::settings::LEGACY_KEYS.contains(&k.as_str())).collect();
            assert!(left.is_empty(), "{left:?}");
            assert_eq!(load(&stored), prefs, "read back as migrated, once");
            assert_eq!(stored, save(&prefs));
        }
        let (prefs, _) = open_old("old-changed", &stored_062(true));
        let kinds: Vec<_> = prefs.servers.iter().map(|s| (s.id.as_str(), s.kind.id())).collect();
        assert_eq!(kinds, vec![("a1", "fm.nori.youtube-music")], "its built-in YouTube Music profile the plugin's");
        assert_eq!((prefs.active_server_id.as_str(), prefs.theme, prefs.cache_mb, prefs.crossfade_keep_albums), ("a1", ThemeMode::Midnight, 4096, false), "the rest as it was, pure black with dark becoming Midnight");
    }

    #[test]
    fn old_leveling_becomes_automatic() {
        for (mode, want) in [(0, GainMode::Off), (1, GainMode::Auto), (2, GainMode::Auto), (3, GainMode::Auto)] {
            assert_eq!(open_old("old-leveling", &old(&[("replayGain", number(mode))])).0.replay_gain, want, "{mode}");
        }
    }

    #[test]
    fn old_loudness_target_becomes_nearest_level() {
        for (lufs, want) in [(-14.0, Level::Loud), (-16.0, Level::Loud), (-18.0, Level::Normal), (-23.0, Level::Quiet)] {
            assert_eq!(open_old("old-target", &old(&[("loudnessTarget", decimal(lufs))])).0.level, want, "{lufs}");
        }
    }

    #[test]
    fn old_crossfeed_and_virtualizer_become_headphone_sound() {
        for (crossfeed, virtualizer, want) in [(0.0, 0.0, HeadphoneSound::Off), (4.5, 0.0, HeadphoneSound::Natural), (9.5, 0.0, HeadphoneSound::Natural), (0.0, 0.3, HeadphoneSound::Wide), (3.0, 1.0, HeadphoneSound::Wide)] {
            let raw = old(&[("crossfeedDb", decimal(crossfeed)), ("virtualizer", decimal(virtualizer))]);
            assert_eq!(open_old("old-headphone", &raw).0.headphone, want, "{crossfeed} dB, {virtualizer}");
        }
    }

    #[test]
    fn old_compressor_controls_become_nearest_preset() {
        let gentle = [("compThresholdDb", -16.0), ("compRatio", 2.0), ("compAttackMs", 20.0), ("compReleaseMs", 250.0), ("compMakeupDb", 2.5), ("compKneeDb", 6.0)];
        let strong = [("compThresholdDb", -28.0), ("compRatio", 5.0), ("compAttackMs", 5.0), ("compReleaseMs", 120.0), ("compMakeupDb", 8.0), ("compKneeDb", 8.0)];
        let quick = [("compThresholdDb", -20.0), ("compRatio", 8.0), ("compAttackMs", 1.0), ("compReleaseMs", 150.0), ("compMakeupDb", 4.0), ("compKneeDb", 6.0)];
        for (knobs, want) in [(gentle, CompressorPreset::Light), (strong, CompressorPreset::Car), (quick, CompressorPreset::Night)] {
            let mut raw = old(&[("compressor", flag(true))]);
            raw.extend(knobs.iter().map(|(k, v)| (k.to_string(), decimal(*v))));
            let p = open_old("old-compressor", &raw).0;
            assert_eq!(p.compressor, Some(want), "{knobs:?}");
        }
    }

    /// The compressor and autofill were a switch with a pick of their own: on, the pick; off, Off. Stored
    /// once as the choice, without the old keys, and a sound profile reads the same.
    #[test]
    fn a_switch_and_its_pick_become_one_choice() {
        let cases = [
            (true, 2, true, 1, Some(CompressorPreset::Night), Some(AutoFillKind::Albums)),
            (false, 2, false, 1, None, None),
            (true, 0, true, 0, Some(CompressorPreset::Light), Some(AutoFillKind::Songs)),
        ];
        for (on, preset, fill, kind, compressor, auto_fill) in cases {
            let raw = HashMap::from([
                ("compressor".to_string(), flag(on)),
                ("compressorPreset".to_string(), number(preset)),
                ("autoFill".to_string(), flag(fill)),
                ("autoFillKind".to_string(), number(kind)),
            ]);
            let (p, stored) = open_old("switched", &raw);
            assert_eq!((p.compressor, p.auto_fill), (compressor, auto_fill), "{raw:?}");
            assert!(!stored.contains_key("compressorPreset") && !stored.contains_key("autoFillKind"), "{stored:?}");
            assert!(!crate::settings::switched(&stored), "stored as the choice");
            let profile = format!(r#"{{"compressor":{on},"compressorPreset":{preset}}}"#);
            assert_eq!(crate::settings::legacy_sound(&profile).unwrap().effects.compressor, compressor, "{profile}");
        }
    }

    #[test]
    fn old_bass_boost_becomes_the_equalizer_shelf() {
        // The graphic equalizer off: on, flat but for the shelf, its pre-amp automatic.
        let p = open_old("old-bass-graphic", &old(&[("bassBoostDb", decimal(6.0))])).0;
        assert!(p.eq_enabled && p.eq_mode == EqMode::Graphic && p.eq_preamp_db.is_none());
        assert!(p.eq_graphic[0] > 4.0 && p.eq_graphic[9].abs() < 0.1, "{:?}", p.eq_graphic);
        let shelf = nori_audio::dsp::bass_shelf(6.0);
        let want = nori_audio::graphic::sliders_for(&[nori_audio::dsp::Band::from(&shelf)], 10, EQ_RANGES.gain.max as f64);
        assert_eq!(p.eq_graphic, want.iter().map(|v| EQ_RANGES.gain.hold(*v as f32)).collect::<Vec<_>>(), "the same curve as the bass boost");
        // A parametric equalizer in use keeps its bands and gains the shelf, its own pre-amp making room.
        let raw = old(&[("bassBoostDb", decimal(4.0)), ("eqMode", number(0)), ("eqEnabled", flag(true)), ("eqBands", PrefValue::Text { v: "0:1000.0:-2.0:1.0:0".into() }), ("eqPreampDb", decimal(-1.0))]);
        let p = open_old("old-bass-parametric", &raw).0;
        assert_eq!(p.eq_bands, [band_from(0, 1000.0, -2.0, 1.0, 0), band_from(8, 100.0, 4.0, 0.8, 0)]);
        assert_eq!(p.eq_preamp_db, Some(-5.0));
        assert!(!open_old("old-no-bass", &old(&[("bassBoostDb", decimal(0.0))])).0.eq_enabled, "no boost: the equalizer as it was");
    }

    #[test]
    fn pure_black_with_the_dark_theme_becomes_midnight() {
        use ThemeMode::*;
        // (theme, pure black) -> theme; 0 is the system's, 1 light, 2 dark.
        for (theme, pure_black, want) in [(2, true, Midnight), (2, false, Dark), (0, true, System), (1, true, Light), (3, false, Midnight)] {
            let raw = old(&[("theme", number(theme)), ("amoled", flag(pure_black)), ("coverColorsOn", PrefValue::Text { v: "PAGES".into() })]);
            let (p, stored) = open_old("pure-black", &raw);
            assert_eq!(p.theme, want, "theme {theme}, pure black {pure_black}");
            assert!(!stored.contains_key("amoled") && !stored.contains_key("coverColorsOn"), "{stored:?}");
            assert_eq!(stored, save(&p), "stored once, as read");
        }
    }

    #[test]
    fn old_picks_become_conditions() {
        use crate::settings::AwakeWhen as A;
        use crate::settings::HideBarWhen as H;
        let bars = [(0, vec![]), (1, vec![H::Sideways]), (2, vec![H::Upright]), (3, vec![H::Sideways, H::Upright]), (4, vec![H::Protected])];
        for (pick, want) in bars {
            let (p, stored) = open_old("old-bars", &old(&[("hideStatusBar", number(pick)), ("hideGestureBar", number(pick))]));
            assert_eq!(p.hide_status_bar, want, "{pick}");
            assert!(!stored.contains_key("hideStatusBar") && !stored.contains_key("hideGestureBar"), "{stored:?}");
        }
        let awake = [(0, vec![]), (1, vec![A::Sideways]), (2, vec![A::Charging]), (3, vec![A::Sideways, A::Charging]), (4, vec![A::Sideways, A::Upright])];
        for (pick, want) in awake {
            assert_eq!(open_old("old-awake", &old(&[("keepAwake", number(pick))])).0.keep_awake, want, "{pick}");
        }
        // Stored by 0.6.3's first builds, with no key of 0.6.2's left.
        let raw = HashMap::from([("coverColorsWhere".to_string(), number(2)), ("keepAwake".to_string(), number(4)), ("motion".to_string(), number(2))]);
        let (p, stored) = open_old("old-places", &raw);
        assert_eq!((p.keep_awake, p.motion), (vec![A::Sideways, A::Upright], crate::settings::Motion::Eink));
        assert_eq!(stored, save(&load(&stored)), "stored once, as read");
        assert!(!crate::settings::PICK_KEYS.iter().any(|k| stored.contains_key(*k)) && !stored.contains_key("coverColorsWhere"), "{stored:?}");
    }

    #[test]
    fn old_motion_switches_become_motion() {
        use crate::settings::Motion::*;
        for (reduce, eink, want) in [(false, false, Full), (true, false, Reduced), (false, true, Eink), (true, true, Eink)] {
            let raw = old(&[("reduceMotion", flag(reduce)), ("einkScreen", flag(eink)), ("animateAnyway", flag(false))]);
            assert_eq!(open_old("old-motion", &raw).0.motion, want, "reduce {reduce}, e-ink {eink}");
        }
    }

    #[test]
    fn old_crossfade_fades_become_the_longer() {
        for (length, fade_in, fade_out, want) in [(6, 0, 0, 6), (6, 2, 4, 4), (8, 1, 0, 8), (4, 6, 2, 4), (0, 2, 2, 0)] {
            let raw = old(&[("crossfadeSec", number(length)), ("crossfadeInSec", number(fade_in)), ("crossfadeOutSec", number(fade_out))]);
            assert_eq!(open_old("old-crossfade", &raw).0.crossfade_sec, want, "{length} s, in {fade_in}, out {fade_out}");
        }
    }

    #[test]
    fn old_playlist_descriptions_become_playlist_notes() {
        for shown in [false, true] {
            let raw = old(&[("playlistDescriptions", flag(shown)), ("hideImportNotes", flag(!shown))]);
            assert_eq!(open_old("old-notes", &raw).0.playlist_notes, shown);
        }
    }

    /// The database's file alone, without its log, holds what was written before a checkpoint.
    #[test]
    fn a_checkpoint_moves_the_log_into_the_file() {
        let dir = nori_testdir::TempDir::new("settings-checkpoint");
        let path = dir.join("nori.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let alone = |copy: &str| -> Option<String> {
            let copy = dir.join(copy).display().to_string();
            std::fs::copy(&path, &copy).unwrap();
            db::open_app(&copy).unwrap().query_row("SELECT value FROM app_kv WHERE key='kept'", [], |r| r.get(0)).optional().unwrap()
        };
        settings.keep_app_value("kept", "here".into());
        settings.writer.flush();
        assert_eq!(alone("before.db"), None, "only the log has it");
        settings.clone().checkpoint();
        settings.writer.flush();
        assert_eq!(alone("after.db").as_deref(), Some("here"));
    }

    /// The page cache goes with a checkpoint, the pages other connections read included.
    #[test]
    fn a_checkpoint_empties_every_connections_cache() {
        let dir = nori_testdir::TempDir::new("settings-checkpoint-cache");
        let path = dir.join("nori.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let c = db::open(&path, "s").unwrap();
        c.execute_batch("CREATE TABLE big(v); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<500) INSERT INTO big SELECT randomblob(4000) FROM n;").unwrap();
        let used = || {
            let (mut now, mut high) = (0, 0);
            // SAFETY: reads a counter of an open connection.
            unsafe { rusqlite::ffi::sqlite3_db_status(c.handle(), rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED, &mut now, &mut high, 0) };
            now
        };
        assert_eq!(c.query_row("SELECT sum(length(v)) FROM big", [], |r| r.get::<_, i64>(0)).unwrap(), 2_000_000);
        assert!(used() > 1_000_000);
        settings.clone().checkpoint();
        settings.writer.flush();
        assert!(used() < 200_000);
    }

    /// Asking for a checkpoint waits for nothing, a repair holding the settings included: Android asks
    /// on its main thread.
    #[test]
    fn asking_for_a_checkpoint_waits_for_no_repair() {
        let dir = nori_testdir::TempDir::new("settings-checkpoint-waits");
        let settings = Settings::new();
        settings.open(&dir.join("nori.db").display().to_string()).unwrap();
        let repairing = settings.kept.write();
        let (asked, returned) = std::sync::mpsc::channel();
        let other = settings.clone();
        let asker = std::thread::spawn(move || {
            other.checkpoint();
            let _ = asked.send(());
        });
        // Back while the repair still holds the settings, or stuck on its lock.
        let back = returned.recv_timeout(nori_testdir::STUCK);
        drop(repairing);
        asker.join().unwrap();
        assert!(back.is_ok(), "the caller waited for the repair");
        settings.writer.flush();
    }

    fn old_profiles(c: &Connection) {
        c.execute_batch("DROP TABLE profiles; CREATE TABLE profiles(name TEXT PRIMARY KEY, json TEXT NOT NULL, outputs TEXT NOT NULL DEFAULT '') WITHOUT ROWID").unwrap();
    }

    #[test]
    fn old_sound_profiles_are_stored_new() {
        let dir = nori_testdir::TempDir::new("old-profiles");
        let path = dir.join("nori.db").display().to_string();
        let profile = r#"{"eqEnabled":false,"eqMode":1,"crossfeedDb":4.5,"crossfeedHz":700.0,"virtualizer":0.0,"bassBoostDb":3.0,"compressor":true,"compThresholdDb":-28.0,"compRatio":5.0,"compAttackMs":5.0,"compReleaseMs":120.0,"compMakeupDb":8.0,"compKneeDb":8.0,"replayGain":2,"preampDb":1.0,"crossfadeSec":4}"#;
        {
            let c = db::open_app(&path).unwrap();
            old_table(&c, &stored_062(false));
            old_profiles(&c);
            c.execute("INSERT INTO profiles(name, json, outputs) VALUES('Car', ?1, 'USB: DAC'), ('broken', '{', 'Wired'), ('bytes', x'FF', '')", [profile]).unwrap();
        }
        SettingsStore::open(&path, Writer::default()).unwrap();
        let db = db::open_app(&path).unwrap();
        let s: SoundSettings = db.query_row("SELECT sound FROM profiles WHERE name='Car'", [], |r| db::unpack(r, 0)).unwrap();
        assert_eq!((s.effects.headphone, s.effects.compressor), (HeadphoneSound::Natural, Some(CompressorPreset::Car)));
        assert!(s.eq_enabled && s.eq_graphic[0] > 2.0, "the bass boost on the equalizer");
        assert_eq!(crate::settings::legacy_sound(profile).unwrap(), s, "read the same before it is stored again");
        db.execute_batch("CREATE TRIGGER already_moved BEFORE UPDATE ON profiles BEGIN SELECT RAISE(FAIL, 'converted twice'); END").unwrap();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        assert_eq!(settings.sound_profiles().unwrap(), [SoundProfile { name: "Car".into(), sound: s, outputs: vec!["USB: DAC".into()] }]);
        assert_eq!(db.query_row("SELECT sound FROM profiles WHERE name='broken' AND outputs='Wired'", [], |r| r.get::<_, String>(0)).unwrap(), "{");
        assert_eq!(db.query_row("SELECT sound FROM profiles WHERE name='bytes'", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), [0xff]);
    }
}
