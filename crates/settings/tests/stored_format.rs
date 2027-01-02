//! Golden test of the settings' stored format, values by name and specs (testdata/stored_format.txt),
//! for a record with every setting away from its default.
//!
//! `NORI_BLESS=1 cargo test -p nori-settings --test stored_format` rewrites the file; only for an
//! intended format change, stated in the commit.

use std::collections::{BTreeMap, HashMap};

use nori_settings::settings::{band_from, load, save, server_json, AutoFillBasis, AutoMixMode, AutoFillKind, CompressorPreset, ControlsSide, DimIdle, DimLevel, EqMode, GainMode, HeadphoneSound, Language, Level, Motion, HideBarWhen, HomeRow, AwakeWhen, MaxRate, PrefRecord, PrefValue, SavedQuality, SavedServer, ServerKind, StoredPrefs, SwipeAction, TapAction, ThemeMode, ThemeSeason};
use nori_settings::settings_model::{controls, options, value_of, values, SettingControl};

fn golden_path() -> String {
    format!("{}/testdata/stored_format.txt", std::env::var("CARGO_MANIFEST_DIR").unwrap())
}

/// Every setting away from its default.
fn sample() -> StoredPrefs {
    StoredPrefs {
        auto_download_libraries: vec!["a1".into()],
        servers: vec![SavedServer {
            id: "a1".into(),
            kind: ServerKind::Plugin { id: "fm.nori.youtube-music".into() },
            name: "Home".into(),
            url: "https://music.example.com".into(),
            alt_url: "http://10.0.0.2:4533".into(),
            user: "me".into(),
            password: "pw".into(),
            jam_user: "visitors".into(),
            jam_password: "guest-pw".into(),
            api_key: "key".into(),
            legacy_auth: true,
            headers: [("X-Auth".to_string(), "t".to_string())].into(),
            allow_self_signed: true,
            client_cert: "c.p12".into(),
            client_cert_password: "cp".into(),
            proxy: Some(nori_settings::proxy::SavedProxy {
                host: "proxy.lan".into(),
                port: 1081,
                login: Some(nori_settings::proxy::ProxyLogin { user: "me".into(), password: "p@ss".into() }),
            }),
            wifi_only: true,
            music_folder_ids: vec!["3".into(), "5".into()],
            alt_max_bit_rate: 192,
            icon: nori_settings::settings::ProfileIcon::Satisfied,
            picture: Some("https://yt3.example/a=s{size}".into()),
            own_picture: None,
            scrobble_off: true,
            scrobblers: vec![nori_settings::settings::SavedScrobbler {
                id: "c3".into(),
                kind: nori_settings::settings::ScrobblerKind::ListenBrainz,
                on: true,
                url: "https://maloja.example/apis/listenbrainz".into(),
                key: "token".into(),
                secret: String::new(),
                session: String::new(),
                user: "listener".into(),
            }],
            folders: Vec::new(),
            members: Vec::new(),
            playback_only: Vec::new(),
            hides_sources: false,
            sync_off: true,
            own_address: true,
            provider_name: Some("YouTube Music".into()),
            playback_provider: false,
        }, SavedServer {
            id: "b2".into(),
            kind: ServerKind::Local,
            name: "Records".into(),
            folders: vec!["/home/me/Music".into(), "/mnt/disk/Rips".into()],
            ..SavedServer::default()
        }, SavedServer {
            id: "g3".into(),
            kind: ServerKind::Group,
            name: "Everything".into(),
            icon: nori_settings::settings::ProfileIcon::Picture,
            own_picture: Some("g3-0a1b2c3d.png".into()),
            members: vec!["a1".into(), "b2".into()],
            playback_only: vec!["b2".into()],
            hides_sources: true,
            ..SavedServer::default()
        }],
        active_server_id: "a1".into(),
        wifi: SavedQuality { bit_rate: 320, format: "mp3".into() },
        mobile: SavedQuality { bit_rate: 96, format: "opus".into() },
        download_folders: nori_settings::settings::DownloadFolders { selected: Some("/card".into()), previous: vec!["/music".into()] },
        download: SavedQuality { bit_rate: 128, format: "opus".into() },
        songs_ahead_wifi: 5,
        songs_ahead_mobile: 2,
        cache_mb: 4096,
        replay_gain: GainMode::Album,
        level: Level::Loud,
        headphone: HeadphoneSound::Wide,
        motion: Motion::Eink,
        playlist_notes: false,
        update_imports: false,
        offload: false,
        bit_perfect: true,
        hi_res: true,
        max_rate: MaxRate::Khz96,
        queue_offer: false,
        auto_fill: Some(AutoFillKind::Albums),
        bridge_offline: true,
        offline_mode: true,
        play_on_bluetooth: true,
        auto_fill_basis: AutoFillBasis::Genre,
        auto_fill_remote: true,
        auto_fill_live: false,
        similar_listenbrainz: false,
        eq_enabled: true,
        eq_bands: vec![band_from(1, 105.0, -3.5, 0.7, 1), band_from(9, 12_345_678.0, 2.0, 0.00001, 2)],
        eq_preamp_db: Some(-4.25),
        eq_mode: EqMode::Parametric,
        eq_graphic: vec![1.5, -2.0, 0.0, 3.0, 4.5, 6.0, -12.0, 12.0, 0.5, -0.5],
        eq_graphic_target: (0..96).map(|i| i as f32 * 0.25 - 12.0).collect(),
        volume_boost_db: 3.5,
        compressor: Some(CompressorPreset::Night),
        sound_bypass: true,
        balance: -0.25,
        mono: true,
        limiter: true,
        limiter_threshold_db: -2.0,
        crossfade_sec: 6,
        auto_mix: AutoMixMode::Dj,
        crossfade_keep_albums: false,
        taste_model: false,
        third_party_lookups: false,
        update_check: false,
        update_beta: true,
        remote_control: false,
        sync: false,
        sync_server: Some("https://sync.example.com".into()),
        sync_keep_copy: false,
        share_in_nori: false,
        local_api: true,
        cast_devices: false,
        cast_volume_step: 2,
        cast_original: false,
        plugins_off: true,
        profile_per_output: false,
        auto_eq_auto: true,
        auto_eq_enabled: true,
        lyrics_auto_sync: false,
        lyrics_sweep: false,
        lyrics_syllables: false,
        lyrics_keep_screen_on: false,
        lyrics_translation: false,
        lyrics_size: 2,
        lyrics_online: false,
        lyrics_order: {
            let mut o = nori_settings::lyrics_sources::default_order();
            o.reverse();
            o
        },
        lyrics_on: vec![nori_settings::lyrics_sources::LyricsService::Lrclib, nori_settings::lyrics_sources::LyricsService::Kugou],
        paxsenix_key: "pax".into(),
        better_lyrics_key: "better".into(),
        season: ThemeSeason::Winter,
        theme: ThemeMode::Midnight,
        language: Language::Polish,
        system_title_bar: true,
        hide_status_bar: vec![HideBarWhen::Sideways, HideBarWhen::Upright],
        keep_awake: vec![AwakeWhen::Sideways, AwakeWhen::Charging],
        close_keeps_playing: true,
        tray_icon: true,
        live_activity: true,
        burn_in_protection: true,
        dim_when_idle: DimIdle::FiveMinutes,
        dim_level: DimLevel::Strong,
        controls_side: ControlsSide::Left,
        tap_action: TapAction::PlayNext,
        swipe_right: SwipeAction::Download,
        swipe_left: SwipeAction::PlayNext,
        skip_explicit: true,
        offer_previous_queue: false,
        home_rows: vec![HomeRow::Random, HomeRow::Playlists, HomeRow::Newest],
        list_prefs: [("albums".to_string(), "grid".to_string())].into(),
        support: nori_settings::settings::Supporter { login: "cus_1.k".into(), paid: vec![1_775_822_400, 1_784_548_800], monthly: false, ends: Some(1_787_227_200) },
    }
}

/// One stored value as text, with its kind.
fn stored(v: &PrefValue) -> String {
    match v {
        PrefValue::Flag { v } => format!("flag {v}"),
        PrefValue::Number { v } => format!("int {v}"),
        PrefValue::Big { v } => format!("long {v}"),
        PrefValue::Decimal { v } => format!("float {v:?}"),
        PrefValue::Text { v } => format!("text {v:?}"),
        // Keep comparing the structured values with their original golden text.
        PrefValue::Record { v } => match v.as_ref() {
            PrefRecord::Servers(servers) => format!("json {}", serde_json::Value::Array(servers.iter().map(server_json).collect())),
            PrefRecord::ListPrefs(m) => format!("json {}", serde_json::json!(m)),
            PrefRecord::AutoDownloadLibraries(ids) => format!("text {:?}", serde_json::json!(ids).to_string()),
            PrefRecord::Support(s) => format!("text {:?}", serde_json::json!(s).to_string()),
            PrefRecord::DownloadFolders(f) => format!("text {:?}", serde_json::json!([f.selected, f.previous]).to_string()),
        },
    }
}

fn section(title: &str, rows: BTreeMap<String, String>) -> String {
    let mut s = format!("## {title}\n");
    for (k, v) in rows {
        s.push_str(&format!("{k} = {v}\n"));
    }
    s
}

fn render() -> String {
    let p = sample();
    let saved = |p: &StoredPrefs| save(p).iter().map(|(k, v)| (k.clone(), stored(v))).collect::<BTreeMap<_, _>>();
    let values = values(&p).map(|(name, value)| (name.to_owned(), format!("{value:?}"))).collect();
    let defaults = StoredPrefs::default();
    let spec_rows = controls(&defaults)
        .map(|(name, control)| {
            let (kind, min, max) = match control {
                SettingControl::Switch { .. } => ("Switch", 0.0, 0.0),
                SettingControl::Choice { .. } => ("Choice", 0.0, 0.0),
                SettingControl::Flags { .. } => ("Flags", 0.0, 0.0),
                SettingControl::Level { min, max, .. } => ("Level", min, max),
            };
            let default = value_of(&defaults, name).unwrap();
            (name.to_owned(), format!("{kind} {:?} {min:?}..{max:?} default {default:?}", options(name)))
        })
        .collect();
    [
        section("stored, every setting changed", saved(&p)),
        section("stored, the defaults", saved(&StoredPrefs::default())),
        section("values by name, every setting changed", values),
        section("specs", spec_rows),
    ]
    .join("\n")
}

#[test]
fn stored_format_matches_golden() {
    let now = render();
    if std::env::var_os("NORI_BLESS").is_some() {
        std::fs::write(golden_path(), &now).unwrap();
    }
    let golden = std::fs::read_to_string(golden_path()).expect("testdata/stored_format.txt");
    for (a, b) in golden.lines().zip(now.lines()) {
        assert_eq!(a, b, "the stored format or the model moved");
    }
    assert_eq!(golden.lines().count(), now.lines().count());
}

#[test]
fn sample_round_trips_and_differs() {
    let p = sample();
    let raw: HashMap<String, PrefValue> = save(&p);
    assert_eq!(load(&raw), p);
    for (removed, values) in [
        ("separate lyrics lookup preference", &[("lyricsPreferWords", PrefValue::Flag { v: true })][..]),
        ("scrolling titles", &[("scrollTitles", PrefValue::Flag { v: false })][..]),
        ("sing mode", &[("sing", PrefValue::Flag { v: true }), ("singVocalLevel", PrefValue::Decimal { v: 0.25 })][..]),
    ] {
        let mut old = raw.clone();
        old.extend(values.iter().map(|(key, value)| ((*key).into(), value.clone())));
        assert_eq!(load(&old), p, "removed setting: {removed}");
    }
    // The defaults write every key too, except the pre-amp, stored only when manual.
    let defaults = save(&StoredPrefs::default());
    let mut keys: Vec<&String> = raw.keys().collect();
    let mut default_keys: Vec<&String> = defaults.keys().collect();
    let preamp = "eqPreampDb".to_string();
    default_keys.push(&preamp);
    keys.sort();
    default_keys.sort();
    assert_eq!(keys, default_keys);
    // Every value differs from its default, so the golden copy covers each codec.
    let same: Vec<&String> = raw.iter().filter(|(k, v)| defaults.get(*k) == Some(v)).map(|(k, _)| k).collect();
    assert!(same.is_empty(), "sample leaves these at their defaults: {same:?}");
}

#[test]
fn highlighting_round_trips_and_keeps_legacy_line_only_settings() {
    let mut raw = save(&StoredPrefs::default());
    raw.remove("lyricsSyllables");
    raw.insert("lyricsSweep".into(), PrefValue::Flag { v: false });
    let mut prefs = load(&raw);
    assert_eq!(value_of(&prefs, "lyricsSweep").as_deref(), Some("false"));
    for input in ["SYLLABLES", "true", "false", "syllables"] {
        let changed = nori_settings::settings::set_by_name(&prefs, "lyricsSweep", input).unwrap();
        let mode = input.to_ascii_lowercase();
        prefs = load(&save(&changed.prefs));
        assert_eq!(value_of(&prefs, "lyricsSweep").as_deref(), Some(mode.as_str()));
        assert_eq!(prefs.lyrics_sweep, mode != "false");
        assert_eq!(prefs.lyrics_syllables, mode == "syllables");
    }
}
