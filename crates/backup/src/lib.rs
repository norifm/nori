//! A backup: nori's settings (the server profiles and their passwords among them, their client
//! certificates' files and the pictures picked for them), the saved sound profiles, the favorites kept on this device and the installed plugins (their order, being on and
//! held, their stores with their rows, overrides and secrets), in one file sealed with a password the
//! user sets as it is made (seal.rs). Restoring puts the settings back, the profiles and favorites here
//! kept beside the backup's, and reinstalls the plugins from their repos. The pairing with other devices
//! (nori-sync) is never in a backup: a restore says it was not restored.

mod seal;

use seal::Format;

use std::collections::HashMap;
use std::sync::Arc;

use nori_db::favorites::Favorite;
use nori_model::{alog, Starrable};
use nori_plugins::{KeptPlugins, PluginRestored, Plugins};
use nori_settings::pictures;
use nori_settings::settings::{legacy_sound, load, pinned_playlists, restored_profile, PrefValue, SavedServer, SettingChange, SoundProfile};
use nori_settings::settings_store::{legacy_settings, pins_sealed, BackupSettings, Settings};
use serde::{Deserialize, Serialize};

/// Why a backup couldn't be made or restored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum BackupError {
    #[error("no password")]
    NoPassword,
    #[error("the password could not unlock the backup or the backup header is damaged")]
    WrongPassword,
    #[error("not a nori backup")]
    NotABackup,
    #[error("made by a newer nori")]
    Newer,
    #[error("the backup contents are damaged or incomplete")]
    Damaged,
    #[error("could not read or write the backup data in the settings database")]
    Database,
}

/// Named MessagePack records inside the sealed file. Favorite records are already packed by the database.
#[derive(Debug, Serialize, Deserialize)]
struct Contents {
    settings: HashMap<String, PrefValue>,
    sound_profiles: Vec<SoundProfile>,
    plugins: KeptPlugins,
    favorites: Vec<(String, Favorite)>,
    #[serde(serialize_with = "nori_pack::binary::pairs", deserialize_with = "nori_pack::binary::read_pairs")]
    certificates: Vec<(String, Vec<u8>)>,
    #[serde(serialize_with = "nori_pack::binary::pairs", deserialize_with = "nori_pack::binary::read_pairs")]
    pictures: Vec<(String, Vec<u8>)>,
    /// Whether the device was paired. The pairing itself stays out.
    paired: bool,
}

impl Contents {
    fn encode(&self) -> Result<Vec<u8>, BackupError> {
        nori_pack::to_vec_named(self).map_err(|_| BackupError::Damaged)
    }

    fn decode(bytes: &[u8]) -> Result<Self, BackupError> {
        let mut input = nori_pack::Deserializer::new(bytes);
        let contents = Self::deserialize(&mut input).map_err(|_| BackupError::Damaged)?;
        if !input.is_empty() {
            return Err(BackupError::Damaged);
        }
        Ok(contents)
    }
}

/// Older backups stored settings and sounds as JSON strings and embedded each favorite's record.
fn legacy(bytes: &[u8]) -> Result<Contents, BackupError> {
    #[derive(Deserialize)]
    struct OldSound {
        name: String,
        json: String,
        outputs: Vec<String>,
    }

    #[derive(Deserialize)]
    struct OldFavorite {
        profile: String,
        kind: Starrable,
        id: String,
        record: serde_json::Value,
        sealed_ms: i64,
    }

    #[derive(Deserialize)]
    struct OldContents {
        settings: serde_json::Map<String, serde_json::Value>,
        #[serde(default)]
        sound_profiles: Vec<OldSound>,
        #[serde(default)]
        plugins: KeptPlugins,
        #[serde(default)]
        favorites: Vec<OldFavorite>,
        #[serde(default)]
        certificates: Vec<(String, Vec<u8>)>,
        #[serde(default)]
        pictures: Vec<(String, Vec<u8>)>,
        #[serde(default)]
        paired: bool,
    }

    let old: OldContents = serde_json::from_slice(bytes).map_err(|_| BackupError::Damaged)?;
    let mut sound_profiles = Vec::with_capacity(old.sound_profiles.len());
    for p in old.sound_profiles {
        let Some(sound) = legacy_sound(&p.json) else {
            alog::info("backup: skipped an unreadable sound profile");
            continue;
        };
        sound_profiles.push(SoundProfile { name: p.name, sound, outputs: p.outputs });
    }
    let mut favorites = Vec::with_capacity(old.favorites.len());
    for f in old.favorites {
        let favorite = match f.kind {
            Starrable::Playlist => Favorite::playlist(f.id, f.sealed_ms),
            _ => Favorite::new(f.kind, f.id, &f.record, f.sealed_ms).map_err(|_| BackupError::Damaged)?,
        };
        favorites.push((f.profile, favorite));
    }
    Ok(Contents { settings: legacy_settings(old.settings), sound_profiles, plugins: old.plugins, favorites, certificates: old.certificates, pictures: old.pictures, paired: old.paired })
}

/// Every profile's favorites kept on this device. None before the settings are open.
fn favorites(settings: &Settings) -> Result<Vec<(String, Favorite)>, BackupError> {
    let Some(db) = settings.app_db() else { return Ok(Vec::new()) };
    let every = nori_db::favorites::every(&db.lock());
    every.map_err(|e| database(e.into()))
}

/// Keep favorites beside those already here, under each profile's restored id.
fn restore_favorites(settings: &Settings, mut rows: Vec<(String, Favorite)>, backed: &[SavedServer], here: &[SavedServer]) -> Result<(), BackupError> {
    let Some(db) = settings.app_db() else { return Ok(()) };
    for (profile, _) in &mut rows {
        *profile = restored_profile(here, backed, profile);
    }
    let restored = nori_db::favorites::restore(&mut db.lock(), &rows);
    restored.map_err(|e| database(e.into()))
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Restored {
    pub warning: Option<RestoreWarning>,
    /// The settings now, their effect bits, and whether the profile in use changed.
    pub settings: SettingChange,
    /// Each plugin backed up, in its order, and how it came back.
    pub plugins: Vec<PluginRestored>,
    /// The backup's device was paired and this one is not: the client says pairing was not restored and
    /// offers Pair a device.
    pub pairing_not_restored: bool,
}

/// Settings were restored, but part of the backup could not be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RestoreWarning {
    #[error("Settings were restored, but some favorites could not be saved")]
    Favorites,
}

fn database(e: nori_model::CoreError) -> BackupError {
    alog::info(&format!("backup: {e}"));
    BackupError::Database
}

/// A backup of `settings` and `plugins`, sealed with `password`.
pub fn make(settings: &Settings, plugins: &Plugins, password: &str) -> Result<Vec<u8>, BackupError> {
    make_at(settings, plugins, password, seal::COST)
}

fn make_at(settings: &Settings, plugins: &Plugins, password: &str, cost: seal::Cost) -> Result<Vec<u8>, BackupError> {
    if password.is_empty() {
        return Err(BackupError::NoPassword);
    }
    let BackupSettings { values: backed, servers, sound_profiles } = settings.backed_up_profiles().map_err(database)?;
    let dir = settings.data_dir();
    let certificates = dir.as_ref().map(|dir| nori_cert::client_cert_files(dir, &servers)).unwrap_or_default();
    let pictures = dir.as_ref().map(|dir| pictures::picture_files(dir, &servers)).unwrap_or_default();
    let contents = Contents { settings: backed, sound_profiles, plugins: plugins.kept(), favorites: favorites(settings)?, certificates, pictures, paired: nori_sync::paired(settings) };
    seal::seal(Format::MessagePack, &contents.encode()?, password, cost)
}

/// Restores the settings and sound profiles together, then the favorites kept on this device and
/// the plugins, fetched through the open profile's connection. Nothing changes when the file can't be opened.
pub async fn restore(settings: &Settings, plugins: &Plugins, file: &[u8], password: &str) -> Result<Restored, BackupError> {
    restore_selected(settings, plugins, file, password, true).await
}

async fn restore_selected(settings: &Settings, plugins: &Plugins, file: &[u8], password: &str, restore_plugins: bool) -> Result<Restored, BackupError> {
    let (format, bytes) = seal::open(file, password)?;
    let mut contents = match format {
        Format::Json => legacy(&bytes)?,
        Format::MessagePack => Contents::decode(&bytes)?,
    };
    drop(bytes);
    // Before the profiles that use them open.
    let dir = settings.data_dir();
    if let Some(dir) = &dir {
        for (name, p12) in &contents.certificates {
            if let Err(e) = nori_cert::keep_client_cert_file(dir, name, p12) {
                alog::info(&format!("backup: client certificate {name}: {e}"));
            }
        }
    }
    let restored = load(&contents.settings);
    let backed = restored.servers.clone();
    // A backup from before pins were seals: its pinned playlists are sealed here.
    let pins = pinned_playlists(&contents.settings, &backed);
    contents.favorites.extend(pins_sealed(&pins, nori_db::now_ms()));
    let change = settings.restore(restored, &contents.sound_profiles, |profiles| pictures_kept(dir.as_deref(), &contents.pictures, profiles)).map_err(database)?;
    let warning = restore_favorites(settings, contents.favorites, &backed, &change.prefs.servers).err().map(|_| RestoreWarning::Favorites);
    let plugins = if restore_plugins {
        plugins.restore(contents.plugins).await
    } else {
        // The global plugin switch is a setting. Leave packages, repos and plugin stores alone.
        plugins.switched();
        Vec::new()
    };
    Ok(Restored { settings: change, plugins, warning, pairing_not_restored: contents.paired && !nori_sync::paired(settings) })
}

/// Keeps under `dir` the backup's pictures the `restored` profiles show, and none another one here
/// replaced; the names of those it couldn't keep.
fn pictures_kept(dir: Option<&std::path::Path>, backed: &[(String, Vec<u8>)], restored: &[SavedServer]) -> Vec<String> {
    let shown = |name: &String| restored.iter().any(|s| s.own_picture.as_ref() == Some(name));
    backed
        .iter()
        .filter(|(name, _)| shown(name))
        .filter(|(name, png)| {
            let kept = dir.ok_or_else(|| std::io::Error::other("no data directory")).and_then(|dir| pictures::keep_picture_file(dir, name, png));
            kept.inspect_err(|e| alog::info(&format!("backup: profile picture {name}: {e}"))).is_err()
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// [`make`] for the platform.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn backup_make(settings: Arc<Settings>, plugins: Arc<Plugins>, password: String) -> Result<Vec<u8>, BackupError> {
    make(&settings, &plugins, &password)
}

/// [`restore`] for the platform. Restoring plugins can download executable code from their repos.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub async fn backup_restore(settings: Arc<Settings>, plugins: Arc<Plugins>, file: Vec<u8>, password: String, restore_plugins: bool) -> Result<Restored, BackupError> {
    restore_selected(&settings, &plugins, &file, &password, restore_plugins).await
}

/// The name a new backup file is offered under.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn backup_file_name() -> String {
    "nori.noribackup".into()
}

#[cfg(test)]
mod tests;
