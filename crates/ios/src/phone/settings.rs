//! The shared settings pages (`nori_settings::settings_pages`) as the iPhone draws them. The words are the
//! app's.

use std::path::Path;

use nori_core::settings::StoredPrefs;
use nori_core::settings_model::{self, Output, SettingsState};
use nori_core::settings_pages::{self, PageFacts, RowItem, SettingsClient, SettingsPage, SettingsPart, SettingsRow};
use serde_json::{json, Value};

use super::{open, Answer, Failed};
use crate::session::with_session;

const CLIENT: SettingsClient = SettingsClient::Iphone;

fn prefs(dir: &Path) -> StoredPrefs {
    crate::app::app(dir).ok().and_then(|a| a.settings.current()).unwrap_or_default()
}

/// The parts the open profile offers; with none open, what any profile does.
fn parts() -> Vec<SettingsPart> {
    with_session(|s| s.rules().settings).unwrap_or_else(|| nori_core::browse::profile_rules(false).settings)
}

pub(super) fn pages(_dir: &Path) -> Value {
    settings_pages::pages(CLIENT, &parts()).iter().map(|p| format!("{p:?}")).collect::<Vec<_>>().into()
}

/// A cache is being cleared: its button says so until the session tells it is done.
static CLEARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn clearing(on: bool) {
    CLEARING.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// What the pages read of this device. The music folders come apart (`nori_ios_music_folders`), as they
/// wait on the server.
fn facts() -> PageFacts {
    let mut f = PageFacts { parts: parts(), storage_busy: CLEARING.load(std::sync::atomic::Ordering::Relaxed), ..PageFacts::default() };
    with_session(|s| {
        f.library_download = s.rules().library_download;
        f.indexed_songs = s.core.index_size().map_or(0, |i| i.songs);
        f.syncing = s.syncing();
        f.stream_bytes = s.store.as_ref().map_or(0, |st| st.cache_bytes()) as i64;
        f.cover_bytes = s.covers.as_ref().map_or(0, |l| l.disk_bytes()) as i64;
        f.lyrics_bytes = s.core.lyrics_cache_bytes().max(0);
        if let Ok(unsent) = s.client.unsent() {
            (f.unsent_waiting, f.unsent_dropped) = (unsent.waiting, unsent.dropped);
        }
    });
    f
}

/// How much of the library the offline index holds: songs, albums, artists.
fn index() -> [u32; 3] {
    with_session(|s| s.core.index_size().ok()).flatten().map_or([0; 3], |i| [i.songs, i.albums, i.artists])
}

/// Each profile's downloads in bytes, by its name; null for one removed since. None where one has them all.
fn downloads_by_profile() -> Vec<Value> {
    with_session(|s| {
        let all = s.core.downloads_by_profile().unwrap_or_default();
        if all.len() < 2 {
            return Vec::new();
        }
        let servers = s.core.session.settings.prefs(|p| p.servers.clone());
        all.into_iter().map(|d| {
            let name = servers.iter().find(|p| nori_core::settings::server_db_id(&p.id) == d.profile).map(crate::account::label);
            json!({ "name": name, "bytes": s.store.as_ref().map_or(0, |st| st.download_bytes_of(&d.files)) })
        }).collect()
    })
    .unwrap_or_default()
}

fn row(r: &SettingsRow, state: &SettingsState, f: &PageFacts) -> Value {
    let item = match &r.item {
        RowItem::Setting { spec, value, chips } => {
            json!({ "kind": "setting", "name": spec.name, "type": format!("{:?}", spec.kind), "options": spec.options, "min": spec.min, "max": spec.max, "value": value, "chips": chips, "costs": state.uses_beat_model })
        }
        RowItem::Note { note } => json!({ "kind": "note", "note": format!("{note:?}") }),
        RowItem::Link { to } => json!({ "kind": "link", "to": format!("{to:?}"), "eq": format!("{:?}", state.eq_status), "sources": state.lyrics_sources.iter().filter(|s| s.on).count() }),
        RowItem::Action { action } => {
            use settings_pages::SettingsAction as A;
            let bytes = match action {
                A::ClearStream => f.stream_bytes,
                A::ClearCovers => f.cover_bytes,
                A::ClearLyrics => f.lyrics_bytes,
                _ => 0,
            };
            json!({ "kind": "action", "action": format!("{action:?}"), "libraryDownload": format!("{:?}", f.library_download), "bytes": bytes, "index": index(), "syncing": f.syncing, "busy": f.storage_busy, "coversFailed": with_session(|s| s.core.index_size().ok().map(|i| i.pictures_failed)).flatten() })
        }
        RowItem::Stored => json!({ "kind": "stored", "profiles": downloads_by_profile(), "stream": f.stream_bytes, "covers": f.cover_bytes, "lyrics": f.lyrics_bytes }),
        RowItem::Server { index } => json!({ "kind": "server", "index": index }),
        RowItem::MusicFolder { index, on, tapped } => json!({ "kind": "folder", "index": index, "on": on, "tapped": tapped }),
        RowItem::LyricsSource { index } => match state.lyrics_sources.get(*index as usize) {
            Some(s) => json!({ "kind": "lyricsSource", "id": s.id, "on": s.on, "needsKey": s.needs_key, "keySet": s.key_set, "key": format!("{:?}", s.key), "asksKey": s.asks_key_on_enable }),
            None => Value::Null,
        },
        RowItem::HomeRow { row, on } => json!({ "kind": "homeRow", "name": format!("{row:?}"), "on": on }),
        RowItem::CompressionMeter => json!({ "kind": "compression" }),
        RowItem::Unsent { waiting, dropped } => json!({ "kind": "unsent", "waiting": waiting, "dropped": dropped }),
    };
    json!({ "item": item, "shown": r.shown, "enabled": r.enabled, "depth": r.depth })
}

fn sections(page: SettingsPage, p: &StoredPrefs, state: &SettingsState, f: &PageFacts) -> Value {
    settings_pages::page(page, CLIENT, p, state, f)
        .into_iter()
        .map(|s| json!({ "id": format!("{:?}", s.id), "rows": s.rows.iter().map(|r| row(r, state, f)).collect::<Vec<_>>() }))
        .collect::<Vec<_>>()
        .into()
}

pub(super) fn page(dir: &Path, name: &str) -> Answer {
    let page = SettingsPage::ALL.into_iter().find(|p| format!("{p:?}") == name).ok_or_else(|| Failed::Refused("unknown".into(), Some(name.into())))?;
    let p = prefs(dir);
    Ok(sections(page, &p, &settings_model::state(&p, Output::default()), &facts()))
}

pub(super) fn all(dir: &Path) -> Answer {
    let (p, f) = (prefs(dir), facts());
    let state = settings_model::state(&p, Output::default());
    let mut shown = settings_pages::pages(CLIENT, &f.parts);
    shown.push(SettingsPage::HomeRows);
    Ok(shown.into_iter().map(|page| json!({ "page": format!("{page:?}"), "sections": sections(page, &p, &state, &f) })).collect::<Vec<_>>().into())
}

/// The settings in effect, a plugin's overrides over the stored ones.
pub(super) fn values(dir: &Path) -> Value {
    let p = crate::app::app(dir).ok().and_then(|a| a.settings.effective()).unwrap_or_default();
    settings_model::specs().into_iter().filter_map(|s| Some((s.name.clone(), Value::String(settings_model::value_of(&p, &s.name)?)))).collect::<serde_json::Map<_, _>>().into()
}

/// What the settings ask of the screen: Android's rules (`App.kt`), in one answer.
pub(super) fn screen(dir: &Path, wide: bool, charging: bool, lyrics: bool) -> Value {
    screen_of(&crate::app::app(dir).ok().and_then(|a| a.settings.effective()).unwrap_or_default(), wide, charging, lyrics)
}

pub(super) fn screen_of(p: &StoredPrefs, wide: bool, charging: bool, lyrics: bool) -> Value {
    let awake = settings_model::keep_awake(p.keep_awake.clone(), wide, charging) || (lyrics && p.lyrics_keep_screen_on);
    let protecting = p.burn_in_protection && awake;
    json!({
        "awake": awake,
        "watchesCharging": settings_model::keep_awake_watches_charging(p.keep_awake.clone()),
        "protecting": protecting,
        "hideBar": settings_model::bar_hidden(p.hide_status_bar.clone(), wide, protecting),
        "dimAfterMs": settings_model::dim_after_ms(p.dim_when_idle).filter(|_| protecting),
        "dim": settings_model::dim_amount(p.dim_level),
    })
}

/// The saved sounds' names; each output's rows (`nori_ios_devices`) say which it is chosen for.
pub(super) fn sound_profiles() -> Answer {
    let profiles = open(|s| s.core.profiles())?.map_err(kept)?;
    Ok(profiles.into_iter().map(|p| p.name).collect::<Vec<_>>().into())
}

pub(super) fn sound_profile_save(name: String) -> Answer {
    open(|s| {
        let sound = s.core.session.settings.current().unwrap_or_default().sound();
        s.core.profile_save_sound(name, sound)
    })?
    .map_err(kept)?;
    Ok(Value::Null)
}

pub(super) fn sound_profile_apply(name: &str) -> Answer {
    let profiles = open(|s| s.core.profiles())?.map_err(kept)?;
    let Some(sound) = profiles.into_iter().find(|p| p.name == name).and_then(|p| nori_core::settings::sound_from_json(p.json)) else { return Ok(false.into()) };
    open(|s| {
        if let Some(change) = s.core.session.settings.change(|p| nori_core::settings::prefs_with_sound(p.clone(), sound)) {
            s.applied(change.effect);
        }
    })?;
    Ok(true.into())
}

pub(super) fn sound_profile_delete(name: String) -> Answer {
    open(|s| s.core.profile_delete(name))?.map_err(kept)?;
    Ok(Value::Null)
}

/// Why the database did not take or give a sound.
fn kept(e: impl std::fmt::Display) -> Failed {
    Failed::Refused("Database".into(), Some(e.to_string()))
}
