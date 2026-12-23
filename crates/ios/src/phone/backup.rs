//! Sealed backups of the settings, sound profiles and plugins (`nori-backup`).

use std::path::Path;

use nori_core::backup::{self, BackupError};
use nori_core::transport::block_on;
use nori_plugins::PluginReturn;
use serde_json::{json, Value};

use super::{open, plugged, Answer, Failed};

fn refused(e: BackupError) -> Failed {
    let why = match e {
        BackupError::NoPassword => "NoPassword",
        BackupError::WrongPassword => "WrongPassword",
        BackupError::NotABackup => "NotABackup",
        BackupError::Newer => "Newer",
        BackupError::Damaged => "Damaged",
        BackupError::Database => "Database",
    };
    Failed::Refused(why.into(), None)
}

fn file(e: std::io::Error) -> Failed {
    Failed::Refused("File".into(), Some(e.to_string()))
}

pub(super) fn make(path: &Path, password: &str) -> Answer {
    let p = plugged().ok_or(Failed::Closed)?;
    let sealed = backup::make(&p.settings, &p.host, password).map_err(refused)?;
    std::fs::write(path, sealed).map_err(file)?;
    Ok(Value::Null)
}

/// `{plugins: [{id, back, detail}], warning, pairing, reopen}`: how each plugin came back (`detail` its version, or
/// why it didn't), whether some favorites could not be saved, whether the backup's device was
/// paired and this one is not, and whether another profile is in use now.
pub(super) fn restore(path: &Path, password: &str) -> Answer {
    let p = plugged().ok_or(Failed::Closed)?;
    let bytes = std::fs::read(path).map_err(file)?;
    let restored = block_on(backup::restore(&p.settings, &p.host, &bytes, password)).map_err(refused)?;
    // With no profile open yet (the welcome screen), the first opened reads the settings restored.
    let _ = open(|s| s.backup_restored(&restored.settings));
    let plugins: Vec<Value> = restored
        .plugins
        .iter()
        .map(|p| {
            let back = match &p.outcome {
                PluginReturn::AsKept => "asKept",
                PluginReturn::FromFile => "fromFile",
                PluginReturn::Other { .. } => "other",
                PluginReturn::Unavailable { .. } => "unavailable",
            };
            let detail = match &p.outcome {
                PluginReturn::Other { version } => version.clone(),
                PluginReturn::Unavailable { reason } => reason.clone(),
                _ => String::new(),
            };
            json!({ "id": p.id, "back": back, "detail": detail })
        })
        .collect();
    Ok(json!({ "plugins": plugins, "pairing": restored.pairing_not_restored, "warning": restored.warning.is_some(), "reopen": restored.settings.server }))
}
