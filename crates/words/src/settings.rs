//! The two Rust clients use the same setting names and values. The window has room for more detail.

use nori_core::providers::Kinds;
use nori_core::settings::{self, HeadphoneSound, MemberUnder, SavedServer, StoredPrefs};
use nori_core::settings_model::{EqStatus, SettingsState};
use nori_core::settings_pages::SectionId;
use nori_host::desktop::folder::Client::{self, Desktop, Terminal};

use crate::{tr, tr_plural};

pub fn section_title(client: Client, id: SectionId) -> &'static str {
    use SectionId::*;
    match id {
        Accounts => tr("Profiles"),
        MusicFolders | ThisServer => tr("This profile"),
        Between => tr("Between songs"),
        Queue => tr("Queue"),
        Autoplay => tr("Autoplay"),
        Equalizer => tr("Equalizer"),
        Effects => tr("Effects"),
        Volume => tr("Volume"),
        Output => tr("Output"),
        AdvancedOutput if client == Terminal => "",
        AdvancedOutput => tr("Advanced"),
        Theme => tr("Theme"),
        Home => tr("Layout"),
        HomeRows if client == Terminal => "",
        HomeRows => tr("Hold a row to move it"),
        HomeHidden => tr("Not shown"),
        Screen if client == Desktop => tr("Window"),
        Screen => tr("Screen"),
        ScreenProtection => tr("Screen protection"),
        Motion => tr("Motion"),
        Display => tr("Display"),
        Sources => tr("Online lyrics"),
        AskedOrder => tr("Source order"),
        Lists => tr("Song actions"),
        Playlists => tr("Playlists"),
        Search => tr("Search"),
        History => tr("Listening history"),
        Online => tr("Online services"),
        Devices if client == Desktop && cfg!(unix) => tr("Apps and devices"),
        Devices => tr("Other devices"),
        Streaming => tr("Streaming"),
        Buffering => tr("Buffering"),
        Downloads => tr("Downloads"),
        Storage => tr("Storage"),
        Backup => tr("Backup"),
        Updates => tr("Updates"),
    }
}

pub fn setting_title(client: Client, name: &str) -> &str {
    match name {
        "crossfadeSec" => tr("Crossfade"),
        "autoMix" => "AutoMix",
        "crossfadeKeepAlbums" => tr("Keep albums gapless"),
        "skipExplicit" => tr("Skip explicit songs"),
        "offerPreviousQueue" => tr("Offer to restore previous queue"),
        "autoFill" => tr("When the queue ends"),
        "autoFillBasis" => tr("Choose by"),
        "autoFillRemote" => tr("Include remote songs"),
        "autoFillLive" => tr("Include live songs"),
        "similarListenBrainz" => tr("Similar music from ListenBrainz"),
        "updateCheck" if client == Terminal => tr("Check for updates automatically"),
        "updateCheck" => tr("Check automatically"),
        "updateBeta" => tr("Beta updates"),
        "offlineMode" => tr("Offline mode"),
        "bridgeOffline" => tr("Play downloads when offline"),
        "playOnBluetooth" => tr("Resume when Bluetooth connects"),
        "autoEqEnabled" => tr("AutoEQ for headphones"),
        "profilePerOutput" => tr("Separate settings for each device"),
        "soundBypass" => tr("Bypass EQ and effects"),
        "closeKeepsPlaying" => tr("Keep playing when closed"),
        "trayIcon" if cfg!(target_os = "macos") => tr("Show in the menu bar"),
        "trayIcon" => tr("Show in the tray"),
        "headphoneSound" => tr("Headphone sound"),
        "compressor" => tr("Compressor"),
        "replayGain" => tr("Volume leveling"),
        "loudnessLevel" => tr("Target loudness"),
        "volumeBoostDb" => tr("Volume boost"),
        "hiRes" => tr("High-precision audio"),
        "maxRate" => tr("Sample rate limit"),
        "season" => tr("Season"),
        "theme" => tr("Appearance"),
        "language" => tr("Language"),
        "systemTitleBar" => tr("System title bar"),
        "lyricsAutoSync" => tr("Sync lyrics automatically"),
        "lyricsSweep" => tr("Prefer highlighting"),
        "lyricsTranslation" => tr("Show translations"),
        "lyricsOnline" => tr("Find missing lyrics online"),
        "playlistNotes" => tr("Playlist notes"),
        "tasteModel" => tr("Keep listening history"),
        "queueOffer" => tr("Continue from other devices"),
        "thirdPartyLookups" => tr("Look things up online"),
        "updateImports" => tr("Sync imported playlists"),
        "localApi" => tr("Local API"),
        "remoteControl" => tr("Remote control and Jams"),
        "castDevices" => tr("Cast to speakers and TVs"),
        "castOriginal" => tr("Cast the original file"),
        "castVolumeStep" => tr("Volume key step"),
        // A computer streams on one network, so neither says "on Wi-Fi" as the phone does.
        "wifi" => tr("Streaming quality"),
        "songsAheadWifi" => tr("Prepare songs ahead"),
        "download" => tr("Quality for downloads"),
        "cacheMb" => tr("Space for streamed music"),
        other => tr(other),
    }
}

/// The line under a setting's title, which says only how things stand now; empty for most.
pub fn setting_detail(client: Client, name: &str, p: &StoredPrefs, s: &SettingsState) -> &'static str {
    match name {
        "autoMix" if s.uses_beat_model => tr("Uses more battery while songs are measured"),
        "similarListenBrainz" => tr("Shares artist and song names"),
        "autoEqEnabled" if !p.third_party_lookups => tr("Turn on online lookups in Library."),
        // Presets apply by themselves only where each device keeps its own sound.
        "autoEqEnabled" if p.auto_eq_auto && p.profile_per_output => tr("Apply a preset when headphones connect."),
        "autoEqEnabled" => tr("Suggest a preset when headphones connect."),
        "soundBypass" => tr("Volume leveling and transitions still apply."),
        "hiRes" => tr("Use floating point when supported."),
        "castOriginal" => tr("No equalizer or AutoMix. The device must reach your server"),
        _ if client == Terminal => "",
        "updateCheck" => tr("At most once a day, from GitHub"),
        "updateBeta" => tr("Test versions of the next release. They may have bugs"),
        "headphoneSound" if s.eq_status != EqStatus::NoProcessing => match p.headphone {
            HeadphoneSound::Off => "",
            HeadphoneSound::Natural => tr("Blends the left and right channels slightly."),
            HeadphoneSound::Wide => tr("Makes the stereo image wider."),
        },
        "lyricsAutoSync" => tr("Use the vocals to add or correct timing on this device"),
        "updateImports" => tr("Once a day, while nori is open"),
        "localApi" => tr("Let local apps read your library and history and control playback"),
        "castVolumeStep" => tr("How far a volume key moves the volume while casting"),
        _ => "",
    }
}

/// A setting's value in words.
pub fn option_words(name: &str, v: &str) -> String {
    match (name, v) {
        ("lyricsSweep", "false") => tr("Lines").into(),
        ("lyricsSweep", "true") => tr("Words").into(),
        ("lyricsSweep", "syllables") => tr("Syllables").into(),
        ("crossfadeSec", "0") | ("autoMix" | "headphoneSound" | "replayGain" | "compressor", "OFF") => tr("Off").into(),
        ("crossfadeSec", v) => tr("%1$s s").replace("%1$s", v),
        ("castVolumeStep", v) => format!("{v}%"),
        ("season", "FOLLOW") => tr("Follow the seasons").into(),
        ("season", "SPRING") => tr("Spring").into(),
        ("season", "SUMMER") => tr("Summer").into(),
        ("season", "AUTUMN") => tr("Autumn").into(),
        ("season", "WINTER") => tr("Winter").into(),
        ("theme", "SYSTEM") => tr("System").into(),
        ("theme", "LIGHT") => tr("Day").into(),
        ("theme", "DARK") => tr("Night").into(),
        ("theme", "MIDNIGHT") => tr("Midnight").into(),
        ("language", "SYSTEM") => tr("System").into(),
        ("language", "ENGLISH") => "English".into(),
        ("language", "SPANISH") => "Español".into(),
        ("language", "POLISH") => "Polski".into(),
        ("language", "CHINESE_SIMPLIFIED") => "简体中文".into(),
        ("language", "CHINESE_TRADITIONAL") => "繁體中文".into(),
        ("autoFill", "OFF") => tr("Stop").into(),
        ("autoFill", "SONGS") => tr("Add songs").into(),
        ("autoFill", "ALBUMS") => tr("Add albums").into(),
        ("autoMix", "DJ") => "DJ".into(),
        ("autoFillBasis", "SIMILAR") => tr("Similar music").into(),
        ("autoFillBasis", "ARTIST") => tr("The same artist").into(),
        ("autoFillBasis", "GENRE") => tr("The same genre").into(),
        ("autoFillBasis", "ERA") => tr("The same era").into(),
        ("headphoneSound", "NATURAL") => tr("Natural").into(),
        ("headphoneSound", "WIDE") => tr("Wide").into(),
        ("compressor", "LIGHT") => tr("Light").into(),
        ("compressor", "CAR") => tr("Car").into(),
        ("compressor", "NIGHT") => tr("Night").into(),
        ("replayGain", "TRACK") => tr("Song").into(),
        ("replayGain", "ALBUM") => tr("Album").into(),
        ("replayGain", "AUTO") => tr("Auto").into(),
        ("loudnessLevel", "QUIET") => tr("Quiet").into(),
        ("loudnessLevel", "NORMAL") => tr("Normal").into(),
        ("loudnessLevel", "LOUD") => tr("Loud").into(),
        ("maxRate", "AUTO") => tr("No limit").into(),
        ("maxRate", "KHZ48") => tr("48 kHz").into(),
        ("maxRate", "KHZ96") => tr("96 kHz").into(),
        ("maxRate", "KHZ192") => tr("192 kHz").into(),
        ("wifi" | "download", v) => quality(v),
        ("songsAheadWifi", "1") => tr("Next song").into(),
        ("songsAheadWifi", v) => tr_plural("settings_ahead_songs", v.parse().unwrap_or_default(), "%d songs", "%d songs").replace("%1$d", v),
        ("cacheMb", v) => match v.parse::<u32>() {
            Ok(mb) if mb >= 1024 && mb % 1024 == 0 => format!("{} GB", mb / 1024),
            _ => format!("{v} MB"),
        },
        (_, v) => v.to_string(),
    }
}

/// A stream quality value ("320:mp3") in words.
fn quality(v: &str) -> String {
    match v.split_once(':') {
        Some((_, "")) | None => tr("Original").into(),
        Some((rate, "mp3")) => format!("MP3 {rate}"),
        Some((rate, "opus")) => format!("Opus {rate}"),
        Some((rate, format)) => format!("{rate} {format}"),
    }
}

/// Display name and description of a lyrics service by core id.
pub fn service(client: Client, id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "BINILYRICS" => ("BiniLyrics", tr("Apple Music's lyrics, syllable by syllable, from a volunteer's copy. Unofficial.")),
        "BETTER_LYRICS" => ("BetterLyrics", tr("Apple Music's lyrics, syllable by syllable. Finds more with a key. Unofficial.")),
        "PAXSENIX" => ("PaxSenix", tr("Apple Music's lyrics, syllable by syllable, looked up another way. Unofficial.")),
        "LYRICS_PLUS" => ("LyricsPlus", tr("Apple Music's lyrics and others', syllable by syllable, from volunteers. Unofficial.")),
        "PAXSENIX_MUSIXMATCH" => ("PaxSenix: Musixmatch", tr("Musixmatch's lyrics, often word by word. Needs a PaxSenix key.")),
        "UNISON" => ("Unison", tr("Open, written and timed by listeners. Many songs word by word.")),
        "NETEASE" => (if client == Terminal { tr("NetEase Cloud Music") } else { "NetEase Cloud Music" }, tr("The Chinese streaming service's own lyrics, often word by word. Unofficial.")),
        "KUGOU" => ("KuGou", tr("Strong on Chinese, Japanese and Korean music, often word by word. Unofficial.")),
        "LRCLIB" => ("LRCLIB", tr("Open and run by volunteers. Timed line by line, some songs word by word.")),
        "PAXSENIX_SPOTIFY" => ("PaxSenix: Spotify", tr("Spotify's lyrics, timed line by line. Needs a PaxSenix key.")),
        "YOUTUBE_MUSIC" => ("YouTube Music", tr("The words YouTube Music shows for the song. Not timed. Unofficial.")),
        _ => return None,
    })
}

/// A profile row's place on the profiles page: on its own, a group's folder open or shut, or a member
/// under its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    Loose,
    Open,
    Shut,
    Member,
}

/// What stands in the account's place for a profile no one signs in to: `otherwise`, its provider's words,
/// unless it is a jam guest's or its library is on another device (`elsewhere`).
pub fn no_user(profile: &SavedServer, elsewhere: &[String], otherwise: &'static str) -> &'static str {
    if nori_core::remote::is_guest_key(&profile.api_key) {
        tr("Guest")
    } else if elsewhere.contains(&profile.id) {
        tr("On another device")
    } else {
        otherwise
    }
}

/// The name and account line of a visible profile; None for a member of a group not in `expanded`, as
/// groups are shut unless listed there. A member can take its name from its account, in which case the
/// line below it gives the host instead.
pub fn profile_caption(
    servers: &[SavedServer],
    profile: &SavedServer,
    expanded: &[String],
    elsewhere: &[String],
    otherwise: &'static str,
    kinds: &Kinds,
) -> Option<(String, Option<String>, Fold)> {
    let (label, who, fold) = if let Some(group) = settings::groups_of(servers, &profile.id).next() {
        if !expanded.contains(&group.id) {
            return None;
        }
        let members = settings::group_members_in(servers, group);
        let who = match settings::member_under_in(members.iter().copied(), profile) {
            MemberUnder::Text { text } => Some(text),
            MemberUnder::NoUser => Some(String::new()),
            MemberUnder::Nothing => None,
        };
        (crate::member_label(&members, profile, kinds), who, Fold::Member)
    } else {
        let fold = match profile.is_group() {
            false => Fold::Loose,
            true if expanded.contains(&profile.id) => Fold::Open,
            true => Fold::Shut,
        };
        let who = match fold {
            Fold::Open if !profile.members.is_empty() => None,
            Fold::Open | Fold::Shut => settings::group_line_in(servers, profile).map(|line| crate::members_line(&line, kinds)),
            _ => Some(profile.user.clone()),
        };
        (crate::profile_label(profile, kinds), who, fold)
    };
    let who = who.map(|name| if name.is_empty() { no_user(profile, elsewhere, otherwise).into() } else { name });
    Some((label, who, fold))
}
