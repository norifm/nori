use super::*;
use serde_json::json;

fn ask(dir: &Path, ask: Value) -> Value {
    let ask: Ask = serde_json::from_value(ask).expect("an ask the library knows");
    sealed(answered(dir, ask))
}

/// Every setting on a page is one the app can show and set, on a page the root lists or links to.
#[test]
fn the_settings_pages_come_as_the_core_lays_them_out() {
    // An open jam guest restricts the pages even when the settings directory is different.
    let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = nori_testdir::TempDir::new("ios-phone-settings");
    let pages = ask(dir.path(), json!({ "ask": "settingsPages" }))["value"].clone();
    assert_eq!(pages, json!(["Servers", "Playing", "Sound", "Look", "Lyrics", "LyricsSources", "Library", "Devices", "Data", "About"]));
    let all = ask(dir.path(), json!({ "ask": "settingsAll" }))["value"].clone();
    let rows: Vec<&Value> = all.as_array().unwrap().iter().flat_map(|p| p["sections"].as_array().unwrap()).flat_map(|s| s["rows"].as_array().unwrap()).collect();
    let names: Vec<&str> = rows.iter().filter_map(|r| r["item"]["name"].as_str()).collect();
    assert!(names.contains(&"autoMix") && names.contains(&"mobile"), "{names:?}");
    assert!(!names.contains(&"offload") && !names.contains(&"bitPerfect"), "iOS has neither");
    assert!(rows.iter().all(|r| !r["item"].is_null()), "every row is one the app draws");
}

/// Home's rows go by the name `nori_ios_home_row_set` takes, or the page can neither name nor switch them.
#[test]
fn home_rows_carry_the_name_their_switch_takes() {
    let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = nori_testdir::TempDir::new("ios-phone-home-rows");
    let sections = ask(dir.path(), json!({ "ask": "settingsPage", "page": "HomeRows" }))["value"].clone();
    let mut names: Vec<_> = sections.as_array().unwrap().iter().flat_map(|s| s["rows"].as_array().unwrap()).filter(|r| r["item"]["kind"] == "homeRow").map(|r| r["item"]["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), nori_core::settings::HomeRow::every().len());
    names.sort_unstable();
    // The names Say.homeRow can translate, each offered once.
    assert_eq!(names, ["Frequent", "NewReleases", "Newest", "Playlists", "Random", "Recent", "Starred", "TopSongs"]);
}

#[test]
fn the_app_sends_typed_edits_and_full_width_plugin_flags() {
    let parse = serde_json::from_value::<Ask>;
    let band = json!({ "ask":"eqTyped", "index":0, "field":"q", "text":"1.0" });
    assert!(matches!(parse(band), Ok(Ask::EqTyped { field: BandField::Q, .. })));
    assert!(matches!(parse(json!({ "ask":"settingsDo", "action":"ClearStream" })), Ok(Ask::SettingsDo { action: Chore::ClearStream })));
    assert!(parse(json!({ "ask":"jamSet", "what":"unknown", "on":true })).is_err());
    let flags = json!({ "flags": u64::MAX });
    let edit = json!({ "ask":"pluginSet", "id":"a", "row":"b", "value":flags });
    let Ask::PluginSet { value, .. } = parse(edit).unwrap() else { unreachable!() };
    assert_eq!(plugins::RowValue::serialize(&value, serde_json::value::Serializer).unwrap(), flags);
}

/// An ask misspelled or from a newer app is refused, never a crash.
#[test]
fn an_unknown_ask_is_refused() {
    let door = |ask: Value| unsafe { crate::value::take(nori_ios_phone(std::ptr::null(), Some(Box::new(ask)))) };
    let named = |name: &std::ffi::CStr| unsafe { crate::value::take(nori_ios_phone_named(std::ptr::null(), name.as_ptr())) };
    assert_eq!(named(c"fly")["refused"], "unknown");
    assert_eq!(named(c"pluginSet")["refused"], "unknown", "missing required fields");
    assert_eq!(named(c"settingsPages"), door(json!({"ask":"settingsPages"})));
    for ask in [json!({"ask":"fly"}), Value::Null, json!([]), json!({"ask":"pluginPlace", "id":"a", "index":-1})] {
        assert_eq!(door(ask)["refused"], "unknown");
    }
    let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(door(json!({"ask":"jamEnd"}))["refused"], "closed", "no session is open");
}

#[test]
fn the_smart_editor_opens_blank_and_says_what_is_wrong() {
    let dir = nori_testdir::TempDir::new("ios-phone-smart");
    let draft = ask(dir.path(), json!({ "ask": "smartOpen", "id": "" }))["value"].clone();
    assert_eq!(draft["id"], "");
    assert_eq!(draft["rules"].as_array().unwrap().len(), 1, "one rule to fill in");
    // Each ready made one opens as a copy with its own rules.
    for p in nori_core::smart::smart_defaults() {
        let copy = ask(dir.path(), json!({ "ask": "smartOpen", "id": p.id }))["value"].clone();
        assert_eq!((copy["id"].as_str(), copy["builtin"].as_u64()), (Some(""), p.builtin.map(|b| b as u64)), "{copy}");
        assert!(copy["rules"].as_array().is_some_and(|r| !r.is_empty()), "{copy}");
    }
    let schema = ask(dir.path(), json!({ "ask": "smartSchema" }))["value"].clone();
    assert!(schema["ops"]["title"].as_array().unwrap().contains(&json!("contains")));
    let mut grouped = draft;
    grouped["rules"] = json!([{"field":"starred","op":"isTrue","value":""}]);
    grouped["groups"] = json!([{"all":false,"rules":[{"field":"year","op":"is","value":"soon"}]}]);
    let refused = ask(dir.path(), json!({"ask":"smartSave","draft":grouped}));
    assert_eq!(refused["refused"], "SmartNotNumber", "{refused}");
    let wrong = json!({ "id": "", "name": "x", "all": true, "rules": [{ "field": "year", "op": "is", "value": "soon" }], "sort": "random", "descending": false, "limit": 0 });
    let refused = ask(dir.path(), json!({ "ask": "smartSave", "draft": wrong }));
    assert_eq!(refused["refused"], "SmartNotNumber", "{refused}");
}

/// The first frame can render before loading any repository or opening a session.
#[test]
fn welcome_has_library_and_service_rows_before_the_catalog() {
    let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = nori_testdir::TempDir::new("ios-phone-welcome");
    let response = ask(dir.path(), json!({ "ask": "welcomeChoices", "offered": [] }));
    let rows = &response["value"];
    assert_eq!(rows["library"][0], json!({ "id": "subsonic", "running": true }));
    assert_eq!(rows["featured"][0], json!({ "id": "fm.nori.youtube-music", "service": "YouTubeMusic", "running": false }));
    assert_eq!(rows["featured"][1], json!({ "id": "fm.nori.soundcloud", "service": "SoundCloud", "running": false }));
    assert_eq!(rows["more"], json!([]));
}

/// A plugin is shown before it is installed, installed as shown, set and removed, all interpreted.
#[test]
fn a_plugin_installs_runs_and_goes() {
    let _turn = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = nori_testdir::TempDir::new("ios-phone-plugins");
    crate::app::app(dir.path()).unwrap();
    let package = nori_plugins::testing::fixture("");
    let shown = ask(dir.path(), json!({ "ask": "pluginPreviewFile", "path": package, "lang": "en" }));
    let id = shown["value"]["card"]["id"].as_str().unwrap_or_else(|| panic!("{shown}")).to_string();
    assert_eq!(shown["value"]["signed"], false, "a file is unsigned");
    assert_eq!(ask(dir.path(), json!({ "ask": "pluginInstall" }))["value"], json!(id));
    assert_eq!(ask(dir.path(), json!({ "ask": "pluginInstall" }))["refused"], "gone", "what was shown installs once");
    let cards = || ask(dir.path(), json!({ "ask": "plugins", "lang": "en" }))["value"]["cards"].clone();
    assert_eq!(cards()[0]["enabled"], true);
    assert!(plugged().unwrap().host.worker(&id).is_some(), "it runs in the interpreter");
    ask(dir.path(), json!({ "ask": "pluginTurn", "id": id, "on": false }));
    assert_eq!(cards()[0]["enabled"], false);
    ask(dir.path(), json!({ "ask": "pluginUninstall", "id": id }));
    assert_eq!(cards(), json!([]));
    home_hears_of_its_plugins();
    sources_are_heard_of();
}

/// A plugin that offers its music is told of as it comes and goes, once: the first run picks it once installed.
fn sources_are_heard_of() {
    let dir = nori_testdir::TempDir::new("ios-phone-sources");
    let package = nori_plugins::testing::fixture("");
    let shown = ask(dir.path(), json!({ "ask": "pluginPreviewFile", "path": package, "lang": "en" }));
    let id = shown["value"]["card"]["id"].as_str().unwrap_or_else(|| panic!("{shown}")).to_string();
    plugins::sources_moved();
    for (change, offered) in [
        (json!({ "ask": "pluginInstall" }), true),
        (json!({ "ask": "pluginTurn", "id": id, "on": false }), false),
        (json!({ "ask": "pluginTurn", "id": id, "on": true }), true),
        (json!({ "ask": "pluginUninstall", "id": id }), false),
    ] {
        ask(dir.path(), change.clone());
        assert!(plugins::sources_moved(), "{change}");
        assert!(!plugins::sources_moved(), "told once: {change}");
        assert_eq!(crate::kinds().providers().iter().any(|p| p.kind.id() == id), offered, "{change}");
        let choices = ask(dir.path(), json!({ "ask": "welcomeChoices", "offered": [id] }));
        assert_eq!(choices["value"]["more"], json!([{ "id": id, "running": offered }]), "{change}");
    }
}

/// The app hears that Home changed with every change to a plugin that has shelves on it, and only then. In the
/// test above, as the process holds one plugin host.
fn home_hears_of_its_plugins() {
    static HOME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    unsafe extern "C" fn heard(r: *const crate::session::Report) {
        let r = unsafe { &*r };
        if r.kind == REPORT_PLUGINS && r.flag == 1 {
            HOME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    unsafe { crate::session::nori_ios_on_report(Some(heard)) };
    let door = |ask: Value| {
        let answer = unsafe { nori_ios_phone(std::ptr::null(), Some(Box::new(ask))) };
        let said = unsafe { crate::value::take(answer) };
        (said, HOME.swap(0, std::sync::atomic::Ordering::Relaxed))
    };
    let package = nori_plugins::testing::fixture("companion");
    let (shown, moved) = door(json!({ "ask": "pluginPreviewFile", "path": package, "lang": "en" }));
    let id = shown["value"]["card"]["id"].as_str().unwrap_or_else(|| panic!("{shown}")).to_string();
    assert_eq!(moved, 0, "only shown");
    for change in [
        json!({ "ask": "pluginInstall" }),
        json!({ "ask": "pluginSet", "id": id, "row": "gain", "value": { "level": 1.0 } }),
        json!({ "ask": "pluginTurn", "id": id, "on": false }),
        json!({ "ask": "pluginTurn", "id": id, "on": true }),
        json!({ "ask": "pluginUninstall", "id": id }),
    ] {
        assert_eq!(door(change.clone()).1, 1, "{change}");
        assert_eq!(door(json!({ "ask": "plugins", "lang": "en" })).1, 0, "said once");
    }
    unsafe { crate::session::nori_ios_on_report(None) };
}

#[test]
fn a_backup_says_why_it_cannot_be_made_or_read() {
    let dir = nori_testdir::TempDir::new("ios-phone-backup");
    crate::app::app(dir.path()).unwrap();
    let file = dir.join("nori.backup");
    assert_eq!(ask(dir.path(), json!({ "ask": "backupMake", "path": file, "password": "" }))["refused"], "NoPassword");
    assert_eq!(ask(dir.path(), json!({ "ask": "backupRestore", "path": file, "password": "x" }))["refused"], "File");
    std::fs::write(&file, b"not one").unwrap();
    assert_eq!(ask(dir.path(), json!({ "ask": "backupRestore", "path": file, "password": "x" }))["refused"], "NotABackup");
}

/// The screen stays on, hides its clock and dims as the settings say, and only while they say so.
#[test]
fn the_screen_follows_its_settings() {
    use nori_core::settings::{AwakeWhen, DimIdle, HideBarWhen, StoredPrefs};
    let plain = settings::screen_of(&StoredPrefs::default(), false, false, false);
    assert_eq!((&plain["awake"], &plain["protecting"], &plain["hideBar"], &plain["dimAfterMs"]), (&json!(false), &json!(false), &json!(false), &Value::Null));
    assert_eq!(settings::screen_of(&StoredPrefs::default(), true, false, false)["hideBar"], json!(true), "sideways, out of the box");
    let p = StoredPrefs {
        keep_awake: vec![AwakeWhen::Charging],
        burn_in_protection: true,
        dim_when_idle: DimIdle::Minute,
        hide_status_bar: vec![HideBarWhen::Protected],
        ..StoredPrefs::default()
    };
    let idle = settings::screen_of(&p, false, false, false);
    assert_eq!((&idle["awake"], &idle["protecting"], &idle["hideBar"], &idle["dimAfterMs"], &idle["watchesCharging"]), (&json!(false), &json!(false), &json!(false), &Value::Null, &json!(true)));
    let docked = settings::screen_of(&p, false, true, false);
    assert_eq!((&docked["awake"], &docked["protecting"], &docked["hideBar"], &docked["dimAfterMs"]), (&json!(true), &json!(true), &json!(true), &json!(60_000)));
    assert_eq!(settings::screen_of(&p, false, false, true)["awake"], json!(p.lyrics_keep_screen_on), "the lyrics' own switch");
}
