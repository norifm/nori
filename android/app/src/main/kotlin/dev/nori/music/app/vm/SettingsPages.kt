package dev.nori.music.app.vm

import dev.nori.music.text.Fmt
import android.content.res.Resources
import dev.nori.music.app.R
import dev.nori.music.app.ui.say
import dev.nori.music.ffi.library.ProfileRules
import dev.nori.music.ffi.library.TextIndex
import dev.nori.music.ffi.model.MusicFolder
import dev.nori.music.ffi.settings.EqLevel
import dev.nori.music.ffi.settings.EqStatus
import dev.nori.music.ffi.settings.KeyAction
import dev.nori.music.ffi.settings.PageFacts
import dev.nori.music.ffi.settings.RowItem
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.SectionId
import dev.nori.music.ffi.settings.SettingKind
import dev.nori.music.ffi.settings.SettingsAction
import dev.nori.music.ffi.settings.SettingsClient
import dev.nori.music.ffi.settings.SettingsLink
import dev.nori.music.ffi.settings.SettingsNote
import dev.nori.music.ffi.settings.SettingsState
import dev.nori.music.ffi.settings.SettingSpec
import dev.nori.music.app.ui.providerWords
import dev.nori.music.playback.DacState
import dev.nori.music.ffi.settings.StoredPrefs
import dev.nori.music.settings.label
import dev.nori.music.update.Updates
import dev.nori.music.net.said

/*
 * The settings screen's words and rows. Which pages, sections and rows there are, which are shown and
 * live, and every setting's options and range are the core's (nori-settings, settings_pages.rs, for the
 * phone); this words them, from res/values/strings.xml, and turns them into the screen's rows.
 */

/** A settings group: its own page, reached from the root of Settings. The icon is the screen's, by [id]. */
data class SettingsGroup(val id: String, val title: String, val summary: String)

/** One search result: the page it opens, the row it points at, and the line under its title. */
data class SettingsHit(val group: String, val key: String, val title: String, val detail: String, val link: SettingsLink? = null)

/** One of a server's libraries, under it: whether it is shown, and the `musicFolders` value a tap sets. */
data class Pick(val name: String, val label: String, val on: Boolean, val tapped: String)

/** One choice in a list of options: what it says, and the value the core takes for it. */
data class SettingOption(val label: String, val value: String)

/**
 * One row of a settings page. [key] is what search lands on; `name` is the setting it changes, sent to
 * the core with the value picked; `enabled = false` is a setting the app is going to ignore right now.
 */
/** One kind of stored data in [SettingRow.Usage]. */
data class UsagePart(val label: String, val size: String, val bytes: Long)

sealed interface SettingRow {
    /** A row of a list ranked by hand (a profile, a lyrics service), picked up and dropped at another place. */
    sealed interface Placed : SettingRow { val id: String }
    data class Toggle(val key: String, val name: String, val title: String, val detail: String, val on: Boolean, val enabled: Boolean) : SettingRow
    /** [shown] is the chosen option's label (or the value itself when no option is it). */
    data class Choice(val key: String, val name: String, val title: String, val options: List<SettingOption>, val selected: String, val shown: String?, val enabled: Boolean, val subtitle: String? = null) : SettingRow
    /** A line of explanation among the rows. */
    data class Note(val text: String) : SettingRow
    /** A row that opens something ([action]), with a status at its end; [dimmed]: it is not reaching the sound now. */
    data class Link(val key: String, val title: String, val status: String, val dimmed: Boolean, val action: String, val enabled: Boolean = true) : SettingRow
    /** A line of text and a button at its end; [error]: the line is a failure. */
    data class Action(val key: String, val title: String, val detail: String, val button: String, val enabled: Boolean, val error: Boolean, val action: String) : SettingRow
    data class Info(val key: String, val title: String, val detail: String) : SettingRow
    /** What is stored, by kind, as one bar: [total] in words over it, each part's share and its line under it. */
    /** [byProfile]: the downloads part split by profile, when more than one has any. [accents]: the first parts' colors. */
    data class Usage(val key: String, val title: String, val total: String, val parts: List<UsagePart>, val byProfile: List<UsagePart>, val accents: List<Int>) : SettingRow
    /** [level]: dragged through the core's in-place level edit instead of by [name]. */
    data class Slider(val key: String, val name: String, val label: String, val value: Float, val min: Float, val max: Float, val centred: Boolean, val level: EqLevel?, val enabled: Boolean) : SettingRow
    /**
     * The four seasons' themes as tiles, each with its paper, accent and on dots, and following the calendar
     * as a switch under them: [chosen] is the core's value, [following] the value that follows, [now] the
     * season the calendar is in (as [tiles] index).
     */
    data class Seasons(
        val key: String, val name: String, val title: String, val tiles: List<SeasonTile>, val chosen: String,
        val following: String, val now: Int, val followTitle: String,
    ) : SettingRow
    /** A saved server; the one in use carries its [libraries] when it has more than one, under [note]. */
    /**
     * A profile, or a group ([folded] set: a folder, shut or open); [inset], a group's member under it,
     * [hidden] while its folder is shut.
     */
    data class Server(
        override val id: String, val label: String, val detail: String, val active: Boolean, val libraries: List<Pick> = emptyList(), val note: String = "",
        val inset: Boolean = false, val hidden: Boolean = false, val folded: Boolean? = null,
    ) : Placed
    data class Button(val title: String, val action: String) : SettingRow
    /** One of a ranked list (the lyrics services), switched where it stands and picked up to move. [keyButton]: its key
     *  button, the key typed under [keyName]; [keyed]: it is switched on only with that key; [keySet]: the key is
     *  given; [asksKey]: switching it on asks for the key. */
    data class Ranked(
        val key: String, val name: String, override val id: String, val title: String, val detail: String, val on: Boolean,
        val keyButton: KeyAction = KeyAction.NONE, val keyed: Boolean = false, val keySet: Boolean = false, val asksKey: Boolean = false, val keyName: String = "",
    ) : Placed
    /** The compressor's gain reduction, read from the player only while the page is on screen. */
    data class CompressionMeter(val key: String, val enabled: Boolean) : SettingRow
    /** One setting with a few values, all on view as chips, the one it has lit. */
    data class ChipChoice(val key: String, val name: String, val title: String, val detail: String, val options: List<SettingOption>, val chosen: String, val enabled: Boolean) : SettingRow
    /** Independent conditions as chips, each lit while on; [value] is the core's form of the set (`SettingKind::Flags`). */
    data class Flags(val key: String, val name: String, val title: String, val detail: String, val options: List<SettingOption>, val value: String, val enabled: Boolean) : SettingRow
}

/** One season's tile: its value, its name, and the colors of its theme in the mode the app is in (ARGB). */
data class SeasonTile(val season: dev.nori.music.ffi.look.Season, val value: String, val label: String, val page: Int, val accent: Int)

data class SettingsSection(val id: SectionId, val title: String, val rows: List<SettingRow>, val nested: Set<SettingRow> = emptySet())

/** Empty [sections] for a page the screen draws itself (About, Licences). */
data class SettingsPage(val title: String, val sections: List<SettingsSection>)

/** A question a settings action asks before it is done. */
data class ActionAsk(val title: String, val text: String, val confirm: String)

/** What a page depends on besides the settings, from this phone. */
data class SettingsFacts(
    val dac: DacState = DacState(),
    val sync: SyncUi = SyncUi(),
    val storage: StorageUi = StorageUi(),
    /** The active server's music folders. */
    val folders: List<MusicFolder> = emptyList(),
    /** Where the app's own update stands, and whether this build installs one. */
    val update: Updates.State = Updates.State.Idle,
    val installsUpdates: Boolean = false,
    /** Installed plugins' names by id, which name their kinds of profile. */
    val pluginNames: Map<String, String> = emptyMap(),
    val backup: BackupUi = BackupUi.Idle,
    /** The groups folded on the profiles page, by id. */
    val folded: Set<String> = emptySet(),
    val librariesElsewhere: Set<String> = emptySet(),
    /** The device the equalizer runs on; null while it runs in nori. */
    val eqOn: String? = null,
)

/** Where making or restoring a backup stands; [restore] tells which row says it. */
sealed interface BackupUi {
    data object Idle : BackupUi
    data class Working(val restore: Boolean) : BackupUi
    data object Saved : BackupUi
    data class Restored(val result: dev.nori.music.ffi.backup.Restored) : BackupUi
    /** [error] is the core's; null when the file itself couldn't be read or written. */
    data class Failed(val restore: Boolean, val error: dev.nori.music.ffi.backup.BackupException?) : BackupUi
}

/** A row's key: its title, lowercased, with every run of non-alphanumeric characters made one '-'. Search lands on a row by it. */
fun settingKey(title: String): String {
    val key = StringBuilder(title.length)
    for (c in title.lowercase()) {
        if (c.isLetterOrDigit()) key.append(c) else if (key.isEmpty() || key.last() != '-') key.append('-')
    }
    return key.toString().trim('-')
}

/** The pages by the id the screen's routes use, with their titles and summaries. */
private val GROUPS = listOf(
    Triple("servers", dev.nori.music.ffi.settings.SettingsPage.SERVERS, R.string.settings_group_servers to R.string.settings_group_servers_summary),
    Triple("playing", dev.nori.music.ffi.settings.SettingsPage.PLAYING, R.string.settings_group_playing to R.string.settings_group_playing_summary),
    Triple("sound", dev.nori.music.ffi.settings.SettingsPage.SOUND, R.string.settings_group_sound to R.string.settings_group_sound_summary),
    Triple("look", dev.nori.music.ffi.settings.SettingsPage.LOOK, R.string.settings_group_look to R.string.settings_group_look_summary),
    Triple("lyrics", dev.nori.music.ffi.settings.SettingsPage.LYRICS, R.string.settings_group_lyrics to R.string.settings_group_lyrics_summary),
    Triple("lyrics-sources", dev.nori.music.ffi.settings.SettingsPage.LYRICS_SOURCES, R.string.settings_page_lyrics_sources to 0),
    Triple("setup-online", dev.nori.music.ffi.settings.SettingsPage.SETUP_ONLINE, R.string.setup_online to 0),
    Triple("library", dev.nori.music.ffi.settings.SettingsPage.LIBRARY, R.string.settings_group_library to R.string.settings_group_library_summary),
    Triple("devices", dev.nori.music.ffi.settings.SettingsPage.DEVICES, R.string.devices to R.string.settings_remote_control),
    Triple("data", dev.nori.music.ffi.settings.SettingsPage.DATA, R.string.settings_group_data to R.string.settings_group_data_summary),
    Triple("about", dev.nori.music.ffi.settings.SettingsPage.ABOUT, R.string.settings_group_about to R.string.settings_group_about_summary),
)

/** The groups the root of Settings lists, in the core's order; those the profile opens ([rules]). */
fun settingsGroups(res: Resources, rules: ProfileRules): List<SettingsGroup> {
    val pages = dev.nori.music.ffi.settings.settingsPages(SettingsClient.PHONE, rules.settings)
    return GROUPS.filter { it.second in pages && it.third.second != 0 }.map { (id, _, words) -> SettingsGroup(id, res.getString(words.first), res.getString(words.second)) }
}

/** Your devices: pairing and the sync server, a page of the screen's own reached from Devices. */
const val YOUR_DEVICES = "your-devices"

/** The settings Your devices draws, which no page of the core's lists. */
private val DEVICES_SETTINGS = listOf("sync", "syncServer")

/** A page's title: a group's, or one of the pages reached from inside another (`page:<id>`). */
private fun pageTitle(id: String): Int? = GROUPS.firstOrNull { it.first == id }?.third?.first ?: when (id) {
    "licences" -> R.string.settings_page_licences
    YOUR_DEVICES -> R.string.settings_your_devices
    else -> null
}

/** A setting's title, by the name the core changes it by. */
fun settingTitle(res: Resources, name: String): String = SETTING_WORDS[name]?.first?.let(res::getString) ?: name

/** Each lyrics service's name and what it is good at, by the id the core stores it under. */
private val SERVICES: Map<String, Pair<Int, Int>> = mapOf(
    "BINILYRICS" to (R.string.lyrics_service_binilyrics to R.string.lyrics_service_binilyrics_about),
    "BETTER_LYRICS" to (R.string.lyrics_service_better_lyrics to R.string.lyrics_service_better_lyrics_about),
    "PAXSENIX" to (R.string.lyrics_service_paxsenix to R.string.lyrics_service_paxsenix_about),
    "LYRICS_PLUS" to (R.string.lyrics_service_lyrics_plus to R.string.lyrics_service_lyrics_plus_about),
    "PAXSENIX_MUSIXMATCH" to (R.string.lyrics_service_paxsenix_musixmatch to R.string.lyrics_service_paxsenix_musixmatch_about),
    "UNISON" to (R.string.lyrics_service_unison to R.string.lyrics_service_unison_about),
    "NETEASE" to (R.string.lyrics_service_netease to R.string.lyrics_service_netease_about),
    "KUGOU" to (R.string.lyrics_service_kugou to R.string.lyrics_service_kugou_about),
    "LRCLIB" to (R.string.lyrics_service_lrclib to R.string.lyrics_service_lrclib_about),
    "PAXSENIX_SPOTIFY" to (R.string.lyrics_service_paxsenix_spotify to R.string.lyrics_service_paxsenix_spotify_about),
    "YOUTUBE_MUSIC" to (R.string.lyrics_service_youtube_music to R.string.lyrics_service_youtube_music_about),
)

/** What search finds a service by, besides its name. */
private val SERVICE_HINTS: Map<String, Int> = mapOf(
    "BINILYRICS" to R.string.settings_hint_service_apple, "BETTER_LYRICS" to R.string.settings_hint_service_apple, "PAXSENIX" to R.string.settings_hint_service_apple,
    "LYRICS_PLUS" to R.string.settings_hint_service_lyrics_plus,
    "PAXSENIX_MUSIXMATCH" to R.string.settings_hint_service_musixmatch,
    "UNISON" to R.string.settings_hint_service_unison, "NETEASE" to R.string.settings_hint_service_netease, "KUGOU" to R.string.settings_hint_service_kugou,
    "LRCLIB" to R.string.settings_hint_service_lrclib, "PAXSENIX_SPOTIFY" to R.string.settings_hint_service_spotify,
    "YOUTUBE_MUSIC" to R.string.settings_hint_service_untimed,
)

/** A setting's title, and the words search also finds it by (0: none). */
private val SETTING_WORDS: Map<String, Pair<Int, Int>> = mapOf(
    "crossfadeSec" to (R.string.settings_crossfade to R.string.settings_hint_crossfade),
    "autoMix" to (R.string.settings_automix to R.string.settings_hint_automix),
    "crossfadeKeepAlbums" to (R.string.settings_keep_albums to R.string.settings_hint_keep_albums),
    "skipExplicit" to (R.string.settings_skip_explicit to R.string.settings_hint_skip_explicit),
    "autoFill" to (R.string.settings_auto_fill to R.string.settings_hint_auto_fill),
    "autoFillBasis" to (R.string.settings_auto_fill_basis to R.string.settings_hint_auto_fill_basis),
    "autoFillRemote" to (R.string.settings_auto_fill_remote to R.string.settings_hint_auto_fill_remote),
    "autoFillLive" to (R.string.settings_auto_fill_live to R.string.settings_hint_auto_fill_live),
    "similarListenBrainz" to (R.string.settings_similar_listenbrainz to R.string.settings_hint_similar_listenbrainz),
    "offlineMode" to (R.string.settings_offline_mode to 0),
    "bridgeOffline" to (R.string.settings_bridge_offline to R.string.settings_hint_bridge_offline),
    "playOnBluetooth" to (R.string.settings_play_on_bluetooth to 0),
    "autoEqEnabled" to (R.string.settings_autoeq to R.string.settings_autoeq_suggest),
    "profilePerOutput" to (R.string.settings_per_device to R.string.settings_hint_per_device),
    "soundBypass" to (R.string.settings_sound_bypass to R.string.settings_sound_bypass_detail),
    "headphoneSound" to (R.string.settings_headphone_sound to R.string.settings_hint_headphone_sound),
    "compressor" to (R.string.settings_compressor to R.string.settings_compressor_detail),
    "replayGain" to (R.string.settings_volume_leveling to R.string.settings_hint_volume_leveling),
    "loudnessLevel" to (R.string.settings_level to R.string.settings_hint_level),
    "volumeBoostDb" to (R.string.settings_volume_boost_title to R.string.settings_hint_volume_boost),
    "hiRes" to (R.string.settings_hi_res to R.string.settings_hint_hi_res),
    "maxRate" to (R.string.settings_max_rate to R.string.settings_hint_max_rate),
    "bitPerfect" to (R.string.settings_bit_perfect to R.string.settings_hint_bit_perfect),
    "offload" to (R.string.settings_offload to R.string.settings_hint_offload),
    "season" to (R.string.settings_season to R.string.settings_hint_season),
    "theme" to (R.string.settings_mode to 0),
    "language" to (R.string.settings_language to 0),
    "hideStatusBar" to (R.string.settings_hide_status_bar to R.string.settings_hint_hide_status_bar),
    "keepAwake" to (R.string.settings_keep_awake to R.string.settings_hint_keep_awake),
    "burnInProtection" to (R.string.settings_burn_in to R.string.settings_hint_burn_in),
    "dimWhenIdle" to (R.string.settings_dim_idle to R.string.settings_hint_dim_idle),
    "dimLevel" to (R.string.settings_dim_level to 0),
    "controlsSide" to (R.string.settings_controls_side to R.string.settings_hint_controls_side),
    "motion" to (R.string.settings_motion to R.string.settings_hint_motion),
    "lyricsSweep" to (R.string.settings_lyrics_sweep to R.string.settings_hint_lyrics_sweep),
    "lyricsSize" to (R.string.settings_lyrics_size to 0),
    "lyricsTranslation" to (R.string.settings_lyrics_translation to R.string.settings_hint_lyrics_translation),
    "lyricsKeepScreenOn" to (R.string.settings_lyrics_screen_on to R.string.settings_hint_lyrics_screen_on),
    "lyricsOnline" to (R.string.settings_lyrics_online to R.string.settings_hint_lyrics_online),
    "lyricsPreferWords" to (R.string.settings_lyrics_words to R.string.settings_hint_lyrics_words),
    "tapAction" to (R.string.settings_tap_action to R.string.settings_hint_tap_action),
    "swipeRight" to (R.string.settings_swipe_right to 0),
    "swipeLeft" to (R.string.settings_swipe_left to 0),
    "playlistNotes" to (R.string.settings_playlist_notes to R.string.settings_hint_playlist_notes),
    "tasteModel" to (R.string.settings_taste_model to R.string.settings_hint_taste_model),
    "queueOffer" to (R.string.settings_queue_offer to 0),
    "thirdPartyLookups" to (R.string.settings_lookups to R.string.settings_hint_lookups),
    "updateImports" to (R.string.settings_update_imports to R.string.settings_hint_update_imports),
    "remoteControl" to (R.string.settings_remote_control to R.string.settings_hint_remote_control),
    "castDevices" to (R.string.settings_cast_devices to R.string.settings_hint_cast_devices),
    "castOriginal" to (R.string.settings_cast_original to R.string.settings_hint_cast_original),
    "sync" to (R.string.settings_sync to R.string.settings_hint_sync),
    "syncServer" to (R.string.settings_sync_server to R.string.settings_hint_sync_server),
    "castVolumeStep" to (R.string.settings_cast_volume_step to R.string.settings_hint_cast_volume_step),
    "wifi" to (R.string.settings_quality_wifi to 0),
    "mobile" to (R.string.settings_quality_mobile to 0),
    "download" to (R.string.settings_quality_download to 0),
    "songsAheadWifi" to (R.string.settings_ahead_wifi to R.string.settings_hint_ahead),
    "songsAheadMobile" to (R.string.settings_ahead_mobile to 0),
    "cacheMb" to (R.string.settings_cache_size to R.string.settings_hint_cache_size),
    "altMaxBitRate" to (R.string.settings_alt_bitrate to 0),
    "updateCheck" to (R.string.settings_update_auto to R.string.settings_update_auto_detail),
    "updateBeta" to (R.string.settings_update_beta to R.string.settings_update_beta_detail),
)

/** The words of a setting's values that are names: by setting, in the options' order. */
private val NAMED: Map<String, IntArray> = mapOf(
    "autoFill" to intArrayOf(R.string.settings_auto_fill_stop, R.string.settings_auto_fill_songs, R.string.settings_auto_fill_albums),
    "autoMix" to intArrayOf(R.string.settings_off, R.string.settings_automix_smooth, R.string.settings_automix_dj),
    "autoFillBasis" to intArrayOf(R.string.settings_auto_fill_basis_similar, R.string.settings_auto_fill_basis_artist, R.string.settings_auto_fill_basis_genre, R.string.settings_auto_fill_basis_era),
    "headphoneSound" to intArrayOf(R.string.settings_off, R.string.settings_headphone_natural, R.string.settings_headphone_wide),
    "compressor" to intArrayOf(R.string.settings_off, R.string.settings_compressor_light, R.string.settings_compressor_car, R.string.settings_compressor_night),
    "replayGain" to intArrayOf(R.string.settings_off, R.string.settings_leveling_song, R.string.settings_leveling_album, R.string.settings_leveling_auto),
    "loudnessLevel" to intArrayOf(R.string.settings_level_quiet, R.string.settings_level_normal, R.string.settings_level_loud),
    "maxRate" to intArrayOf(R.string.settings_max_rate_auto, R.string.settings_max_rate_48, R.string.settings_max_rate_96, R.string.settings_max_rate_192),
    "season" to intArrayOf(R.string.settings_season_follow, R.string.settings_season_spring, R.string.settings_season_summer, R.string.settings_season_autumn, R.string.settings_season_winter),
    "theme" to intArrayOf(R.string.settings_theme_system, R.string.settings_theme_light, R.string.settings_theme_dark, R.string.settings_theme_midnight),
    "language" to intArrayOf(R.string.settings_language_system, R.string.settings_language_en, R.string.settings_language_es, R.string.settings_language_pl, R.string.settings_language_zh_hans, R.string.settings_language_zh_hant),
    "motion" to intArrayOf(R.string.settings_motion_full, R.string.settings_motion_reduced, R.string.settings_motion_eink),
    "hideStatusBar" to HIDE_BAR,
    "keepAwake" to intArrayOf(R.string.settings_hide_bar_sideways, R.string.settings_hide_bar_upright, R.string.settings_when_charging),
    "dimWhenIdle" to intArrayOf(R.string.settings_dim_idle_never, R.string.settings_dim_idle_half_minute, R.string.settings_dim_idle_minute, R.string.settings_dim_idle_five_minutes),
    "dimLevel" to intArrayOf(R.string.settings_dim_level_light, R.string.settings_dim_level_medium, R.string.settings_dim_level_strong),
    "controlsSide" to intArrayOf(R.string.settings_controls_side_driver, R.string.settings_controls_side_left, R.string.settings_controls_side_right),
    "tapAction" to intArrayOf(R.string.settings_tap_play_list, R.string.settings_tap_play_one, R.string.settings_tap_queue, R.string.settings_tap_play_next),
    "swipeRight" to SWIPES,
    "swipeLeft" to SWIPES,
)

/** What hides either bar, worded in the core's order (`HideBarWhen`). */
private val HIDE_BAR get() = intArrayOf(R.string.settings_hide_bar_sideways, R.string.settings_hide_bar_upright, R.string.settings_hide_bar_protected)
private val SWIPES get() = intArrayOf(R.string.settings_swipe_none, R.string.settings_swipe_queue, R.string.settings_swipe_play_next, R.string.settings_swipe_favourite, R.string.settings_swipe_download)

/** What a link, action or info row is called, and what search also finds it by. */
private fun itemWords(item: RowItem): Pair<Int, Int>? = when (item) {
    is RowItem.Link -> when (item.to) {
        SettingsLink.EQUALIZER -> R.string.settings_equalizer to 0
        SettingsLink.SYSTEM_EFFECTS -> R.string.settings_system_effects to 0
        SettingsLink.HOME_ROWS -> R.string.settings_home_rows to 0
        SettingsLink.LYRICS_SOURCES -> R.string.settings_lyrics_sources to R.string.settings_hint_lyrics_sources
        SettingsLink.DOWNLOADS -> R.string.settings_downloads to 0
        SettingsLink.YOUR_DEVICES -> R.string.settings_your_devices to R.string.settings_hint_your_devices
    }
    is RowItem.Action -> when (item.action) {
        SettingsAction.SYNC_LIBRARY -> R.string.settings_offline_search to R.string.settings_hint_offline_search
        SettingsAction.DOWNLOAD_FOLDER -> R.string.settings_download_folder to R.string.settings_hint_download_folder
        SettingsAction.CLEAR_DOWNLOADS -> R.string.settings_downloads to 0
        SettingsAction.CLEAR_STREAM -> R.string.settings_streamed to R.string.settings_hint_streamed
        SettingsAction.CLEAR_COVERS -> R.string.settings_covers to R.string.settings_hint_covers
        SettingsAction.CLEAR_LYRICS -> R.string.settings_lyrics_cache to R.string.settings_hint_lyrics_cache
        SettingsAction.CHECK_UPDATE -> R.string.settings_update_check_now to R.string.settings_hint_updates
        SettingsAction.MAKE_BACKUP -> R.string.settings_back_up to R.string.settings_hint_backup
        SettingsAction.RESTORE_BACKUP -> R.string.settings_restore to R.string.settings_hint_backup
        SettingsAction.ADD_SERVER, SettingsAction.JOIN_JAM -> null
    }
    is RowItem.Stored -> R.string.settings_stored to R.string.settings_hint_stored
    else -> null
}

/** The core's facts for a page, from this phone's. */
private fun pageFacts(res: Resources, f: SettingsFacts, rules: ProfileRules) = PageFacts(
    parts = rules.settings,
    indexed = rules.indexed,
    subsonic = rules.subsonic,
    car = res.configuration.uiMode and android.content.res.Configuration.UI_MODE_TYPE_MASK == android.content.res.Configuration.UI_MODE_TYPE_CAR,
    folders = f.folders.map { it.id },
    hasDownloads = f.storage.hasDownloads,
    syncing = f.sync.running,
    streamBytes = f.storage.streamBytes,
    coverBytes = f.storage.coverBytes,
    lyricsBytes = f.storage.lyricsBytes,
    storageBusy = f.storage.busy,
    unsentWaiting = f.storage.unsentWaiting.toUInt(),
    unsentDropped = f.storage.unsentDropped.toUInt(),
    nightly = dev.nori.music.app.BuildConfig.BUILD_TYPE == "nightly",
    store = dev.nori.music.app.BuildConfig.STORE,
    titleBarChoice = false,
)

/**
 * The settings search, over every row of every page in this [res]'s language (the core's rows, as the
 * pages have them, so the entry and the row cannot drift apart): titles first, then anything whose words
 * mention the query, each in the order of the pages (the core's `TextIndex`, one call per query).
 */
class SettingsSearch(res: Resources, p: StoredPrefs, s: SettingsState, f: SettingsFacts, rules: ProfileRules) {
    private data class Entry(val hit: SettingsHit, val words: List<String>)

    private val entries = buildList {
        val pages = dev.nori.music.ffi.settings.settingsPages(SettingsClient.PHONE, rules.settings)
        val facts = pageFacts(res, f, rules)
        fun page(id: String, name: Int, summary: Int) {
            val title = res.getString(name)
            val detail = res.getString(summary)
            add(Entry(SettingsHit(id, "", title, detail), listOf(title, detail)))
        }
        for ((id, group, words) in GROUPS) {
            if (group !in pages) continue
            if (words.second != 0) page(id, words.first, words.second)
            val section = res.getString(words.first)
            val sections = dev.nori.music.ffi.settings.settingsPage(group, SettingsClient.PHONE, p, s, facts)
            if (sections.any { it.id == SectionId.ADVANCED_OUTPUT }) {
                val title = res.getString(R.string.advanced)
                add(Entry(SettingsHit(id, settingKey(title), title, section), listOf(title)))
            }
            for (row in sections.flatMap { it.rows }) {
                if (!row.shown) continue
                val item = row.item
                val (name, description) = when (item) {
                    is RowItem.Setting -> SETTING_WORDS[item.spec.name]
                    is RowItem.LyricsSource -> s.lyricsSources.getOrNull(item.index.toInt())?.let { src ->
                        SERVICES[src.id]?.let { (t, _) -> t to (SERVICE_HINTS[src.id] ?: 0) }
                    }
                    else -> itemWords(item)
                } ?: continue
                val title = res.getString(name)
                val hint = when {
                    item is RowItem.Setting && item.spec.name == "autoEqEnabled" -> res.getString(autoEqDetail(s))
                    description == 0 -> ""
                    else -> res.getString(description)
                }
                val detail = if (hint.isEmpty()) section else res.getString(R.string.settings_hit_detail, section, hint)
                val fields = mutableListOf(title, hint)
                if (item is RowItem.Setting) when (item.spec.name) {
                    "profilePerOutput" -> fields.add(res.getString(R.string.settings_per_device_old))
                    "soundBypass" -> fields.add(res.getString(R.string.settings_sound_bypass_old))
                    "hiRes" -> fields.add(res.getString(R.string.settings_hi_res_old))
                    "maxRate" -> fields.add(res.getString(R.string.settings_max_rate_old))
                }
                // These controls live in the editor behind a single row on the Sound page.
                val link = (item as? RowItem.Link)?.to?.takeIf { row.enabled }
                if (link == SettingsLink.EQUALIZER) {
                    listOf(
                        R.string.eq_graphic, R.string.eq_parametric, R.string.presets, R.string.headphone_presets,
                        R.string.profiles, R.string.eq_auto_preamp, R.string.balance, R.string.mono, R.string.limiter,
                        R.string.frequency, R.string.gain, R.string.paste_preset, R.string.eq_filter_type, R.string.eq_channel,
                    ).mapTo(fields) { res.getString(it) }
                    fields.addAll(listOf("EQ", "Equalizer", "AutoEQ"))
                }
                add(Entry(SettingsHit(id, settingKey(title), title, detail, link), fields))
                // Your devices draws these itself: no page of the core's lists them.
                if (link == SettingsLink.YOUR_DEVICES) for (setting in DEVICES_SETTINGS) {
                    val (own, about) = SETTING_WORDS.getValue(setting)
                    val label = res.getString(own)
                    add(Entry(SettingsHit(YOUR_DEVICES, settingKey(label), label, res.getString(R.string.settings_hit_detail, title, res.getString(about))), listOf(label, res.getString(about))))
                }
            }
        }
        if (dev.nori.music.ffi.settings.SettingsPage.ABOUT in pages) page("licences", R.string.settings_page_licences, R.string.settings_hint_licences)
        page("plugins", R.string.plugins, R.string.plugins_summary)
    }.distinctBy { it.hit.group to it.hit.title }
    private val text = TextIndex(entries.map { it.words })

    fun find(query: String): List<SettingsHit> = text.ranked(query.trim()).map { entries[it.toInt()].hit }
}

/** One group's page for these settings, facts and the core's state; null for a group there is not, or one the profile does not open ([rules]). */
fun settingsPage(res: Resources, id: String, p: StoredPrefs, f: SettingsFacts, s: SettingsState, rules: ProfileRules): SettingsPage? {
    if (id == "licences" || id == YOUR_DEVICES) return SettingsPage(res.getString(pageTitle(id)!!), emptyList())
    val (_, page, words) = GROUPS.firstOrNull { it.first == id } ?: return null
    // The first run's page is no category of Settings, so the list leaves it out.
    if (page != dev.nori.music.ffi.settings.SettingsPage.SETUP_ONLINE && page !in dev.nori.music.ffi.settings.settingsPages(SettingsClient.PHONE, rules.settings)) return null
    val b = PageBuilder(res, p, f, s)
    val sections = dev.nori.music.ffi.settings.settingsPage(page, SettingsClient.PHONE, p, s, pageFacts(res, f, rules))
    // A server's libraries are drawn inside the server in use, not as rows of their own.
    val libraries = sections.firstOrNull { it.id == SectionId.MUSIC_FOLDERS }?.rows.orEmpty().filter { it.shown }.mapNotNull { r ->
        val item = r.item as? RowItem.MusicFolder ?: return@mapNotNull null
        f.folders.getOrNull(item.index.toInt())?.let { Pick("musicFolders", it.name, item.on, item.tapped) }
    }
    val shown = sections.filter { it.id != SectionId.MUSIC_FOLDERS }.map { sec ->
        val nested = mutableSetOf<SettingRow>()
        val rows = sec.rows.filter { it.shown }.mapNotNull { r ->
            b.row(r, libraries)?.also { if (r.depth > 0u && it !is SettingRow.Placed) nested.add(it) }
        }
        SettingsSection(sec.id, res.getString(b.sectionTitle(sec.id)), rows, nested)
    }.filter { it.rows.isNotEmpty() }
    return SettingsPage(res.getString(words.first), shown)
}

/** A setting the queue offers: its choice row as Settings words it, and whether it is on. */
data class QueueSettingUi(val row: SettingRow.Choice, val on: Boolean)

/** The settings the queue offers (the core's `queue_settings`) as [modes], those of the device playing it, have them, in [res]'s language. */
fun queueSettings(res: Resources, modes: dev.nori.music.ffi.model.QueueModes?): List<QueueSettingUi> =
    dev.nori.music.ffi.settings.queueSettings(modes).map { q ->
        val name = q.spec.name
        val title = SETTING_WORDS[name]?.first?.let(res::getString) ?: name
        val labels = NAMED[name]
        val options = q.spec.options.mapIndexed { i, v -> SettingOption(labels?.getOrNull(i)?.let(res::getString) ?: v, v) }
        QueueSettingUi(SettingRow.Choice(settingKey(title), name, title, options, q.value, options.firstOrNull { it.value == q.value }?.label ?: q.value, true), q.on)
    }

/** One of a DAC's modes, or what is playing: "44.1 kHz / 24 bit" (the rate in the phone's number style). */
fun dacModeWords(res: Resources, rate: UInt, bits: UInt): String =
    res.getString(R.string.settings_dac_mode, dev.nori.music.text.Fmt.kiloHertz(rate.toInt()), bits.toInt())

/** What the AudioTrack was opened with: "96.0 kHz / 32 bit, offloaded to the audio chip". */
fun dacTrackWords(res: Resources, t: dev.nori.music.playback.DacTrack): String {
    val mode = dacModeWords(res, t.rate.toUInt(), t.bits.toUInt())
    return if (t.offloaded) res.getString(R.string.settings_dac_offloaded, mode) else mode
}

/** Why a DAC plays nothing bit-perfect, in words. */
fun dacBlockWords(res: Resources, b: dev.nori.music.ffi.model.DacBlock): String = when (b) {
    is dev.nori.music.ffi.model.DacBlock.NoModeAtRate -> res.getString(R.string.settings_dac_no_mode, dev.nori.music.text.Fmt.kiloHertz(b.rate.toInt()))
    is dev.nori.music.ffi.model.DacBlock.NeedsExclusive -> {
        val depths = listOf(1 to 16, 2 to 24, 4 to 32).filter { (bit, _) -> b.depths.toInt() and bit != 0 }
            .joinToString(res.getString(R.string.settings_dac_or)) { (_, bits) -> res.getString(R.string.settings_dac_bits, bits) }
        res.getString(R.string.settings_dac_needs_exclusive, depths, dev.nori.music.text.Fmt.kiloHertz(b.rate.toInt()))
    }
    dev.nori.music.ffi.model.DacBlock.PlatformTooOld -> res.getString(R.string.settings_dac_old_android)
    dev.nori.music.ffi.model.DacBlock.Refused -> res.getString(R.string.settings_dac_refused)
}

/** Whether clearing [action] asks first, and what it says; null for one that is done at once. */
fun settingsActionAsks(res: Resources, action: String, f: SettingsFacts): ActionAsk? = when (action) {
    "clear-downloads" -> ActionAsk(
        res.getString(R.string.settings_clear_downloads_title),
        res.getString(R.string.settings_clear_downloads_text),
        res.getString(R.string.settings_clear),
    )
    // What is gone is fetched again from somebody else's services, song by song.
    "clear-lyrics" -> ActionAsk(
        res.getString(R.string.settings_clear_lyrics_title),
        res.getString(R.string.settings_clear_lyrics_text, Fmt.bytes(f.storage.lyricsBytes)),
        res.getString(R.string.settings_clear),
    )
    else -> null
}

/**
 * What an update's state says, for About's row and the banner: the version found, the download's progress,
 * what is missing or what went wrong. [current] is this build's version.
 */
fun updateWords(res: Resources, s: Updates.State, current: String, installs: Boolean): String = when (s) {
    Updates.State.Idle -> res.getString(R.string.update_version, current)
    Updates.State.Checking -> res.getString(R.string.update_checking)
    is Updates.State.UpToDate -> res.getString(R.string.update_latest, current)
    is Updates.State.Available ->
        if (installs) res.getString(R.string.update_available, s.update.version, Fmt.bytes(s.update.apkBytes.toLong()))
        else res.getString(R.string.update_available_elsewhere, s.update.version)
    is Updates.State.NoApk -> res.getString(R.string.update_no_apk, s.version)
    is Updates.State.CheckFailed -> res.getString(R.string.update_check_failed, s.error.said.orEmpty())
    is Updates.State.Downloading -> res.getString(R.string.update_downloading, Fmt.bytes(s.done), Fmt.bytes(s.total))
    is Updates.State.Installing -> res.getString(R.string.update_installing)
    is Updates.State.NeedsPermission -> res.getString(R.string.update_needs_permission)
    is Updates.State.Failed -> when (val why = s.why) {
        is Updates.Failure.Download -> res.getString(R.string.update_failed_download, why.error.said.orEmpty())
        is Updates.Failure.Size -> res.getString(R.string.update_failed_size, Fmt.bytes(why.got), Fmt.bytes(why.expected))
        Updates.Failure.NotThisApp -> res.getString(R.string.update_failed_not_nori)
        // Android's own message is for the log (it says INSTALL_FAILED_... in capitals): each kind is worded here.
        is Updates.Failure.Install -> res.getString(
            when (why.status) {
                android.content.pm.PackageInstaller.STATUS_FAILURE_CONFLICT -> R.string.update_failed_signature
                android.content.pm.PackageInstaller.STATUS_FAILURE_STORAGE -> R.string.update_failed_storage
                android.content.pm.PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> R.string.update_failed_incompatible
                android.content.pm.PackageInstaller.STATUS_FAILURE_BLOCKED -> R.string.update_failed_blocked
                else -> R.string.update_failed_install
            },
        )
    }
}

/** The word on the update's main button in state [s] (see SettingsViewModel.updateNow); null for none. */
fun updateButton(res: Resources, s: Updates.State, installs: Boolean): String? = when (s) {
    is Updates.State.Available -> res.getString(if (installs) R.string.update_now else R.string.update_view)
    is Updates.State.NoApk -> res.getString(R.string.update_view)
    // Another try cannot get past a copy signed with another key: the release's page can.
    is Updates.State.Failed -> res.getString(if ((s.why as? Updates.Failure.Install)?.conflict == true) R.string.update_view else R.string.update_try_again)
    is Updates.State.NeedsPermission -> res.getString(R.string.update_allow)
    is Updates.State.Downloading -> res.getString(R.string.update_cancel)
    Updates.State.Checking, is Updates.State.Installing -> null
    else -> res.getString(R.string.update_check)
}

private fun autoEqDetail(s: SettingsState): Int = when {
    s.values["thirdPartyLookups"] == "false" -> R.string.settings_autoeq_offline
    s.values["autoEqAuto"] == "true" -> R.string.settings_autoeq_apply
    else -> R.string.settings_autoeq_suggest
}

/** Turns the core's rows into the screen's, in words. */
private class PageBuilder(val res: Resources, val p: StoredPrefs, val f: SettingsFacts, val s: SettingsState) {
    fun str(id: Int) = res.getString(id)
    fun str(id: Int, vararg args: Any) = res.getString(id, *args)

    fun sectionTitle(id: SectionId): Int = when (id) {
        SectionId.ACCOUNTS -> R.string.settings_group_servers
        SectionId.MUSIC_FOLDERS, SectionId.THIS_SERVER -> R.string.settings_section_this_server
        SectionId.BETWEEN -> R.string.settings_section_between
        SectionId.AUTOPLAY -> R.string.queue_autoplay
        SectionId.QUEUE -> R.string.settings_section_queue
        SectionId.EQUALIZER -> R.string.settings_section_equalizer
        SectionId.EFFECTS -> R.string.settings_section_effects
        SectionId.VOLUME -> R.string.settings_section_volume
        SectionId.OUTPUT -> R.string.settings_section_output
        SectionId.ADVANCED_OUTPUT -> R.string.advanced
        SectionId.THEME -> R.string.settings_section_theme
        SectionId.HOME -> R.string.settings_section_home
        SectionId.HOME_ROWS -> R.string.settings_home_rows
        SectionId.HOME_HIDDEN -> R.string.not_shown
        SectionId.SCREEN -> R.string.settings_section_screen
        SectionId.SCREEN_PROTECTION -> R.string.settings_section_screen_protection
        SectionId.MOTION -> R.string.settings_section_motion
        SectionId.DISPLAY -> R.string.settings_section_display
        SectionId.SOURCES -> R.string.settings_section_sources
        SectionId.ASKED_ORDER -> R.string.settings_section_asked_order
        SectionId.LISTS -> R.string.settings_section_lists
        SectionId.PLAYLISTS -> R.string.playlists
        SectionId.SEARCH -> R.string.settings_section_search
        SectionId.HISTORY -> R.string.settings_section_history
        SectionId.ONLINE -> R.string.settings_section_online
        SectionId.DEVICES -> R.string.settings_section_devices
        SectionId.STREAMING -> R.string.settings_section_streaming
        SectionId.BUFFERING -> R.string.settings_section_buffering
        SectionId.DOWNLOADS -> R.string.settings_section_downloads
        SectionId.STORAGE -> R.string.settings_section_storage
        SectionId.BACKUP -> R.string.settings_section_backup
        SectionId.UPDATES -> R.string.settings_updates
    }

    // How values read.
    fun offOr(v: String, words: (String) -> String) = if (v == "0") str(R.string.settings_off) else words(v)
    fun seconds(v: String) = str(R.string.settings_seconds, v)

    /** A setting value in words. */
    fun valueWords(name: String, v: String, options: List<String>): String {
        NAMED[name]?.let { labels -> return options.indexOf(v).takeIf { it in labels.indices }?.let { str(labels[it]) } ?: v }
        return when (name) {
            "crossfadeSec" -> offOr(v, ::seconds)
            "castVolumeStep" -> "$v%"
            "lyricsSize" -> when (v) {
                "0" -> str(R.string.settings_lyrics_size_small)
                "1" -> str(R.string.settings_lyrics_size_medium)
                "2" -> str(R.string.settings_lyrics_size_large)
                else -> v
            }
            "wifi", "mobile", "download" -> {
                val (rate, format) = v.split(':', limit = 2).let { it[0] to it.getOrElse(1) { "" } }
                when (format) {
                    "" -> str(R.string.settings_quality_original)
                    "mp3" -> str(R.string.settings_quality_mp3, rate.toInt())
                    "opus" -> str(R.string.settings_quality_opus, rate.toInt())
                    else -> "$rate $format"
                }
            }
            "cacheMb" -> v.toInt().let { mb -> if (mb >= 1024 && mb % 1024 == 0) str(R.string.settings_gigabytes, mb / 1024) else str(R.string.settings_megabytes, mb) }
            "songsAheadWifi", "songsAheadMobile" -> if (v == "1") str(R.string.settings_ahead_next) else res.getQuantityString(R.plurals.settings_ahead_songs, v.toInt(), v.toInt())
            "altMaxBitRate" -> if (v == "0") str(R.string.settings_alt_bitrate_none) else str(R.string.settings_kbps, v.toInt())
            else -> v
        }
    }

    /** The line under a setting: its current state, cost, or a detail missing from the label. */
    fun detail(name: String): String = when (name) {
        "autoEqEnabled" -> str(autoEqDetail(s))
        "autoMix" -> if (s.usesBeatModel) str(R.string.settings_beat_model_cost) else ""
        "similarListenBrainz" -> str(R.string.settings_similar_listenbrainz_detail)
        "castOriginal" -> str(R.string.settings_hint_cast_original)
        "headphoneSound" -> when (s.values[name]) {
            "NATURAL" -> str(R.string.settings_natural_detail)
            "WIDE" -> str(R.string.settings_wide_detail)
            else -> ""
        }
        "hiRes" -> str(R.string.settings_hi_res_detail)
        "soundBypass" -> str(R.string.settings_sound_bypass_detail)
        "bitPerfect" -> bitPerfectWords(f.dac)
        "offload" -> if (f.dac.device != null) str(R.string.settings_offload_usb) else if (s.offloadPaused) str(R.string.settings_offload_paused) else ""
        else -> ""
    }

    /** The screen's row for one of the core's; null for one this screen does not draw. */
    fun row(r: dev.nori.music.ffi.settings.SettingsRow, libraries: List<Pick>): SettingRow? = when (val item = r.item) {
        is RowItem.Setting -> setting(item.spec, item.value, item.chips, r.enabled)
        is RowItem.Link -> link(item.to).let { if (it is SettingRow.Link) it.copy(enabled = r.enabled) else it }
        is RowItem.Action -> action(item.action, r.enabled)
        is RowItem.Note -> when (item.note) {
            SettingsNote.HELD_BY_DAC -> SettingRow.Note(str(R.string.settings_held_by_dac))
            SettingsNote.DAC -> dacDetail(f.dac)?.let { SettingRow.Note(it) }
            SettingsNote.LYRICS_SOURCES -> SettingRow.Note(str(if (s.values["lyricsOnline"] == "true") R.string.settings_lyrics_sources_note else R.string.settings_lyrics_sources_note_off))
        }
        is RowItem.Stored -> {
            val st = f.storage
            val bytes = Fmt::bytes
            val t = str(R.string.settings_stored)
            val parts = listOf(
                UsagePart(str(R.string.settings_streamed), bytes(st.streamBytes), st.streamBytes),
                UsagePart(res.getQuantityString(R.plurals.settings_stored_downloads, st.allDownloadSongs, st.allDownloadSongs), bytes(st.downloadBytes), st.downloadBytes),
                UsagePart(str(R.string.settings_covers), bytes(st.coverBytes), st.coverBytes),
                UsagePart(str(R.string.settings_lyrics_cache), bytes(st.lyricsBytes), st.lyricsBytes),
                UsagePart(str(R.string.settings_stored_library), bytes(st.indexBytes), st.indexBytes),
            )
            val byProfile = st.profileDownloads.takeIf { it.size > 1 }.orEmpty().map { (profile, b) ->
                val name = p.servers.firstOrNull { dev.nori.music.ffi.settings.serverDb(it.id) == profile }?.let(::serverLabel)
                UsagePart(name ?: str(R.string.settings_removed_profile), bytes(b), b)
            }
            val today = java.time.LocalDate.now()
            val season = dev.nori.music.ffi.settings.seasonOf(p.season)
            val southern = dev.nori.music.ffi.look.southern(java.util.TimeZone.getDefault().id)
            val accents = dev.nori.music.ffi.look.usageAccents(season, today.monthValue.toUInt(), today.dayOfMonth.toUInt(), southern, isDark()).map { it.toInt() }
            SettingRow.Usage(settingKey(t), t, bytes(parts.sumOf { it.bytes }), parts, byProfile, accents)
        }
        is RowItem.Server -> p.servers.getOrNull(item.index.toInt())?.let { sv ->
            val active = sv.id == p.activeServerId
            val folded = (sv.id in f.folded).takeIf { sv.kind == dev.nori.music.ffi.settings.ServerKind.Group }
            // A member is called as its group calls it; an open folder shows its members, not their names again.
            val group = if (r.depth > 0u) p.servers.firstOrNull { sv.id in it.members } else null
            val members = group?.let { dev.nori.music.ffi.settings.groupMembers(p.servers, it) }
            val label = members?.let { memberName(it, sv, f.pluginNames) } ?: serverLabel(sv)
            val detail = when {
                members != null -> when (val under = dev.nori.music.ffi.settings.memberUnder(members, sv)) {
                    is dev.nori.music.ffi.settings.MemberUnder.Text -> under.text
                    dev.nori.music.ffi.settings.MemberUnder.NoUser -> noUser(sv)
                    dev.nori.music.ffi.settings.MemberUnder.Nothing -> ""
                }
                folded == false && sv.members.isNotEmpty() -> ""
                else -> serverDetail(sv)
            }
            SettingRow.Server(
                sv.id, label, detail, active, if (active) libraries else emptyList(), str(R.string.settings_music_folder_detail),
                inset = group != null, hidden = group != null && group.id in f.folded, folded = folded,
            )
        }
        is RowItem.LyricsSource -> s.lyricsSources.getOrNull(item.index.toInt())?.let { src ->
            val (title, about) = SERVICES[src.id] ?: return null
            val t = str(title)
            val detail = if (src.keySet) str(R.string.settings_lyrics_key_set, str(about)) else str(about)
            SettingRow.Ranked(settingKey(t), "lyricsService:${src.id}", src.id, t, detail, src.on, src.key, src.needsKey, src.keySet, src.asksKeyOnEnable, "lyricsKey:${src.id}")
        }
        is RowItem.Unsent -> {
            val t = str(R.string.settings_unsent)
            val parts = listOf(R.plurals.settings_unsent_waiting to item.waiting.toInt(), R.plurals.settings_unsent_dropped to item.dropped.toInt())
            SettingRow.Info(settingKey(t), t, parts.filter { it.second > 0 }.joinToString(" · ") { (id, n) -> res.getQuantityString(id, n, n) })
        }
        is RowItem.CompressionMeter -> SettingRow.CompressionMeter("compression-meter", r.enabled)
        // Not on the phone's pages: its Home rows are a page of their own (home-rows).
        is RowItem.MusicFolder, is RowItem.HomeRow -> null
    }

    /** Whether the app is dark: its setting, or the system's. */
    private fun isDark(): Boolean {
        val system = res.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK == android.content.res.Configuration.UI_MODE_NIGHT_YES
        return dev.nori.music.ffi.settings.themeIsDark(p.theme, system)
    }

    /** The season row: [options] are the core's, Follow first and then the seasons in their order. */
    fun seasons(key: String, title: String, options: List<SettingOption>, value: String): SettingRow {
        val dark = isDark()
        val today = java.time.LocalDate.now()
        val southern = dev.nori.music.ffi.look.southern(java.util.TimeZone.getDefault().id)
        val tiles = options.mapNotNull { o ->
            val season = dev.nori.music.ffi.settings.seasonOf(dev.nori.music.ffi.settings.ThemeSeason.valueOf(o.value)) ?: return@mapNotNull null
            // Its dark palette rather than black: on black every tile would be the same.
            val c = dev.nori.music.ffi.look.palette(season, 1u, 1u, false, dark, false)
            SeasonTile(season, o.value, o.label, c.page.toInt(), c.accent.toInt())
        }
        val now = dev.nori.music.ffi.look.seasonNow(today.monthValue.toUInt(), today.dayOfMonth.toUInt(), southern)
        return SettingRow.Seasons(key, "season", title, tiles, value, options.first().value, tiles.indexOfFirst { it.season == now.season }, options.first().label)
    }

    fun setting(spec: SettingSpec, value: String, chips: Boolean, enabled: Boolean): SettingRow? {
        val name = spec.name
        val title = SETTING_WORDS[name]?.first?.let(::str) ?: name
        val key = settingKey(title)
        return when (spec.kind) {
            SettingKind.SWITCH -> SettingRow.Toggle(key, name, title, detail(name), value == "true", enabled)
            SettingKind.CHOICE -> {
                val options = spec.options.map { SettingOption(valueWords(name, it, spec.options), it) }
                if (name == "season") seasons(key, title, options, value)
                else if (chips) SettingRow.ChipChoice(key, name, title, if (!enabled && name == "headphoneSound") "" else detail(name), options, value, enabled)
                else SettingRow.Choice(key, name, title, options, value, options.firstOrNull { it.value == value }?.label ?: valueWords(name, value, spec.options), enabled)
            }
            SettingKind.FLAGS -> SettingRow.Flags(key, name, title, detail(name), spec.options.map { SettingOption(valueWords(name, it, spec.options), it) }, value, enabled)
            SettingKind.LEVEL -> {
                val db = value.toFloatOrNull() ?: spec.min
                val shown = if (db <= 0f) str(R.string.settings_off) else str(R.string.settings_db, Fmt.signedDb(db))
                SettingRow.Slider(key, name, str(R.string.settings_volume_boost, shown), db, spec.min, spec.max, false, if (name == "volumeBoostDb") EqLevel.VOLUME_BOOST else null, enabled)
            }
        }
    }

    fun link(to: SettingsLink): SettingRow = when (to) {
        SettingsLink.EQUALIZER -> {
            // The chain is taken out of the path by the same rule the transitions are, so the row says so
            // rather than reading "On" over sound it is not touching.
            val status = f.eqOn?.let { str(R.string.onboard_on, it) } ?: str(when (s.eqStatus) {
                EqStatus.BIT_PERFECT -> R.string.settings_equalizer_off_now
                EqStatus.NO_PROCESSING -> R.string.settings_equalizer_no_processing
                EqStatus.ON -> R.string.settings_on
                EqStatus.OFF -> R.string.settings_off
            })
            linkRow(R.string.settings_equalizer, status, s.untouched, "equalizer")
        }
        SettingsLink.SYSTEM_EFFECTS -> linkRow(R.string.settings_system_effects, "", false, "system-effects")
        SettingsLink.HOME_ROWS -> linkRow(R.string.settings_home_rows, "", false, "home-rows")
        SettingsLink.LYRICS_SOURCES -> {
            val n = s.lyricsSources.count { it.on }
            val status = if (n == 0) str(R.string.settings_lyrics_sources_none) else res.getQuantityString(R.plurals.settings_lyrics_sources_on, n, n)
            linkRow(R.string.settings_lyrics_sources, status, n == 0, "page:lyrics-sources")
        }
        SettingsLink.DOWNLOADS -> linkRow(R.string.settings_downloads, "", false, "downloads")
        SettingsLink.YOUR_DEVICES -> linkRow(R.string.settings_your_devices, "", false, "page:$YOUR_DEVICES")
    }

    fun action(a: SettingsAction, enabled: Boolean): SettingRow? {
        val clearing = str(if (f.storage.busy) R.string.settings_clearing else R.string.settings_clear)
        return when (a) {
            SettingsAction.SYNC_LIBRARY -> {
                val sync = f.sync
                val indexed = sync.indexed
                val counts = str(
                    R.string.settings_offline_search_detail,
                    res.getQuantityString(R.plurals.settings_songs, indexed.songs.toInt(), indexed.songs.toInt()),
                    res.getQuantityString(R.plurals.settings_albums, indexed.albums.toInt(), indexed.albums.toInt()),
                    res.getQuantityString(R.plurals.settings_artists, indexed.artists.toInt(), indexed.artists.toInt()),
                ) + if (indexed.picturesFailed > 0u) "\n" + say.coversFailed(indexed.picturesFailed.toInt()) else ""
                val t = str(R.string.settings_offline_search)
                SettingRow.Action(settingKey(t), t, sync.error ?: counts, str(if (sync.running) R.string.settings_updating else R.string.settings_update), enabled, sync.error != null, "sync-library")
            }
            SettingsAction.DOWNLOAD_FOLDER -> {
                val title = str(R.string.settings_download_folder)
                val volumes = f.storage.downloadVolumes
                val options = listOf(SettingOption(str(R.string.settings_internal_storage), "")) +
                    volumes.orEmpty().map { (path, label) -> SettingOption(label, path) }
                val selected = p.downloadFolders.selected.orEmpty()
                val shown = options.firstOrNull { it.value == selected }?.label
                    ?: volumes?.let { str(R.string.settings_storage_unavailable) }
                val canChoose = enabled && volumes != null && (options.size > 1 || selected.isNotEmpty())
                val hint = if (volumes?.isEmpty() == true && selected.isEmpty()) str(R.string.settings_download_card) else null
                SettingRow.Choice(settingKey(title), "downloadFolder", title, options, selected, shown, canChoose, hint)
            }
            SettingsAction.CLEAR_DOWNLOADS -> actionRow(R.string.settings_downloads, str(R.string.settings_downloads_detail), clearing, enabled, "clear-downloads")
            SettingsAction.CLEAR_STREAM -> actionRow(R.string.settings_streamed, str(R.string.settings_streamed_detail), clearing, enabled, "clear-stream")
            SettingsAction.CLEAR_COVERS -> actionRow(R.string.settings_covers, str(R.string.settings_covers_detail), clearing, enabled, "clear-covers")
            SettingsAction.CLEAR_LYRICS -> actionRow(R.string.settings_lyrics_cache, str(R.string.settings_lyrics_cache_detail, Fmt.bytes(f.storage.lyricsBytes)), clearing, enabled, "clear-lyrics")
            SettingsAction.ADD_SERVER -> SettingRow.Button(str(R.string.settings_add_server), "add-server")
            SettingsAction.CHECK_UPDATE -> {
                // About's update check, with where it stands and its one button.
                val u = f.update
                val button = updateButton(res, u, f.installsUpdates)
                val act = when (u) {
                    is Updates.State.Downloading -> "update-cancel"
                    is Updates.State.Available, is Updates.State.Failed, is Updates.State.NeedsPermission, is Updates.State.NoApk -> "update-go"
                    else -> "update-check"
                }
                val t = str(R.string.settings_update_check_now)
                val failed = u is Updates.State.Failed || u is Updates.State.CheckFailed
                SettingRow.Action(
                    settingKey(t), t, updateWords(res, u, dev.nori.music.app.BuildConfig.VERSION_NAME, f.installsUpdates),
                    button ?: str(R.string.update_check), button != null, failed, act,
                )
            }
            SettingsAction.MAKE_BACKUP -> backupRow(false, enabled)
            SettingsAction.RESTORE_BACKUP -> backupRow(true, enabled)
            SettingsAction.JOIN_JAM -> null
        }
    }

    /** Making a backup ([restore] false) or restoring one: its line says how the last one went. */
    fun backupRow(restore: Boolean, enabled: Boolean): SettingRow.Action {
        val b = f.backup
        val t = str(if (restore) R.string.settings_restore else R.string.settings_back_up)
        val said = say.backup(b, restore) ?: str(if (restore) R.string.settings_restore_detail else R.string.settings_back_up_detail)
        val failed = b is BackupUi.Failed && b.restore == restore
        // After a restore that left the pairing behind, the row offers pairing again.
        val pair = restore && (b as? BackupUi.Restored)?.result?.pairingNotRestored == true
        val button = str(if (pair) R.string.sync_pair else if (restore) R.string.settings_backup_open else R.string.settings_backup_save)
        val act = if (pair) "pair-device" else if (restore) "restore" else "backup"
        return SettingRow.Action(settingKey(t), t, said, button, enabled && b !is BackupUi.Working, failed, act)
    }

    fun actionRow(title: Int, detail: String, button: String, enabled: Boolean, act: String): SettingRow.Action {
        val t = str(title)
        return SettingRow.Action(settingKey(t), t, detail, button, enabled, false, act)
    }

    fun linkRow(title: Int, status: String, dimmed: Boolean, act: String): SettingRow.Link {
        val t = str(title)
        return SettingRow.Link(settingKey(t), t, status, dimmed, act)
    }

    /** The bit-perfect switch's second line: what the DAC is doing, why it cannot, or what the switch is for. */
    fun bitPerfectWords(d: DacState): String = when {
        d.bitPerfect -> str(R.string.settings_bit_perfect_on, d.device ?: "null", (d.sampleRate / 1000.0).toString(), d.bits)
        d.blockedBy != null -> str(R.string.settings_bit_perfect_blocked, d.device ?: str(R.string.settings_bit_perfect_usb_dac), dacBlockWords(res, d.blockedBy!!))
        d.device != null && d.supported -> str(R.string.settings_bit_perfect_connected, d.device!!)
        d.device != null -> str(R.string.settings_bit_perfect_unsupported, d.device!!)
        else -> ""
    }

    /** "Offers … · playing … · output …"; null when there is nothing to say. */
    fun dacDetail(d: DacState): String? {
        val parts = listOfNotNull(
            d.modes.takeIf { it.isNotEmpty() }?.let { m -> str(R.string.settings_dac_offers, m.joinToString(", ") { dacModeWords(res, it.rate, it.bits) }) },
            d.playing?.let { str(R.string.settings_dac_playing, dacModeWords(res, it.rate, it.bits)) },
            d.track?.let { str(R.string.settings_dac_output, dacTrackWords(res, it)) },
        )
        return if (parts.isEmpty()) null else parts.joinToString(str(R.string.settings_dac_separator))
    }

    /** A profile without a name or an address is called by its kind. */
    private fun serverLabel(sv: SavedServer): String = sv.label.ifBlank { words(sv).name }

    private fun noUser(sv: SavedServer) = when {
        dev.nori.music.ffi.remote.isGuestKey(sv.apiKey) -> str(R.string.jam_role_guest)
        sv.id in f.librariesElsewhere -> str(R.string.profile_kind_local_elsewhere)
        else -> words(sv).noUser
    }

    private fun words(sv: SavedServer) = providerWords(res, sv.kind, (sv.kind as? dev.nori.music.ffi.settings.ServerKind.Plugin)?.let { f.pluginNames[it.id] ?: dev.nori.music.ffi.settings.pluginCalled(sv) })

    /** The line under a profile: who signs in (a group's members, unless they are its name), and what is special about it. */
    private fun serverDetail(sv: SavedServer): String {
        val who = if (sv.kind != dev.nori.music.ffi.settings.ServerKind.Group) sv.user
        else dev.nori.music.ffi.settings.groupLine(p.servers, sv)?.let { ms -> ms.joinToString(", ") { memberName(ms, it, f.pluginNames) } }
        val parts = mutableListOf<String>()
        who?.ifEmpty { noUser(sv) }?.takeIf { it.isNotEmpty() }?.let { parts += it }
        if (sv.wifiOnly) parts += str(R.string.settings_server_wifi_only)
        if (sv.altUrl.isNotBlank()) parts += str(R.string.settings_server_second_address)
        return parts.joinToString(str(R.string.settings_server_separator))
    }
}

