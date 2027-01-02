package dev.nori.music.app.ui

import android.content.res.Resources
import android.icu.text.MeasureFormat
import android.icu.util.Measure
import android.icu.util.MeasureUnit
import dev.nori.music.app.R
import dev.nori.music.text.isolatedName
import dev.nori.music.app.vm.BackupUi
import dev.nori.music.downloads.DownloadSourceUnavailable
import dev.nori.music.downloads.DownloadSubmission
import dev.nori.music.ffi.JamException
import dev.nori.music.ffi.JamJoin
import dev.nori.music.ffi.backup.BackupException
import dev.nori.music.ffi.backup.RestoreWarning
import dev.nori.music.ffi.model.CoreException
import dev.nori.music.ffi.model.PlaybackError
import dev.nori.music.ffi.model.SmartProblem
import dev.nori.music.ffi.plugins.MenuException
import dev.nori.music.ffi.plugins.PluginReturn
import dev.nori.music.ffi.transfers.DownloadFailure
import dev.nori.music.net.Failures
import dev.nori.music.ffi.library.AlbumDetail
import dev.nori.music.ffi.library.DiscGroup
import dev.nori.music.ffi.library.ServerHistory
import dev.nori.music.ffi.library.StatsPage
import dev.nori.music.ffi.library.StatKind
import dev.nori.music.ffi.library.StatsPeriod
import dev.nori.music.ffi.library.StatsSource
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.devices.OutputPort
import dev.nori.music.ffi.library.AlbumSort
import dev.nori.music.ffi.library.ArtistSort
import dev.nori.music.ffi.library.DownloadAct
import dev.nori.music.ffi.library.GenreSort
import dev.nori.music.ffi.library.LibrarySort
import dev.nori.music.ffi.library.PlaylistSort
import dev.nori.music.ffi.settings.LibrarySection
import dev.nori.music.ffi.library.MixName
import dev.nori.music.ffi.library.ReleaseGroup
import dev.nori.music.ffi.library.ReleaseKind
import dev.nori.music.ffi.library.RowSwipeAct
import dev.nori.music.ffi.library.SleepChoice
import dev.nori.music.ffi.library.SongAction
import dev.nori.music.ffi.model.AutoEqEntry
import dev.nori.music.ffi.model.PresetKind
import dev.nori.music.ffi.model.SmartBuiltin
import dev.nori.music.ffi.settings.BandMark
import dev.nori.music.ffi.settings.EqBypass
import dev.nori.music.ffi.settings.LyricsOrigin
import dev.nori.music.ffi.settings.BandChannel
import dev.nori.music.ffi.model.EqKind
import dev.nori.music.ffi.settings.HomeRow
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.text.Fmt

/**
 * A kind of profile's words (the core's providers): what it is called, what adding one does and its button,
 * what is said under a profile that names no user, and its account's words. Subsonic's are the app's own; a
 * plugin's name and about are the plugin's ([pluginName], [pluginAbout]), the rest the app's words for any
 * provider, its name in them.
 */
class ProviderWords(val name: String, val hint: String, val add: String, val noUser: String, val account: AccountWords)

/** The words of a provider whose account signs in apart from its form (`ProviderInfo.sign_in`). */
class AccountWords(
    val signInHint: String, val pageButton: String, val pageTitle: String, val pageRefused: String, val pasteInstead: String, val pasteSteps: List<String>,
    val pasteGuide: String, val pasteLabel: String, val risk: String, val offerTitle: String, val offerText: String, val signedOutAgain: String, val blocked: String, val blockedRisk: String, val noSession: String,
    val refused: String, val unreachable: String, val code: CodeWords,
)

/** The words of signing in with a code allowed in a browser (`SignIn::Code`). */
class CodeWords(
    val button: String, val how: String, val asking: String, val copy: String, val copied: String, val waiting: String,
    val expired: String, val renew: String, val refused: String,
)

/** [kind]'s words; a plugin kind is named by [pluginName] (its id until the plugin's words are read), [pluginAbout] its hint. */
fun providerWords(r: Resources, kind: ServerKind, pluginName: String? = null, pluginAbout: String? = null): ProviderWords {
    val name = when (kind) {
        ServerKind.Jellyfin -> r.getString(R.string.profile_kind_jellyfin)
        ServerKind.Subsonic -> r.getString(R.string.profile_kind_server)
        ServerKind.Local -> r.getString(R.string.profile_kind_local)
        ServerKind.Group -> r.getString(R.string.profile_kind_group)
        is ServerKind.Plugin -> pluginName ?: kind.id
    }
    val embedded = name.isolatedName()
    val jellyfin = kind == ServerKind.Jellyfin
    val account = AccountWords(
        r.getString(R.string.provider_sign_in_hint), r.getString(R.string.provider_sign_in_page, embedded), name, r.getString(R.string.provider_page_refused, embedded),
        r.getString(R.string.provider_paste_instead), listOf(
            r.getString(R.string.provider_paste_step_1, embedded), r.getString(R.string.provider_paste_step_2), r.getString(R.string.provider_paste_step_3),
            r.getString(R.string.provider_paste_step_4), r.getString(R.string.provider_paste_step_5),
        ),
        r.getString(R.string.provider_paste_guide), r.getString(R.string.provider_cookies),
        r.getString(R.string.provider_account_risk, embedded), r.getString(R.string.provider_offer_title, embedded), r.getString(if (jellyfin) R.string.provider_sign_in_hint else R.string.provider_offer_text),
        r.getString(R.string.provider_signed_out_again, embedded), if (jellyfin) r.getString(R.string.provider_sign_in_hint) else r.getString(R.string.provider_blocked, embedded), r.getString(R.string.provider_blocked_risk, embedded), r.getString(R.string.provider_no_session), r.getString(R.string.provider_refused, embedded),
        r.getString(R.string.provider_unreachable, embedded),
        CodeWords(
            r.getString(R.string.provider_code_button), if (jellyfin) r.getString(R.string.jellyfin_code_how) else r.getString(R.string.provider_code_how, embedded), r.getString(R.string.provider_code_asking),
            r.getString(R.string.provider_code_copy), r.getString(R.string.provider_code_copied),
            r.getString(R.string.provider_code_waiting), r.getString(R.string.provider_code_expired), r.getString(R.string.provider_code_renew),
            r.getString(R.string.provider_code_refused),
        ),
    )
    return when (kind) {
        ServerKind.Jellyfin -> ProviderWords(name, r.getString(R.string.jellyfin_hint), r.getString(R.string.connect), r.getString(R.string.profile_kind_plugin_no_user), account)
        ServerKind.Subsonic -> ProviderWords(name, r.getString(R.string.server_hint), r.getString(R.string.connect), r.getString(R.string.settings_server_api_key), account)
        ServerKind.Local -> ProviderWords(name, "", r.getString(R.string.provider_add, embedded), r.getString(R.string.profile_kind_local_no_user), account)
        ServerKind.Group -> ProviderWords(name, "", r.getString(R.string.new_group), r.getString(R.string.group_empty), account)
        is ServerKind.Plugin -> ProviderWords(name, pluginAbout.orEmpty(), r.getString(R.string.provider_add, embedded), r.getString(R.string.profile_kind_plugin_no_user), account)
    }
}

class AlbumCaptions(
    summary: String, quality: String? = null, val shorter: List<String> = emptyList(),
    val details: (() -> List<Pair<String, String>>)? = null,
) {
    val full = listOfNotNull(summary, quality).joinToString(" · ")
}

/**
 * Every word the screens say, from the app's string resources (res/values/strings.xml), so the app can
 * be translated. The fixed words are read once per locale into fields ([say] is rebuilt when the locale
 * changes); a word with a number or a name in it is a function. Numbers themselves are [Fmt]'s. The core
 * says none of these: it hands over data and kinds, and this words them.
 */
class Say(private val r: Resources) {
    /** The app's resources in its language, for words read outside a screen (a view model's). */
    val resources: Resources get() = r

    val home: String = r.getString(R.string.home)
    val search: String = r.getString(R.string.search)
    val library: String = r.getString(R.string.library)
    val settings: String = r.getString(R.string.settings)
    val more: String = r.getString(R.string.more)
    val next: String = r.getString(R.string.next)
    val previous: String = r.getString(R.string.previous)
    val play: String = r.getString(R.string.play)
    val pause: String = r.getString(R.string.pause)
    val shuffle: String = r.getString(R.string.shuffle)
    val repeat: String = r.getString(R.string.repeat)
    val autoplay: String = r.getString(R.string.queue_autoplay)
    val queue: String = r.getString(R.string.queue)
    /** Where what plays next comes from: its album. */
    fun queueFrom(album: String): String = r.getString(R.string.queue_from, album.isolatedName())
    val lyrics: String = r.getString(R.string.lyrics)
    val jamPausedHere: String = r.getString(R.string.jam_paused_here)
    val favourite: String = r.getString(R.string.favourite)
    val addToFavourites: String = r.getString(R.string.add_to_favourites)
    val removeFromFavourites: String = r.getString(R.string.remove_from_favourites)
    val remove: String = r.getString(R.string.remove)
    val undo: String = r.getString(R.string.undo)
    fun queueRemoved(title: String): String = r.getString(R.string.queue_removed, title.isolatedName())
    fun queueCleared(n: Int): String = r.getQuantityString(R.plurals.queue_cleared, n, n)
    val queuePrevious: String = r.getString(R.string.queue_previous)
    val queueRestore: String = r.getString(R.string.queue_restore)
    fun coversFailed(n: Int): String = r.getQuantityString(R.plurals.settings_covers_failed, n, n)
    val cancel: String = r.getString(R.string.cancel)
    val done: String = r.getString(R.string.done)
    val close: String = r.getString(R.string.close)
    val create: String = r.getString(R.string.create)
    val delete: String = r.getString(R.string.delete)
    val edit: String = r.getString(R.string.edit)
    val rename: String = r.getString(R.string.rename)
    val moveUp: String = r.getString(R.string.move_up)
    val moveDown: String = r.getString(R.string.move_down)
    val removeFromPlaylist: String = r.getString(R.string.remove_from_playlist)
    val saveM3u: String = r.getString(R.string.save_m3u)
    val save: String = r.getString(R.string.save)
    fun serviceKey(service: String): String = r.getString(R.string.settings_service_key, service)
    val betterLyricsKeyAsk: String = r.getString(R.string.settings_betterlyrics_key_ask)
    val keyChange: String = r.getString(R.string.settings_key_change)
    val backupPasswordNew: String = r.getString(R.string.settings_backup_password_new)
    val backupPasswordNewText: String = r.getString(R.string.settings_backup_password_new_text)
    val backupPassword: String = r.getString(R.string.settings_backup_password)
    val backupSave: String = r.getString(R.string.settings_backup_save)
    val backupOpen: String = r.getString(R.string.settings_backup_open)
    val addKey: String = r.getString(R.string.settings_add_key)
    val paxsenixKeyAsk: String = r.getString(R.string.settings_paxsenix_key_ask)
    val paxsenixKeyChange: String = r.getString(R.string.settings_paxsenix_key_change)
    val changeKey: String = r.getString(R.string.settings_change_key)
    val add: String = r.getString(R.string.add)
    val copyIt: String = r.getString(R.string.copy_it)
    val reportProblem: String = r.getString(R.string.report_problem)
    val crashClosed: String = r.getString(R.string.crash_closed)
    val crashReport: String = r.getString(R.string.crash_report)
    val supportTitle: String = r.getString(R.string.support_title)
    val supportLine: String = r.getString(R.string.support_line)
    val supportAmount: String = r.getString(R.string.support_amount)
    val supportOther: String = r.getString(R.string.support_other)
    val supportEveryMonth: String = r.getString(R.string.support_every_month)
    val supportCurrency: String = r.getString(R.string.support_currency)
    val supportGiveNothing: String = r.getString(R.string.support_give_nothing)
    fun supportGive(amount: String): String = r.getString(R.string.support_give, amount)
    fun supportGiveMonthly(amount: String): String = r.getString(R.string.support_give_monthly, amount)
    fun supportLeast(amount: String): String = r.getString(R.string.support_least, amount)
    fun supportMost(amount: String): String = r.getString(R.string.support_most, amount)
    val supportMonthly: String = r.getString(R.string.support_monthly)
    val supportMonthlyOn: String = r.getString(R.string.support_monthly_on)
    fun supportEnds(date: String): String = r.getString(R.string.support_ends, date)
    val supportCard: String = r.getString(R.string.support_card)
    val supportStop: String = r.getString(R.string.support_stop)
    val supportKeep: String = r.getString(R.string.support_keep)
    fun supportThanksMonths(n: Int): String = r.getQuantityString(R.plurals.support_thanks_months, n, n)
    val supportThanks: String = r.getString(R.string.support_thanks)
    val supportOtherCurrency: String = r.getString(R.string.support_other_currency)
    val supportFailed: String = r.getString(R.string.support_failed)
    val reportProblemDetail: String = r.getString(R.string.report_problem_detail)
    val reportFailed: String = r.getString(R.string.report_failed)
    val clear: String = r.getString(R.string.clear)
    val clearAll: String = r.getString(R.string.clear_all)
    val reset: String = r.getString(R.string.reset)
    val open: String = r.getString(R.string.open)
    val import: String = r.getString(R.string.import_it)
    val name: String = r.getString(R.string.name)
    val sort: String = r.getString(R.string.sort)
    val filter: String = r.getString(R.string.filter)
    val find: String = r.getString(R.string.find)
    val filterValues: String = r.getString(R.string.filter_values)
    val filterAlbums: String = r.getString(R.string.filter_albums)
    val filterSongs: String = r.getString(R.string.filter_songs)
    val filterAny: String = r.getString(R.string.filter_any)
    val filterGenre: String = r.getString(R.string.filter_genre)
    val filterYear: String = r.getString(R.string.filter_year)
    val filterGrouping: String = r.getString(R.string.filter_grouping)
    val filterMood: String = r.getString(R.string.filter_mood)
    val filterReleaseType: String = r.getString(R.string.filter_release_type)
    val filterCompilation: String = r.getString(R.string.filter_compilation)
    val filterCompilations: String = r.getString(R.string.filter_compilations)
    val filterNotCompilations: String = r.getString(R.string.filter_not_compilations)
    val nothingMatchesFilter: String = r.getString(R.string.nothing_matches_filter)
    val get: String = r.getString(R.string.get)
    val retry: String = r.getString(R.string.retry)
    val automatic: String = r.getString(R.string.automatic)
    val chosen: String = r.getString(R.string.chosen)
    val nowPlayingBar: String = r.getString(R.string.now_playing_bar)
    val notInLibraryYet: String = r.getString(R.string.not_in_library_yet)
    val nothingMatches: String = r.getString(R.string.nothing_matches)
    val listenNow: String = r.getString(R.string.listen_now)
    /** Who left the queue the Home page offers. */
    fun continueFrom(by: dev.nori.music.ffi.library.QueueBy): String = when (by) {
        is dev.nori.music.ffi.library.QueueBy.Nori -> r.getString(R.string.continue_from_nori)
        is dev.nori.music.ffi.library.QueueBy.App -> r.getString(R.string.continue_from_app, by.name.isolatedName())
    }
    val homeRowsTitle: String = r.getString(R.string.settings_home_rows)
    val recentlyAdded: String = r.getString(R.string.library_recently_added)
    val showAll: String = r.getString(R.string.show_all)
    val showLess: String = r.getString(R.string.show_less)
    private val untitled: String = r.getString(R.string.untitled)
    /** A song's title as shown: Untitled for one that has none (some uploads have a blank one). */
    fun title(t: String): String = t.ifBlank { untitled }
    private val single: String = r.getString(R.string.player_single)
    /** A song's album as the player names it: Single for one that has none but a release to open. */
    fun album(name: String?, opens: Boolean): String = name.orEmpty().ifEmpty { if (opens) single else "" }
    val yourAlbums: String = r.getString(R.string.library_your_albums)
    val yourPlaylists: String = r.getString(R.string.library_your_playlists)
    val myPlaylists: String = r.getString(R.string.my_playlists)
    val sharedPlaylists: String = r.getString(R.string.shared_playlists)
    val smartPlaylists: String = r.getString(R.string.smart_playlists)
    val forYou: String = r.getString(R.string.for_you)
    val holdARowToMoveIt: String = r.getString(R.string.hold_a_row_to_move_it)
    val notShown: String = r.getString(R.string.not_shown)
    val searchHint: String = r.getString(R.string.search_hint)
    val recentSearches: String = r.getString(R.string.recent_searches)
    val albums: String = r.getString(R.string.albums)
    val artists: String = r.getString(R.string.artists)
    val songs: String = r.getString(R.string.songs)
    val playlists: String = r.getString(R.string.playlists)
    val smart: String = r.getString(R.string.smart)
    val history: String = r.getString(R.string.history)
    val favourites: String = r.getString(R.string.favourites)
    val genres: String = r.getString(R.string.genres)
    val decades: String = r.getString(R.string.decades)
    val folders: String = r.getString(R.string.folders)
    val radio: String = r.getString(R.string.radio)
    val playerLive: String = r.getString(R.string.player_live)
    val downloads: String = r.getString(R.string.downloads)
    val filterArtists: String = r.getString(R.string.filter_artists)
    val newPlaylist: String = r.getString(R.string.new_playlist)
    val importPlaylist: String = r.getString(R.string.import_playlist)
    val importFromLink: String = r.getString(R.string.import_from_link)
    val importFromFile: String = r.getString(R.string.import_from_file)
    val importFromSpotify: String = r.getString(R.string.import_from_spotify)
    val spotifyLink: String = r.getString(R.string.spotify_link)
    val linkNotAList: String = r.getString(R.string.link_not_a_list)
    val linkUnreadable: String = r.getString(R.string.link_unreadable)
    val importFileEmpty: String = r.getString(R.string.import_file_empty)
    val importNotFound: String = r.getString(R.string.import_not_found)
    val importLeftOut: String = r.getString(R.string.import_left_out)
    val leaveOut: String = r.getString(R.string.leave_out)
    val createPlaylist: String = r.getString(R.string.create_playlist)
    val likedSongs: String = r.getString(R.string.liked_songs)
    val playlistsInFile: String = r.getString(R.string.playlists_in_file)
    /** An import list's name: a Spotify export's liked songs have none. */
    fun importName(list: dev.nori.music.ffi.library.ImportList): String = list.name ?: likedSongs
    fun importFound(found: Int, songs: Int): String = r.getString(R.string.import_found, found, songs)
    fun importCut(songs: Int): String = r.getString(R.string.import_cut, songs)
    /** "Finding songs: 48 of 201 · 3:40 left", the time once it can be said. */
    fun importFinding(looked: Int, songs: Int, secondsLeft: Int?): String = StringBuilder(r.getString(R.string.import_finding, looked, songs)).also {
        if (secondsLeft != null) { it.append(" · "); dev.nori.music.downloads.appendEta(r, it, secondsLeft.toLong()) }
    }.toString()
    val starredFavourites: String = r.getString(R.string.starred_favourites)
    val newStation: String = r.getString(R.string.new_station)
    val streamUrl: String = r.getString(R.string.stream_url)
    val downloadQueue: String = r.getString(R.string.download_queue)
    val addAllToQueue: String = r.getString(R.string.add_all_to_queue)
    val downloadAll: String = r.getString(R.string.download_all)
    val downloadEverything: String = r.getString(R.string.download_everything)
    val addToQueue: String = r.getString(R.string.add_to_queue)
    val openInBrowser: String = r.getString(R.string.open_in_browser)
    val moreSongsComing: String = r.getString(R.string.more_songs_coming)
    val topSongs: String = r.getString(R.string.top_songs)
    val similarArtists: String = r.getString(R.string.similar_artists)
    val sleepTimer: String = r.getString(R.string.sleep_timer)
    val addToPlaylist: String = r.getString(R.string.add_to_playlist)
    val editPlaylist: String = r.getString(R.string.edit_playlist)
    val playlistSaved: String = r.getString(R.string.playlist_saved)
    val playlistName: String = r.getString(R.string.playlist_name)
    val lyricsOffset: String = r.getString(R.string.lyrics_offset)
    val lyricsEarlier: String = r.getString(R.string.lyrics_earlier)
    /** What a playlist offered for [asked] songs has of them: its size when none, else how many. */
    fun playlistHolds(holds: Int, asked: Int, songs: Int?): String = when (holds) {
        0 -> songs?.let(::songs).orEmpty()
        asked -> r.getQuantityString(R.plurals.playlist_has_all, asked, asked)
        else -> r.getString(R.string.playlist_has_some, holds, asked)
    }
    val details: String = r.getString(R.string.details)
    val mixAnalysis = r.getString(R.string.mix_analysis)
    val mixMusicalKey = r.getString(R.string.mix_musical_key)
    val mixShiftedKey = r.getString(R.string.mix_shifted_key)
    val mixKeyConfidence = r.getString(R.string.mix_key_confidence)
    val mixTempo = r.getString(R.string.mix_tempo)
    val mixTempoConfidence = r.getString(R.string.mix_tempo_confidence)
    val mixMeter = r.getString(R.string.mix_meter)
    val mixIntegrated = r.getString(R.string.mix_integrated)
    val mixIntroEnd = r.getString(R.string.mix_intro_end)
    val mixDrop = r.getString(R.string.mix_drop)
    val mixFirstVocal = r.getString(R.string.mix_first_vocal)
    val mixLastVocal = r.getString(R.string.mix_last_vocal)
    val mixOutroStart = r.getString(R.string.mix_outro_start)
    val mixPreview = r.getString(R.string.mix_preview)
    val noTransition = r.getString(R.string.mix_no_transition)
    val noWaveform = r.getString(R.string.mix_no_waveform)
    val seeMix = r.getString(R.string.mix_see)
    val mixPlanned = r.getString(R.string.mix_planned)
    val fullMix = r.getString(R.string.mix_full)
    val zoomMix = r.getString(R.string.mix_zoom)
    val followMix = r.getString(R.string.mix_follow)
    val mixVolume = r.getString(R.string.settings_section_volume)
    val mixBass = r.getString(R.string.mix_bass)
    fun mixMove(move: dev.nori.music.ffi.queue.MixMove): Pair<String, String> {
        val (title, info) = when (move) {
            dev.nori.music.ffi.queue.MixMove.BLEND -> R.string.mix_blend to R.string.mix_blend_info
            dev.nori.music.ffi.queue.MixMove.ROLL -> R.string.mix_roll to R.string.mix_roll_info
            dev.nori.music.ffi.queue.MixMove.FILTER -> R.string.filter to R.string.mix_filter_info
            dev.nori.music.ffi.queue.MixMove.ROLL_FILTER -> R.string.mix_roll_filter to R.string.mix_roll_filter_info
            dev.nori.music.ffi.queue.MixMove.BASS_SWAP -> R.string.mix_swap to R.string.mix_swap_info
            dev.nori.music.ffi.queue.MixMove.HANDOFF -> R.string.mix_handoff to R.string.mix_handoff_info
            dev.nori.music.ffi.queue.MixMove.ECHO -> R.string.mix_echo to R.string.mix_echo_info
            dev.nori.music.ffi.queue.MixMove.REVERB -> R.string.mix_reverb to R.string.mix_reverb_info
            dev.nori.music.ffi.queue.MixMove.BRAKE -> R.string.mix_brake to R.string.mix_brake_info
            dev.nori.music.ffi.queue.MixMove.LOOP -> R.string.mix_loop to R.string.mix_loop_info
        }
        return r.getString(title) to r.getString(info)
    }
    val playlist: String = r.getString(R.string.playlist)
    val clearSelection: String = r.getString(R.string.clear_selection)
    val addedByYou: String = r.getString(R.string.added_by_you)
    val reorder: String = r.getString(R.string.reorder)
    val later: String = r.getString(R.string.later)
    val sooner: String = r.getString(R.string.sooner)
    val mixing: String = r.getString(R.string.mixing)
    /** Whole minutes of the song played, under an e-ink seek bar. */
    fun minutesPlayed(minutes: Int): String = r.getString(R.string.seek_minutes_played, minutes)
    val newMix: String = r.getString(R.string.new_mix)
    val saveAsPlaylist: String = r.getString(R.string.save_as_playlist)
    val newSmartPlaylist: String = r.getString(R.string.new_smart_playlist)
    val readyMade: String = r.getString(R.string.ready_made)
    val smartPlaylist: String = r.getString(R.string.smart_playlist)
    val matchAll: String = r.getString(R.string.match_all)
    val matchAny: String = r.getString(R.string.match_any)
    val removeRule: String = r.getString(R.string.remove_rule)
    val addGroup: String = r.getString(R.string.add_group)
    val removeGroup: String = r.getString(R.string.remove_group)
    val unreadableSmart: String = r.getString(R.string.unreadable_smart)
    val addRule: String = r.getString(R.string.add_rule)
    val sortBy: String = r.getString(R.string.sort_by)
    fun sortByOrder(order: String): String = r.getString(R.string.sort_by_order, order)
    val rules: String = r.getString(R.string.smart_rules)
    val order: String = r.getString(R.string.smart_order)
    val descending: String = r.getString(R.string.descending)
    val limit: String = r.getString(R.string.limit)
    val noLimit: String = r.getString(R.string.no_limit)
    /** A smart rule's field, or a sort, as the core names it (`smart.rs`); one it adds later shows its name. */
    fun smartField(name: String): String = when (name) {
        "random" -> R.string.smart_random
        "title" -> R.string.smart_field_title
        "album" -> R.string.smart_field_album
        "artist" -> R.string.smart_field_artist
        "genre" -> R.string.smart_field_genre
        "suffix" -> R.string.smart_field_suffix
        "year" -> R.string.smart_field_year
        "duration" -> R.string.smart_field_duration
        "track" -> R.string.smart_field_track
        "discNumber" -> R.string.smart_field_disc_number
        "bitRate" -> R.string.smart_field_bit_rate
        "sampleRate" -> R.string.smart_field_sample_rate
        "bitDepth" -> R.string.smart_field_bit_depth
        "size" -> R.string.smart_field_size
        "userRating" -> R.string.smart_field_user_rating
        "playCount" -> R.string.smart_field_play_count
        "skipCount" -> R.string.smart_field_skip_count
        "serverPlayCount" -> R.string.smart_field_server_play_count
        "lastPlayed" -> R.string.smart_field_last_played
        "added" -> R.string.smart_field_added
        "starred" -> R.string.smart_field_starred
        "isDownloaded" -> R.string.smart_field_is_downloaded
        "excludedFromMixes" -> R.string.smart_field_excluded_from_mixes
        else -> null
    }?.let(r::getString) ?: name
    /** A rule's comparison; over and under read as after and before on a date. */
    fun smartOp(op: String, date: Boolean): String = when (op) {
        "is" -> R.string.smart_op_is
        "isNot" -> R.string.smart_op_is_not
        "contains" -> R.string.smart_op_contains
        "notContains" -> R.string.smart_op_not_contains
        "startsWith" -> R.string.smart_op_starts_with
        "endsWith" -> R.string.smart_op_ends_with
        "greater" -> if (date) R.string.smart_op_after else R.string.smart_op_greater
        "less" -> if (date) R.string.smart_op_before else R.string.smart_op_less
        "between" -> R.string.smart_op_between
        "withinDays" -> R.string.smart_op_within_days
        "notWithinDays" -> R.string.smart_op_not_within_days
        "isTrue" -> R.string.smart_op_is_true
        "isFalse" -> R.string.smart_op_is_false
        else -> null
    }?.let(r::getString) ?: op
    fun smartValue(kind: dev.nori.music.ffi.library.SmartValue): String = r.getString(
        when (kind) {
            dev.nori.music.ffi.library.SmartValue.ONE -> R.string.smart_value_one
            dev.nori.music.ffi.library.SmartValue.RANGE -> R.string.smart_value_range
            dev.nori.music.ffi.library.SmartValue.DAYS -> R.string.smart_value_days
        },
    )
    val listeningStats: String = r.getString(R.string.listening_stats)
    val clearHistory: String = r.getString(R.string.clear_history)
    val listening: String = r.getString(R.string.listening)
    val whenYouListen: String = r.getString(R.string.when_you_listen)
    val topArtists: String = r.getString(R.string.top_artists)
    val topAlbums: String = r.getString(R.string.top_albums)
    val topGenres: String = r.getString(R.string.top_genres)
    val downloaded: String = r.getString(R.string.downloaded)
    val downloadFailed: String = r.getString(R.string.download_failed)
    val stopAll: String = r.getString(R.string.stop_all)
    val downloading: String = r.getString(R.string.downloading)
    val waiting: String = r.getString(R.string.waiting)
    val failed: String = r.getString(R.string.failed)
    val retryAll: String = r.getString(R.string.retry_all)
    val finished: String = r.getString(R.string.finished)
    val stopDownload: String = r.getString(R.string.stop_download)
    val findingLyrics: String = r.getString(R.string.finding_lyrics)
    val analysing: String = r.getString(R.string.analysing)
    val detectingBeats: String = r.getString(R.string.detecting_beats)
    val nothingToAnalyse: String = r.getString(R.string.said_nothing_to_analyse)
    val equalizer: String = r.getString(R.string.equalizer)
    val addBand: String = r.getString(R.string.add_band)
    val eqFilterType: String = r.getString(R.string.eq_filter_type)
    val eqChannel: String = r.getString(R.string.eq_channel)
    val eqGraphic: String = r.getString(R.string.eq_graphic)
    val eqParametric: String = r.getString(R.string.eq_parametric)
    fun eqBandCount(n: Int): String = r.getString(R.string.eq_band_count, n)
    /**
     * How closely the graphic equalizer follows a headphone correction, by its largest difference; past
     * 1.5 dB it says what follows it more closely (more bands, or the parametric equalizer).
     */
    fun eqFollows(maxDb: Float, bands: Int): String {
        val db = Fmt.fixed(maxDb.toDouble(), 1)
        return when {
            maxDb <= 1.5f -> r.getString(R.string.eq_follows, db)
            bands < 31 -> r.getString(R.string.eq_follows_loose, db)
            else -> r.getString(R.string.eq_follows_loose_31, db)
        }
    }
    val pastePreset: String = r.getString(R.string.paste_preset)
    val customCurve: String = r.getString(R.string.eq_custom)
    val presets: String = r.getString(R.string.presets)
    val output: String = r.getString(R.string.output)
    val balance: String = r.getString(R.string.balance)
    val mono: String = r.getString(R.string.mono)
    val monoDetail: String = r.getString(R.string.mono_detail)
    val limiter: String = r.getString(R.string.limiter)
    val limiterDetail: String = r.getString(R.string.limiter_detail)
    val profiles: String = r.getString(R.string.profiles)
    val saveTheseSettings: String = r.getString(R.string.save_these_settings)
    val saveAsProfile: String = r.getString(R.string.save_as_profile)
    val noSavedProfiles: String = r.getString(R.string.no_saved_profiles)
    val replace: String = r.getString(R.string.replace)
    fun replaceQuestion(name: String): String = r.getString(R.string.replace_question, name.isolatedName())
    /** Deleting a profile some devices are chosen for: which, and what they get instead. */
    fun profileDeleteDevices(devices: List<String>): String = r.getString(R.string.profile_delete_devices, devices.joinToString(", "))
    val soundProfileNotSaved: String = r.getString(R.string.sound_profile_not_saved)
    val eqResetGraphic: String = r.getString(R.string.eq_reset_graphic)
    val eqResetGraphicDetail: String = r.getString(R.string.eq_reset_graphic_detail)
    val eqResetParametric: String = r.getString(R.string.eq_reset_parametric)
    val eqResetParametricDetail: String = r.getString(R.string.eq_reset_parametric_detail)
    val importPreset: String = r.getString(R.string.import_preset)
    val importPresetHint: String = r.getString(R.string.import_preset_hint)
    val importPresetExample: String = r.getString(R.string.import_preset_example)
    val noFiltersFound: String = r.getString(R.string.no_filters_found)
    val frequency: String = r.getString(R.string.frequency)
    val gain: String = r.getString(R.string.gain)
    val eqTapToAdd: String = r.getString(R.string.eq_tap_to_add)
    val eqTapABand: String = r.getString(R.string.eq_tap_a_band)
    val eqTapGraphic: String = r.getString(R.string.eq_tap_graphic)
    val eqLower: String = r.getString(R.string.eq_lower)
    val eqRaise: String = r.getString(R.string.eq_raise)
    val removeBand: String = r.getString(R.string.remove_band)
    val headphonePresets: String = r.getString(R.string.headphone_presets)
    val downloadTheList: String = r.getString(R.string.download_the_list)
    val refreshList: String = r.getString(R.string.refresh_list)
    val autoeqNoCurve: String = r.getString(R.string.autoeq_no_curve)
    val autoeqCredit: String = r.getString(R.string.autoeq_credit)
    val autoeqCreditGraphic: String = r.getString(R.string.autoeq_credit_graphic)
    val devices: String = r.getString(R.string.devices)
    val playingOn: String = r.getString(R.string.devices_title)
    val otherDevices: String = r.getString(R.string.other_devices)
    val bluetoothNames: String = r.getString(R.string.devices_bluetooth_names)
    val devicesNote: String = r.getString(R.string.devices_note)
    val flat: String = r.getString(R.string.flat)
    val flatDetail: String = r.getString(R.string.flat_detail)
    val noProcessing: String = r.getString(R.string.no_processing)
    val noProcessingDetail: String = r.getString(R.string.no_processing_detail)
    val leaveAsIs: String = r.getString(R.string.leave_as_is)
    val leaveAsIsDetail: String = r.getString(R.string.leave_as_is_detail)
    val savedProfile: String = r.getString(R.string.saved_profile)
    val autoeqCurves: String = r.getString(R.string.autoeq_curves)
    val forgetDevice: String = r.getString(R.string.forget_device)
    val searchSettings: String = r.getString(R.string.search_settings)
    val performance: String = r.getString(R.string.performance)
    val performanceDetail: String = r.getString(R.string.performance_detail)
    val serverHint: String = r.getString(R.string.server_hint)
    val serverUrl: String = r.getString(R.string.server_url)
    /** A word by its resource id. */
    fun word(id: Int): String = r.getString(id)
    val account: String get() = r.getString(R.string.account)
    fun signedInAs(name: String): String = r.getString(R.string.signed_in_as, name.isolatedName())
    val signOut: String get() = r.getString(R.string.sign_out)
    val signedIn: String get() = r.getString(R.string.signed_in)
    /** What a group of those an account may act as is called. */
    fun identities(kind: dev.nori.music.ffi.IdentityKind): String = when (kind) {
        dev.nori.music.ffi.IdentityKind.CHANNEL -> r.getString(R.string.identity_channel)
    }
    /** A profile whose server refuses its login. */
    val signedOut: String get() = r.getString(R.string.signed_out)
    fun signInTo(name: String): String = r.getString(R.string.provider_offer_title, name.isolatedName())
    fun signedYouOut(name: String): String = r.getString(R.string.provider_signed_out_again, name.isolatedName())
    val signInAction: String get() = r.getString(R.string.sign_in_action)
    val signingIn: String get() = r.getString(R.string.signing_in)
    val tryAgain: String get() = r.getString(R.string.try_again)
    val notNow: String get() = r.getString(R.string.not_now)
    /** [kind]'s words ([providerWords]). */
    fun provider(kind: ServerKind, pluginName: String? = null, pluginAbout: String? = null) = providerWords(r, kind, pluginName, pluginAbout)
    /** Why a sign-in page's session did not sign in: it always holds a session, so only the provider's refusal or the network is left. */
    fun signInPage(w: AccountWords, result: dev.nori.music.ffi.SignInResult): String =
        if (result is dev.nori.music.ffi.SignInResult.Unreachable) w.unreachable else w.pageRefused
    /** Why a code did not sign in: it was not allowed, or the provider couldn't be reached. */
    fun signInCode(w: AccountWords, result: dev.nori.music.ffi.SignInResult): String =
        if (result is dev.nori.music.ffi.SignInResult.Unreachable) w.unreachable else w.code.refused
    /** How a sign-in went. */
    fun signIn(w: AccountWords, result: dev.nori.music.ffi.SignInResult): String = when (result) {
        is dev.nori.music.ffi.SignInResult.SignedIn -> signedInAs(result.name)
        dev.nori.music.ffi.SignInResult.NoSession -> w.noSession
        dev.nori.music.ffi.SignInResult.Refused -> w.refused
        is dev.nori.music.ffi.SignInResult.Unreachable -> w.unreachable
    }
    val plugins: String get() = r.getString(R.string.plugins)
    val pluginsSummary: String get() = r.getString(R.string.plugins_summary)
    val pluginsEmpty: String get() = r.getString(R.string.plugins_empty)
    val pluginsInstalled: String get() = r.getString(R.string.plugins_installed_list)
    fun pluginCategory(c: dev.nori.music.ffi.plugins.Category): String = r.getString(when (c) {
        dev.nori.music.ffi.plugins.Category.SERVICE -> R.string.plugins_category_service
        dev.nori.music.ffi.plugins.Category.DEVICE -> R.string.plugins_category_device
        dev.nori.music.ffi.plugins.Category.PLAYBACK -> R.string.plugins_category_playback
        dev.nori.music.ffi.plugins.Category.OTHER -> R.string.plugins_category_other
    })
    val pluginsInstallFile: String get() = r.getString(R.string.plugins_install_file)
    fun pluginVersion(v: String): String = r.getString(R.string.plugins_version, v)
    val pluginMoveUp: String get() = r.getString(R.string.plugins_move_up)
    val pluginMoveDown: String get() = r.getString(R.string.plugins_move_down)
    val pluginOn: String get() = r.getString(R.string.plugins_on)
    val pluginRestart: String get() = r.getString(R.string.plugins_restart)
    /** Why an installed plugin can't run, in place of its card's line. */
    fun pluginStopped(stopped: dev.nori.music.ffi.plugins.Stopped): String = r.getString(when (stopped) {
        dev.nori.music.ffi.plugins.Stopped.CRASHED -> R.string.plugins_stopped_crashed
        dev.nori.music.ffi.plugins.Stopped.THIS_START -> R.string.plugins_stopped_this_start
        dev.nori.music.ffi.plugins.Stopped.INCOMPATIBLE -> R.string.plugins_refused_api
    })
    /** What a plugin is, from the extension points it fills and whether it overrides nori's values. */
    fun pluginKinds(points: List<String>, overrides: Boolean): String = (points.mapNotNull { p ->
        when (p) {
            "provider" -> R.string.plugins_kind_provider
            "sound-stage" -> R.string.plugins_kind_sound
            "lyrics" -> R.string.plugins_kind_lyrics
            "automix" -> R.string.plugins_kind_automix
            "scrobbler" -> R.string.plugins_kind_scrobbler
            "device-control" -> R.string.plugins_kind_devices
            "slots" -> R.string.plugins_kind_slots
            "deciders" -> R.string.plugins_kind_deciders
            "preparation" -> R.string.plugins_kind_preparation
            "notification" -> R.string.plugins_kind_notification
            else -> null
        }
    } + listOfNotNull(R.string.plugins_kind_overrides.takeIf { overrides })).joinToString(" · ") { r.getString(it) }
    /** What a plugin may do, one line each: what it reaches, whether it plays music or changes the sound, the values it changes. */
    fun pluginMay(c: dev.nori.music.ffi.plugins.PluginCard): List<String> = listOfNotNull(
        c.net.takeIf { it.isNotEmpty() }?.let { r.getString(R.string.plugins_may_reach, it.joinToString(", ")) },
        r.getString(R.string.plugins_may_reach_lan).takeIf { c.lan },
        r.getString(R.string.plugins_may_reach_server).takeIf { c.server },
        when (c.anyHost) {
            true -> r.getString(R.string.plugins_may_reach_any)
            false -> r.getString(R.string.plugins_asks_reach_any)
            null -> null
        },
        r.getString(R.string.plugins_may_pipes).takeIf { c.pipes.isNotEmpty() },
        r.getString(R.string.plugins_may_bluetooth).takeIf { c.bluetooth },
        r.getString(R.string.plugins_may_usb).takeIf { c.usb },
        r.getString(R.string.plugins_may_play).takeIf { "provider" in c.points },
        r.getString(R.string.plugins_may_sound).takeIf { "sound-stage" in c.points },
        c.overrides.takeIf { it.isNotEmpty() }?.let { r.getString(R.string.plugins_may_change, it.joinToString(", ")) },
    ) + c.permissions.map { p ->
        r.getString(when (p) {
            dev.nori.music.ffi.plugins.Permission.PLAYBACK_READ -> R.string.plugins_may_read_playing
            dev.nori.music.ffi.plugins.Permission.PLAYBACK_CONTROL -> R.string.plugins_may_control
            dev.nori.music.ffi.plugins.Permission.LIBRARY_READ -> R.string.plugins_may_read_library
            dev.nori.music.ffi.plugins.Permission.LIBRARY_WRITE -> R.string.plugins_may_write_library
            dev.nori.music.ffi.plugins.Permission.SUBSONIC -> R.string.plugins_may_subsonic
            dev.nori.music.ffi.plugins.Permission.SCHEDULE -> R.string.plugins_may_schedule
        })
    } + listOfNotNull(
        r.getString(R.string.plugins_may_lyric_wakes).takeIf { dev.nori.music.ffi.plugins.Hook.LYRIC_LINE in c.hooks },
        r.getString(R.string.plugins_may_start_at_boot).takeIf { dev.nori.music.ffi.plugins.WakeEvent.BOOT in c.wakes },
        r.getString(R.string.plugins_may_start_on_bluetooth).takeIf { dev.nori.music.ffi.plugins.WakeEvent.BLUETOOTH_CONNECTED in c.wakes },
        c.commands.takeIf { it.isNotEmpty() }?.let { r.getString(R.string.plugins_may_commands, it.joinToString(", ")) },
        c.cacheBytes.takeIf { it > 0uL }?.let { r.getString(R.string.plugins_may_cache, size(it)) },
        c.assetBytes.takeIf { it > 0uL }?.let { r.getString(R.string.plugins_may_download, size(it)) },
    )

    private fun size(bytes: ULong): String = dev.nori.music.text.Fmt.bytes(bytes.toLong())

    /** An asset's line on its plugin's page. */
    fun pluginAsset(a: dev.nori.music.ffi.plugins.AssetLine): String = when (val st = a.state) {
        is dev.nori.music.ffi.plugins.AssetState.Missing -> r.getString(R.string.plugins_asset_missing, a.name.isolatedName(), size(a.size))
        is dev.nori.music.ffi.plugins.AssetState.WaitingForWifi -> r.getString(R.string.plugins_asset_waiting, a.name.isolatedName())
        is dev.nori.music.ffi.plugins.AssetState.Fetching -> r.getString(R.string.plugins_asset_fetching, a.name.isolatedName(), if (st.total > 0uL) (st.done * 100uL / st.total).toInt() else 0)
        is dev.nori.music.ffi.plugins.AssetState.Ready -> r.getString(R.string.plugins_asset_ready, a.name.isolatedName())
        is dev.nori.music.ffi.plugins.AssetState.Failed -> r.getString(R.string.plugins_asset_failed, a.name.isolatedName())
    }
    val pluginAssetsOnMobile: String get() = r.getString(R.string.plugins_assets_on_mobile)
    val pluginsGet: String get() = r.getString(R.string.plugins_get)
    val pluginsSearch: String get() = r.getString(R.string.plugins_search)
    val pluginsAll: String get() = r.getString(R.string.plugins_all)
    val pluginsNoneFound: String get() = r.getString(R.string.plugins_none_found)
    val pluginsUpdates: String get() = r.getString(R.string.plugins_updates)
    val pluginAbout: String get() = r.getString(R.string.plugins_about)
    fun pluginUpdateTo(version: String): String = r.getString(R.string.plugins_update_to, version)
    fun pluginUpdateLine(from: String, to: String): String = r.getString(R.string.plugins_update_line, from, to)
    fun pluginRepoCount(n: Int): String = r.getQuantityString(R.plurals.plugins_repo_count, n, n)
    val pluginsAsking: String get() = r.getString(R.string.plugins_asking)
    fun pluginOfferLine(version: String, repo: String): String = r.getString(R.string.plugins_offer_line, version, repo.isolatedName())
    val pluginInstalling: String get() = r.getString(R.string.plugins_installing)
    val pluginDownloadTitle: String get() = r.getString(R.string.plugins_download_title)
    val pluginDownloadWarning: String get() = r.getString(R.string.plugins_download_warning)
    val restorePlugins: String get() = r.getString(R.string.settings_restore_plugins)
    val pluginInstall: String get() = r.getString(R.string.plugins_install)
    fun allowAnyHostTitle(name: String): String = r.getString(R.string.plugins_any_host_title, name.isolatedName())
    val anyHostReach: String get() = r.getString(R.string.plugins_any_host_text)
    val allowAnyHost: String get() = r.getString(R.string.plugins_allow_any_host)
    val allow: String get() = r.getString(R.string.update_allow)
    val pluginUpdate: String get() = r.getString(R.string.plugins_update)
    val pluginUpToDate: String get() = r.getString(R.string.plugins_up_to_date)
    val pluginRepos: String get() = r.getString(R.string.plugins_repos)
    val pluginRepoOfficial: String get() = r.getString(R.string.plugins_repo_official)
    val pluginRepoUnreachable: String get() = r.getString(R.string.plugins_repo_unreachable)
    val pluginRepoNotFound: String get() = r.getString(R.string.plugins_repo_not_found)
    val pluginRepoNotARepo: String get() = r.getString(R.string.plugins_repo_not_a_repo)
    val pluginRepoHint: String get() = r.getString(R.string.plugins_repo_hint)
    val pluginRepoLooking: String get() = r.getString(R.string.plugins_repo_looking)
    val pluginAddRepo: String get() = r.getString(R.string.plugins_add_repo)
    val pluginRepoUrl: String get() = r.getString(R.string.plugins_repo_url)
    val pluginRepoWarning: String get() = r.getString(R.string.plugins_repo_warning)
    val pluginMayTitle: String get() = r.getString(R.string.plugins_may)
    val notSet: String get() = r.getString(R.string.plugins_not_set)
    fun pluginRemoveTitle(name: String): String = r.getString(R.string.plugins_remove_title, name.isolatedName())
    val pluginRemoveText: String get() = r.getString(R.string.plugins_remove_text)
    fun pluginLevel(label: String, value: String): String = r.getString(R.string.plugins_level, label.isolatedName(), value.isolatedName())
    fun pluginUnit(value: String, unit: String): String = r.getString(R.string.plugins_unit, value, unit)
    fun pluginSection(plugin: String, section: String): String = r.getString(R.string.plugins_section, plugin.isolatedName(), section.isolatedName())
    fun pluginUpdated(name: String, to: String): String = r.getString(R.string.plugins_updated, name.isolatedName(), to)
    /** Plugins whose updates wait for the user, by [names]. */
    fun pluginsWaiting(names: List<String>): String = r.getString(R.string.plugins_waiting, names.joinToString(", "))
    val pluginVersions: String get() = r.getString(R.string.plugins_versions)
    val pluginKeepVersion: String get() = r.getString(R.string.plugins_keep_version)
    val pluginSource: String get() = r.getString(R.string.plugins_source)
    val pluginFromFile: String get() = r.getString(R.string.plugins_from_file)
    val pluginUnsigned: String get() = r.getString(R.string.plugins_unsigned)
    val providerChoose: String get() = r.getString(R.string.provider_choose)
    val welcomeWhere: String get() = r.getString(R.string.welcome_where)
    val welcomeLibrary: String get() = r.getString(R.string.welcome_library)
    val welcomeNavidrome: String get() = r.getString(R.string.welcome_navidrome)
    val welcomeNavidromeAbout: String get() = r.getString(R.string.welcome_navidrome_about)
    val welcomeYouTube: String get() = r.getString(R.string.welcome_youtube)
    val welcomeSoundCloud: String get() = r.getString(R.string.welcome_soundcloud)
    val welcomeMore: String get() = r.getString(R.string.welcome_more)
    val welcomeChecking: String get() = r.getString(R.string.welcome_checking)
    val restoreBackup: String get() = r.getString(R.string.settings_restore)
    val setupSkip: String get() = r.getString(R.string.setup_skip)
    val setupBack: String get() = r.getString(R.string.setup_back)
    val welcomeSignIn: String get() = r.getString(R.string.welcome_sign_in)
    val welcomeConnect: String get() = r.getString(R.string.welcome_connect)
    /** The plugins picked on the welcome that would not install, by name. */
    fun welcomeRefused(names: List<String>): String = r.getString(R.string.welcome_refused, names.joinToString(", "))
    val setupStart: String get() = r.getString(R.string.setup_start)
    val setupContinue: String get() = r.getString(R.string.setup_continue)
    val appearance: String get() = r.getString(R.string.settings_mode)
    /** A first-run question's title. */
    fun setupStep(step: dev.nori.music.ffi.settings.SetupStep): String = r.getString(
        when (step) {
            dev.nori.music.ffi.settings.SetupStep.LISTENING -> R.string.setup_listening
            dev.nori.music.ffi.settings.SetupStep.DATA -> R.string.setup_data
            dev.nori.music.ffi.settings.SetupStep.ONLINE -> R.string.setup_online
            dev.nori.music.ffi.settings.SetupStep.LOOK -> R.string.setup_look
            dev.nori.music.ffi.settings.SetupStep.PAIR -> R.string.sync_pair
        },
    )
    /** A first-run answer's name and the line under it. */
    fun setupAnswer(answer: dev.nori.music.ffi.settings.SetupAnswer): Pair<String, String> = when (answer) {
        dev.nori.music.ffi.settings.SetupAnswer.NO_MIXING -> r.getString(R.string.setup_no_mixing) to r.getString(R.string.setup_no_mixing_detail)
        dev.nori.music.ffi.settings.SetupAnswer.AUTO_MIX -> r.getString(R.string.setup_automix) to r.getString(R.string.setup_automix_detail)
        dev.nori.music.ffi.settings.SetupAnswer.ORIGINAL -> r.getString(R.string.setup_original) to r.getString(R.string.setup_original_detail)
        dev.nori.music.ffi.settings.SetupAnswer.HIGH -> r.getString(R.string.setup_high) to r.getString(R.string.setup_high_detail)
        dev.nori.music.ffi.settings.SetupAnswer.SAVE_DATA -> r.getString(R.string.setup_save) to r.getString(R.string.setup_save_detail)
    }
    /** Why a profile of plugin [name]'s kind doesn't open ([wait]). */
    fun profileWaits(name: String, wait: dev.nori.music.ffi.ProfileWait): String = r.getString(
        when (wait) {
            dev.nori.music.ffi.ProfileWait.INSTALL -> R.string.profile_waits_install
            dev.nori.music.ffi.ProfileWait.UPDATE -> R.string.profile_waits_update
            dev.nori.music.ffi.ProfileWait.UPDATE_BY_USER -> R.string.profile_waits_update_by_user
            dev.nori.music.ffi.ProfileWait.TURN_ON -> R.string.profile_waits_turn_on
            dev.nori.music.ffi.ProfileWait.PLUGINS_ON -> R.string.profile_waits_plugins_on
            dev.nori.music.ffi.ProfileWait.NO_PLUGINS -> R.string.profile_waits_no_plugins
        },
        name,
    )
    /** The button that opens it; none where nothing here can. */
    /** A waiting profile's line in a list: that it can't be used, and why in a few words. */
    fun profileUnavailable(wait: dev.nori.music.ffi.ProfileWait): String = r.getString(
        when (wait) {
            dev.nori.music.ffi.ProfileWait.INSTALL -> R.string.profile_unavailable_install
            dev.nori.music.ffi.ProfileWait.UPDATE -> R.string.profile_unavailable_update
            dev.nori.music.ffi.ProfileWait.UPDATE_BY_USER -> R.string.profile_unavailable_update_by_user
            dev.nori.music.ffi.ProfileWait.TURN_ON -> R.string.profile_unavailable_turn_on
            dev.nori.music.ffi.ProfileWait.PLUGINS_ON -> R.string.profile_unavailable_plugins_on
            dev.nori.music.ffi.ProfileWait.NO_PLUGINS -> R.string.profile_unavailable_no_plugins
        },
    )

    fun profileWaitAction(name: String, wait: dev.nori.music.ffi.ProfileWait): String? = when (wait) {
        dev.nori.music.ffi.ProfileWait.INSTALL -> r.getString(R.string.profile_wait_install, name.isolatedName())
        dev.nori.music.ffi.ProfileWait.TURN_ON -> r.getString(R.string.profile_wait_turn_on, name.isolatedName())
        dev.nori.music.ffi.ProfileWait.PLUGINS_ON -> r.getString(R.string.profile_wait_plugins_on)
        dev.nori.music.ffi.ProfileWait.UPDATE_BY_USER -> r.getString(R.string.profile_wait_update, name.isolatedName())
        dev.nori.music.ffi.ProfileWait.UPDATE, dev.nori.music.ffi.ProfileWait.NO_PLUGINS -> null
    }
    val addProfile: String get() = r.getString(R.string.settings_add_server)
    val guest: String get() = r.getString(R.string.jam_role_guest)
    val jamWaitingToJoin: String get() = r.getString(R.string.jam_note_waiting)
    val nothingHere: String get() = r.getString(R.string.nothing_here)
    val waitingForFiles: String get() = r.getString(R.string.profile_waiting_for_files)
    val pairedDevices: String get() = r.getString(R.string.settings_your_devices)
    val libraryElsewhere: String get() = r.getString(R.string.profile_kind_local_elsewhere)
    val profileIcon: String get() = r.getString(R.string.profile_icon)
    /** What [icon] is called on the picker: the letter (the [picture] in its place), the provider's ([provider]), or the face. */
    fun profileIconName(icon: dev.nori.music.ffi.settings.ProfileIcon, provider: String, picture: Boolean): String = when (icon) {
        dev.nori.music.ffi.settings.ProfileIcon.LETTER -> r.getString(if (picture) R.string.profile_icon_picture else R.string.profile_icon_letter)
        dev.nori.music.ffi.settings.ProfileIcon.PROVIDER -> provider
        dev.nori.music.ffi.settings.ProfileIcon.SING -> r.getString(R.string.profile_icon_sing)
        dev.nori.music.ffi.settings.ProfileIcon.SURPRISE -> r.getString(R.string.profile_icon_surprise)
        dev.nori.music.ffi.settings.ProfileIcon.TALKING -> r.getString(R.string.profile_icon_talking)
        dev.nori.music.ffi.settings.ProfileIcon.LOOK_UP -> r.getString(R.string.profile_icon_look_up)
        dev.nori.music.ffi.settings.ProfileIcon.SATISFIED -> r.getString(R.string.profile_icon_satisfied)
        dev.nori.music.ffi.settings.ProfileIcon.THINK -> r.getString(R.string.profile_icon_think)
        dev.nori.music.ffi.settings.ProfileIcon.PICTURE -> r.getString(R.string.profile_icon_own)
    }
    val choosePicture: String get() = r.getString(R.string.choose_picture)
    val removePicture: String get() = r.getString(R.string.remove_picture)
    /** Why a picture picked for a profile's circle wasn't taken. */
    fun pictureError(e: dev.nori.music.ffi.covers.PictureException): String = r.getString(
        when (e) {
            is dev.nori.music.ffi.covers.PictureException.TooLarge -> R.string.picture_too_large
            is dev.nori.music.ffi.covers.PictureException.Unreadable -> R.string.picture_unreadable
            is dev.nori.music.ffi.covers.PictureException.NotKept -> R.string.picture_not_kept
        },
    )
    val manageProfiles: String get() = r.getString(R.string.manage_profiles)
    val inUse: String get() = r.getString(R.string.profile_in_use)
    fun removeProfileTitle(name: String): String = r.getString(R.string.remove_profile_title, name.isolatedName())
    val removeProfileText: String get() = r.getString(R.string.remove_profile_text)
    /** What removing a group takes with it, and that its profiles stay. */
    val removeGroupText: String get() = r.getString(R.string.remove_group_text)
    val profilesUnsaved: String get() = r.getString(R.string.profiles_unsaved)
    val providerGuest: String get() = r.getString(R.string.provider_guest)
    val providerJellyfinAbout: String get() = r.getString(R.string.provider_jellyfin_about)
    val providerSubsonicAbout: String get() = r.getString(R.string.provider_subsonic_about)
    val providerLocalAbout: String get() = r.getString(R.string.provider_local_about)
    val pluginsEvery: String get() = r.getString(R.string.plugins_every)
    /** Why plugins are off at this start: [names] of those nori stopped in, or none for a start that didn't finish. */
    fun pluginsSafe(safe: dev.nori.music.ffi.plugins.SafeStart, names: List<String>): String = when (safe) {
        is dev.nori.music.ffi.plugins.SafeStart.Crashed -> r.getString(R.string.plugins_safe_crashed, names.joinToString(", "))
        dev.nori.music.ffi.plugins.SafeStart.AllOff -> r.getString(R.string.plugins_safe_all_off)
    }
    val user: String = r.getString(R.string.user)
    val password: String = r.getString(R.string.password)
    val connecting: String = r.getString(R.string.connecting)
    /** Why a profile was not added: the form's gap, or the refusal as worded when it came. */
    fun addFailure(f: dev.nori.music.ffi.AddFailure): String = when (f) {
        dev.nori.music.ffi.AddFailure.Missing -> r.getString(R.string.login_missing)
        is dev.nori.music.ffi.AddFailure.Refused -> f.said
    }
    val connect: String = r.getString(R.string.connect)
    val advanced: String = r.getString(R.string.advanced)
    val nameOptional: String = r.getString(R.string.name_optional)
    val secondAddress: String = r.getString(R.string.second_address)
    val secondAddressHint: String = r.getString(R.string.second_address_hint)
    val apiKey: String = r.getString(R.string.api_key)
    val apiKeyHint: String = r.getString(R.string.api_key_hint)
    val serverUrlExample: String = r.getString(R.string.server_url_example)
    val headersExample: String = r.getString(R.string.headers_example)
    /** What a part of a profile's form is called. */
    fun formGroup(g: dev.nori.music.ffi.FieldGroup): String = r.getString(
        when (g) {
            dev.nori.music.ffi.FieldGroup.PROFILE -> R.string.form_profile
            dev.nori.music.ffi.FieldGroup.SERVER -> R.string.form_server
            dev.nori.music.ffi.FieldGroup.ACCOUNT -> R.string.form_account
            dev.nori.music.ffi.FieldGroup.SECURITY -> R.string.form_security
            dev.nori.music.ffi.FieldGroup.NETWORK -> R.string.form_network
        },
    )
    val extraHeaders: String = r.getString(R.string.extra_headers)
    val extraHeadersHint: String = r.getString(R.string.extra_headers_hint)
    val legacyAuth: String = r.getString(R.string.legacy_auth)
    val legacyAuthHint: String = r.getString(R.string.legacy_auth_hint)
    val selfSigned: String = r.getString(R.string.self_signed)
    val selfSignedHint: String = r.getString(R.string.self_signed_hint)
    val wifiOnly: String = r.getString(R.string.wifi_only)
    val wifiOnlyHint: String = r.getString(R.string.wifi_only_hint)
    val proxy: String = r.getString(R.string.proxy)
    val proxyNone: String = r.getString(R.string.proxy_none)
    val proxyAddress: String = r.getString(R.string.proxy_address)
    val proxyHint: String = r.getString(R.string.proxy_hint)
    val proxyRemove: String = r.getString(R.string.proxy_remove)
    /** Why the proxy's fields are not a proxy. */
    fun proxyError(e: dev.nori.music.ffi.settings.ProxyException): String = r.getString(
        when (e) {
            is dev.nori.music.ffi.settings.ProxyException.NotSocks5 -> R.string.proxy_not_socks5
            is dev.nori.music.ffi.settings.ProxyException.Host -> R.string.proxy_host
            is dev.nori.music.ffi.settings.ProxyException.Port -> R.string.proxy_port
            is dev.nori.music.ffi.settings.ProxyException.Login -> R.string.proxy_login
        },
    )
    val clientCert: String = r.getString(R.string.client_cert)
    val clientCertImported: String = r.getString(R.string.client_cert_imported)
    val clientCertPassword: String = r.getString(R.string.client_cert_password)
    val importClientCert: String = r.getString(R.string.import_client_cert)
    val replaceClientCert: String = r.getString(R.string.replace_client_cert)
    /** Why a client certificate was not taken. */
    fun certError(e: dev.nori.music.ffi.cert.CertException): String = r.getString(
        when (e) {
            is dev.nori.music.ffi.cert.CertException.WriteFile -> R.string.cert_write_file
            is dev.nori.music.ffi.cert.CertException.ReadFile -> R.string.cert_file
            is dev.nori.music.ffi.cert.CertException.ReadIdentity -> R.string.cert_read_identity
            is dev.nori.music.ffi.cert.CertException.Password -> R.string.cert_password
            is dev.nori.music.ffi.cert.CertException.NotPkcs12 -> R.string.cert_not_pkcs12
            is dev.nori.music.ffi.cert.CertException.Unsupported -> R.string.cert_unsupported
        },
    )
    fun backup(b: BackupUi, restore: Boolean): String? = when (b) {
        BackupUi.Idle -> null
        is BackupUi.Working -> if (b.restore == restore) r.getString(R.string.settings_backup_working) else null
        BackupUi.Saved -> if (!restore) r.getString(R.string.settings_backup_saved) else null
        is BackupUi.Restored -> if (restore) {
            val summary = when (b.result.warning) {
                RestoreWarning.FAVORITES -> R.string.settings_backup_favorites_warning
                null -> R.string.settings_backup_restored
            }
            val plugins = b.result.plugins.mapNotNull { p ->
                when (val outcome = p.outcome) {
                    PluginReturn.AsKept -> null
                    is PluginReturn.Other -> r.getString(R.string.settings_backup_plugin_other, p.id, outcome.version)
                    PluginReturn.FromFile -> r.getString(R.string.settings_backup_plugin_file, p.id)
                    is PluginReturn.Unavailable -> r.getString(R.string.settings_backup_plugin_unavailable, p.id, outcome.reason)
                }
            }
            val pairing = if (b.result.pairingNotRestored) listOf(r.getString(R.string.settings_backup_not_paired)) else emptyList()
            (listOf(r.getString(summary)) + plugins + pairing).joinToString(" ")
        } else null
        is BackupUi.Failed -> if (b.restore == restore) r.getString(
            when (b.error) {
                is BackupException.NoPassword -> R.string.settings_backup_no_password
                is BackupException.WrongPassword -> R.string.settings_backup_wrong_password
                is BackupException.NotABackup -> R.string.settings_backup_not_backup
                is BackupException.Newer -> R.string.settings_backup_newer
                is BackupException.Damaged -> R.string.settings_backup_damaged
                is BackupException.Database -> if (restore) R.string.settings_backup_database_write else R.string.settings_backup_database_read
                null -> if (restore) R.string.settings_backup_file_read else R.string.settings_backup_file_write
            },
        ) else null
    }

    fun menuFailure(e: Throwable): String = r.getString(
        when (e) {
            is MenuException.Unavailable -> R.string.plugin_menu_unavailable
            else -> R.string.plugin_menu_failed
        },
    )

    val scrobbling: String = r.getString(R.string.scrobbling)
    val newGroup: String = r.getString(R.string.new_group)
    val newGroupAbout: String = r.getString(R.string.new_group_about)
    val newGroupHow: String = r.getString(R.string.new_group_how)
    val groupNameExample: String = r.getString(R.string.group_name_example)
    val createGroup: String = r.getString(R.string.create_group)
    val moveToGroup: String = r.getString(R.string.move_to_group)
    val noGroup: String = r.getString(R.string.no_group)
    val showProfiles: String = r.getString(R.string.show_profiles)
    val hideProfiles: String = r.getString(R.string.hide_profiles)
    val groupEmpty: String = r.getString(R.string.group_empty)
    val scrobblingHint: String = r.getString(R.string.scrobbling_hint)
    fun scrobbler(k: dev.nori.music.ffi.settings.ScrobblerKind): String = r.getString(
        when (k) {
            dev.nori.music.ffi.settings.ScrobblerKind.LISTEN_BRAINZ -> R.string.listenbrainz
            dev.nori.music.ffi.settings.ScrobblerKind.LIBRE_FM -> R.string.librefm
            dev.nori.music.ffi.settings.ScrobblerKind.LAST_FM -> R.string.lastfm
        },
    )
    fun addScrobbler(k: dev.nori.music.ffi.settings.ScrobblerKind): String = r.getString(
        when (k) {
            dev.nori.music.ffi.settings.ScrobblerKind.LISTEN_BRAINZ -> R.string.add_listenbrainz
            dev.nori.music.ffi.settings.ScrobblerKind.LIBRE_FM -> R.string.add_librefm
            dev.nori.music.ffi.settings.ScrobblerKind.LAST_FM -> R.string.add_lastfm
        },
    )
    fun scrobblerField(f: dev.nori.music.ffi.ScrobblerField): String = r.getString(
        when (f) {
            dev.nori.music.ffi.ScrobblerField.TOKEN -> R.string.listenbrainz_token
            dev.nori.music.ffi.ScrobblerField.API_KEY -> R.string.lastfm_api_key
            dev.nori.music.ffi.ScrobblerField.SECRET -> R.string.lastfm_secret
            dev.nori.music.ffi.ScrobblerField.USER -> R.string.user
            dev.nori.music.ffi.ScrobblerField.PASSWORD -> R.string.password
            dev.nori.music.ffi.ScrobblerField.ADDRESS -> R.string.scrobbler_address
        },
    )
    val addScrobblerAccount: String = r.getString(R.string.add_scrobbler_account)
    val scrobblerBuiltIn: String = r.getString(R.string.scrobbler_built_in)
    val showSources: String = r.getString(R.string.show_sources)
    val playbackOnly: String = r.getString(R.string.playback_only)
    val showInLibrary: String get() = r.getString(R.string.group_show_in_library)
    val useForPlayback: String get() = r.getString(R.string.group_use_for_playback)
    val moveOutOfGroup: String get() = r.getString(R.string.group_move_out)
    val addProfiles: String get() = r.getString(R.string.group_add_profiles)
    val groupNoLibrary: String get() = r.getString(R.string.group_no_library)
    /** Which library the new playback provider should play for. */
    fun pairTitle(name: String): String = r.getString(R.string.pair_title, name.isolatedName())
    val pairNoLibrary: String get() = r.getString(R.string.pair_no_library)
    val pairOpen: String get() = r.getString(R.string.pair_open)
    val sourceBadgesDetail: String = r.getString(R.string.source_badges_detail)
    val editPicture: String = r.getString(R.string.edit_picture)
    val addScrobblerTitle: String = r.getString(R.string.add_scrobbler_title)
    /** What a [k] account costs, where it does. */
    fun scrobblerCost(k: dev.nori.music.ffi.settings.ScrobblerKind): String? =
        if (k == dev.nori.music.ffi.settings.ScrobblerKind.LAST_FM) r.getString(R.string.lastfm_cost) else null
    /** The link to where a [k] account's form finds what it asks. */
    fun scrobblerHelp(k: dev.nori.music.ffi.settings.ScrobblerKind): String =
        r.getString(if (k == dev.nori.music.ffi.settings.ScrobblerKind.LAST_FM) R.string.lastfm_help else R.string.listenbrainz_help)
    fun scrobblerContinue(k: dev.nori.music.ffi.settings.ScrobblerKind): String = r.getString(R.string.scrobbler_continue, scrobbler(k))
    fun scrobblerAllow(k: dev.nori.music.ffi.settings.ScrobblerKind): String = r.getString(R.string.scrobbler_allow, scrobbler(k))
    /** What a field of a [k] account says under it, if anything. */
    fun scrobblerFieldHint(k: dev.nori.music.ffi.settings.ScrobblerKind, f: dev.nori.music.ffi.ScrobblerField): String? = when (f) {
        dev.nori.music.ffi.ScrobblerField.PASSWORD -> R.string.scrobbler_password_hint
        dev.nori.music.ffi.ScrobblerField.ADDRESS -> when (k) {
            dev.nori.music.ffi.settings.ScrobblerKind.LISTEN_BRAINZ -> R.string.listenbrainz_address_hint
            dev.nori.music.ffi.settings.ScrobblerKind.LIBRE_FM -> R.string.librefm_address_hint
            dev.nori.music.ffi.settings.ScrobblerKind.LAST_FM -> null
        }
        else -> null
    }?.let(r::getString)
    val underTheHood: String = r.getString(R.string.under_the_hood)
    val playback: String = r.getString(R.string.playback)
    val libraryAndSearch: String = r.getString(R.string.library_and_search)
    val automix: String = r.getString(R.string.automix)
    val interfaceTitle: String = r.getString(R.string.interface_title)
    val openSource: String = r.getString(R.string.open_source)
    val freeSoftware: String = r.getString(R.string.free_software)
    val licenceLine: String = r.getString(R.string.licence_line)
    val licences: String = r.getString(R.string.licences)
    val licencesDetail: String = r.getString(R.string.licences_detail)
    val rustCore: String = r.getString(R.string.rust_core)
    val fontsAndData: String = r.getString(R.string.fonts_and_data)
    val noLicenceText: String = r.getString(R.string.no_licence_text)
    val licenceUnreadable: String = r.getString(R.string.licence_unreadable)

    // ---- counts: kept per number, since list rows ask for them while they scroll ----

    private val songsMade = arrayOfNulls<String>(COUNTS)
    private val albumsMade = arrayOfNulls<String>(COUNTS)

    private fun counted(made: Array<String?>, id: Int, n: Int): String {
        if (n !in 0 until COUNTS) return r.getQuantityString(id, n, n)
        return made[n] ?: r.getQuantityString(id, n, n).also { made[n] = it }
    }

    /** "1 song", "12 songs". */
    fun songs(n: Int): String = counted(songsMade, R.plurals.songs, n)
    /** "1 album", "12 albums": under an artist's name. */
    fun albums(n: Int): String = counted(albumsMade, R.plurals.albums, n)
    fun releases(n: Int): String = r.getQuantityString(R.plurals.releases, n, n)
    fun selected(n: Int): String = r.getString(R.string.selected_count, n)
    /** The count alone, where "12 selected" does not fit. */
    fun selectedShort(n: Int): String = r.getString(R.string.selected_count_short, n)

    /** A decade by its first year: "1990s". */
    fun decade(start: Int): String = r.getString(R.string.decade_name, start)

    /** A folder's title: its name, or "Folder" for one the server did not name. */
    fun folderTitle(name: String): String = name.ifBlank { r.getString(R.string.folder_untitled) }
    val noDatedSongs: String = r.getString(R.string.no_dated_songs)
    val noGenres: String = r.getString(R.string.no_genres)
    val noFolders: String = r.getString(R.string.no_folders)
    val folderOrder: String = r.getString(R.string.folder_order)

    /** The download queue's row in the library: "4 to go · 1 failed", or that nothing is downloading. */
    fun downloadQueue(waiting: Int, failed: Int): String {
        val toGo = if (waiting > 0) r.getString(R.string.download_queue_to_go, waiting) else null
        val lost = if (failed > 0) r.getString(dev.nori.music.core.R.string.downloads_failed, failed) else null
        return listOfNotNull(toGo, lost).joinToString(" · ").ifEmpty { r.getString(dev.nori.music.core.R.string.downloads_nothing) }
    }

    // ---- captions ----

    /** A list's caption: "12 songs · 48:10", "0 songs" for an empty one, each part only if known (a provider's card may say neither). */
    fun listCaption(count: Int?, seconds: Long): String = listOfNotNull(count?.let(::songs), seconds.takeIf { it > 0 }?.let(Fmt::duration)).joinToString(" · ")

    /** What is known of an album before its songs are: "2019 · 12 songs · 48:10", each part only if known. */
    fun albumHintCaption(year: Int, songCount: Int, seconds: Long): String = listOfNotNull(
        year.takeIf { it > 0 }?.toString(),
        songCount.takeIf { it > 0 }?.let(::songs),
        seconds.takeIf { it > 0 }?.let(Fmt::duration),
    ).joinToString(" · ")

    /** Full caption first, then whole fields that fit beside the album actions. */
    fun albumCaptions(d: AlbumDetail): AlbumCaptions {
        val year = d.album.year.takeIf { it > 0u }?.toString()
        val count = songs(d.songs.size)
        val time = Fmt.duration(d.seconds.toLong())
        val song = d.songs.firstOrNull()
        val format = song?.let(::quality)?.removeSuffix(".0")?.replace(' ', '\u00a0')
        val codec = song?.suffix?.takeIf { it.isNotBlank() }?.uppercase()
        val explicit = if (d.album.explicitStatus == dev.nori.music.ffi.model.ExplicitStatus.EXPLICIT) r.getString(R.string.caption_explicit) else null
        fun line(vararg fields: String?) = fields.filterNotNull().joinToString("\u2009·\u2009")
        val summary = listOfNotNull(year, count, time).joinToString(" · ")
        val qualityLabel = listOfNotNull(format, explicit).joinToString(" · ").ifEmpty { null }
        return AlbumCaptions(summary, qualityLabel, listOf(
            line(year, count, time, format, explicit),
            line(year, count, time, codec, explicit),
            line(count, time, format, explicit),
            line(count, time, codec, explicit),
            line(count, codec, explicit),
            explicit ?: format ?: count,
            explicit ?: codec ?: time,
        ).distinct()) {
            val formats = d.songs.mapNotNull { quality(it)?.removeSuffix(".0") }.distinct()
            listOf(
                R.string.info_album to d.album.name,
                R.string.info_artist to d.album.artist,
                R.string.info_year to year,
                R.string.info_genre to d.album.genre,
                R.string.songs to d.songs.size.toString(),
                R.string.info_duration to time,
                R.string.info_quality to formats.joinToString("\n"),
            ).mapNotNull { (label, v) -> v?.takeIf { it.isNotBlank() }?.let { r.getString(label) to it } }
        }
    }

    /** The format of a record, from its first song: "FLAC 24/96.0", "MP3 320 kbps". */
    fun quality(s: Song): String? = dev.nori.music.ffi.model.quality(s.suffix, s.bitDepth, s.samplingRate, s.bitRate)

    /** A song's rate, sample rate, depth and channels as the details say them, each only if known. */
    private fun qualityParts(s: Song): List<String> = listOfNotNull(
        if (s.bitRate > 0u) "${s.bitRate} kbps" else null,
        if (s.samplingRate > 0u) "${Fmt.khz(s.samplingRate.toInt())} kHz" else null,
        if (s.bitDepth > 0u) "${s.bitDepth} bit" else null,
        if (s.channelCount > 0u) "${s.channelCount} ch" else null,
    )

    /** Keep the raw filter label for selection and isolate its source only when drawn. */
    fun filterLabel(label: String): String {
        val at = label.lastIndexOf(" · ")
        return if (at < 0) label else "${label.substring(0, at).isolatedName()} · ${label.substring(at + 3).isolatedName()}"
    }

    /** A song's second line where it is shown on its own (its menu's head): "Artist · Album". */
    fun songLine(artist: String, album: String): String = if (album.isEmpty()) artist else "${artist.isolatedName()} · ${album.isolatedName()}"

    /** Everything the server said about one file, in the order the details sheet shows it, blanks left out. */
    fun trackInfo(s: Song, recording: dev.nori.music.ffi.RecordingInfo? = null): List<Pair<String, String>> {
        val artists = s.artists.joinToString(", ") { it.name }
        val gain = s.replayGain?.let { g ->
            listOfNotNull(
                g.trackGain?.let { r.getString(R.string.info_track_gain, Fmt.fixed(it.toDouble(), 2, true)) },
                g.albumGain?.let { r.getString(R.string.info_album_gain, Fmt.fixed(it.toDouble(), 2, true)) },
                g.trackPeak?.let { r.getString(R.string.info_peak, Fmt.fixed(it.toDouble(), 3)) },
            ).joinToString(" · ")
        }
        val rows = listOf(
            R.string.info_playing_from to recording?.let { it.label.ifEmpty { provider(it.kind).name } },
            R.string.info_why_original to when (recording?.fallback) {
                dev.nori.music.ffi.RecordingFallback.NO_MATCH -> r.getString(R.string.info_no_match)
                dev.nori.music.ffi.RecordingFallback.TIMED_OUT -> r.getString(R.string.info_source_timeout)
                dev.nori.music.ffi.RecordingFallback.UNAVAILABLE -> r.getString(R.string.info_source_unavailable)
                null -> null
            },
            R.string.info_title to s.title,
            R.string.info_artist to artists.ifEmpty { s.artist },
            R.string.info_album to s.album,
            R.string.info_track to listOfNotNull(
                if (s.discNumber > 0u) r.getString(R.string.info_disc_number, s.discNumber.toInt()) else null,
                if (s.track > 0u) r.getString(R.string.info_track_number, s.track.toInt()) else null,
            ).joinToString(", "),
            R.string.info_year to (if (s.year > 0u) s.year.toString() else null),
            R.string.info_genre to s.genre,
            R.string.info_duration to Fmt.duration(s.duration.toLong()),
            R.string.info_format to listOfNotNull(s.suffix.ifEmpty { null }?.uppercase(), s.contentType.ifEmpty { null }).joinToString(" · "),
            R.string.info_quality to qualityParts(s).joinToString(" · "),
            R.string.info_size to (if (s.size > 0u) Fmt.megabytes(s.size.toLong()) else null),
            R.string.info_replay_gain to gain,
            R.string.info_bpm to (if (s.bpm > 0u) s.bpm.toString() else null),
            R.string.info_plays to (if (s.playCount > 0u) s.playCount.toString() else null),
            R.string.info_last_played to s.played?.take(16)?.replace('T', ' '),
            R.string.info_added to s.created?.take(10),
            R.string.info_path to s.path,
            R.string.info_musicbrainz to s.musicBrainzId,
            R.string.info_comment to s.comment,
            R.string.info_id to s.id,
        )
        return rows.mapNotNull { (label, v) -> v?.takeIf { it.isNotBlank() }?.let { r.getString(label) to it } }
    }

    /** An album's disc heading, "Disc 2 · Bonus"; empty for the one disc of an album that has only one. */
    fun discHeading(d: DiscGroup): String = when {
        !d.headed -> ""
        d.title.isEmpty() -> r.getString(R.string.disc_heading, d.disc.toInt())
        else -> r.getString(R.string.disc_heading_titled, d.disc.toInt(), d.title.isolatedName())
    }

    // ---- the player ----

    /** What the player's title says with no song. */
    val playerIdle: String get() = r.getString(R.string.nothing_playing)
    val bridging: String get() = r.getString(R.string.bridging)
    val waitingForServer: String get() = r.getString(R.string.waiting_for_server)
    val upNext: String get() = r.getString(R.string.up_next)
    /** The now playing bar's second line: what went wrong, else the artist, else (a station) "Radio". */
    fun barLine(error: String?, artist: String?): String = error ?: artist ?: radio
    /** Why the music stopped, from the core's kind. */
    fun playbackError(kind: PlaybackError): String = r.getString(
        when (kind) {
            PlaybackError.OUTPUT -> R.string.playback_error_output
            PlaybackError.NETWORK -> R.string.playback_error_network
            PlaybackError.SOURCE -> R.string.playback_error_source
            PlaybackError.AUDIO -> R.string.playback_error_audio
            PlaybackError.MISSING_FILE -> R.string.playback_error_missing_file
            PlaybackError.SIGN_IN -> R.string.playback_error_sign_in
            PlaybackError.BLOCKED -> R.string.playback_error_blocked
            PlaybackError.OTHER -> R.string.playback_error_other
        },
    )
    fun playingThrough(output: String): String = r.getString(R.string.said_playing_through, output)

    /** The sleep timer under the seek bar: "Sleep · end of track", or the minutes left rounded up, never fewer than one. */
    fun sleep(endOfTrack: Boolean, leftMs: Long): String =
        if (endOfTrack) r.getString(R.string.sleep_end_of_track)
        else r.getString(R.string.sleep_minutes, ((leftMs + 59_999) / 60_000).coerceAtLeast(1).toInt())

    // ---- lyrics ----

    /** A lyrics source's name as the credit gives it: "your server", "LRCLIB"; a plugin's by its name in [pluginNames]. */
    fun lyricsOrigin(o: LyricsOrigin, pluginNames: Map<String, String>): String = when (o) {
        LyricsOrigin.Server -> r.getString(R.string.lyrics_your_server)
        LyricsOrigin.Binilyrics -> "BiniLyrics"
        LyricsOrigin.BetterLyrics -> "BetterLyrics"
        LyricsOrigin.Paxsenix, LyricsOrigin.PaxsenixMusixmatch, LyricsOrigin.PaxsenixSpotify -> "PaxSenix"
        LyricsOrigin.LyricsPlus -> "LyricsPlus"
        LyricsOrigin.Unison -> "Unison"
        LyricsOrigin.Netease -> "NetEase"
        LyricsOrigin.Kugou -> "KuGou"
        LyricsOrigin.Lrclib -> "LRCLIB"
        LyricsOrigin.YoutubeMusic -> "YouTube Music"
        is LyricsOrigin.Plugin -> pluginNames[o.id] ?: o.id
    }

    /** Where lyrics came from and how finely they are timed: "From LRCLIB · timed line by line". */
    fun lyricsSource(o: LyricsOrigin, synced: Boolean, wordTimed: Boolean, pluginNames: Map<String, String>): String = r.getString(
        R.string.lyrics_source, lyricsOrigin(o, pluginNames).isolatedName(),
        r.getString(if (!synced) R.string.lyrics_not_timed else if (wordTimed) R.string.lyrics_timed_words else R.string.lyrics_timed_lines),
    )

    val followLyrics: String = r.getString(R.string.follow_lyrics)

    fun lyricsMissing(failed: Boolean): String = r.getString(if (failed) R.string.note_lyrics_failed else R.string.note_no_lyrics)

    fun lyricsShift(ms: Long): String = r.getString(R.string.lyrics_shift, ms / 1000.0)

    /** Who moved the lyrics' timing, and by how much (`LyricsTiming`). */
    fun lyricsTiming(t: dev.nori.music.ffi.model.LyricsTiming): String = when (t) {
        dev.nori.music.ffi.model.LyricsTiming.NotChecked -> r.getString(R.string.lyrics_timing_not_checked)
        dev.nori.music.ffi.model.LyricsTiming.DoesNotFit -> r.getString(R.string.lyrics_timing_does_not_fit)
        dev.nori.music.ffi.model.LyricsTiming.Unsure -> r.getString(R.string.lyrics_timing_unsure)
        is dev.nori.music.ffi.model.LyricsTiming.Automatic ->
            if (t.ms == 0L) r.getString(R.string.lyrics_timing_on_time) else r.getString(R.string.lyrics_timing_automatic, t.ms)
        is dev.nori.music.ffi.model.LyricsTiming.Yours -> r.getString(R.string.lyrics_timing_yours, t.ms)
    }

    // ---- the core's kinds, named: the fixed words read once per locale, so a row or a frame allocates nothing ----

    val menuPlayNext: String = r.getString(R.string.menu_play_next)
    private val menuAddToPlaylist: String = r.getString(R.string.menu_add_to_playlist)
    private val menuRemoveDownload: String = r.getString(R.string.menu_remove_download)
    val menuDownload: String = r.getString(R.string.menu_download)
    private val menuGoToAlbum: String = r.getString(R.string.menu_go_to_album)
    private val menuGoToArtist: String = r.getString(R.string.menu_go_to_artist)
    private val menuSleepTimer: String = r.getString(R.string.menu_sleep_timer)
    private val menuLyricsTiming: String = r.getString(R.string.menu_lyrics_timing)
    val instantMix: String = r.getString(R.string.menu_radio)
    private val menuExclude: String = r.getString(R.string.menu_exclude_from_mixes)
    private val menuInclude: String = r.getString(R.string.menu_include_in_mixes)
    val menuShare: String = r.getString(R.string.menu_share_link)

    /** A line of the song menu, by what it does (`menus::song_menu`). */
    fun songAction(a: SongAction): String = when (a) {
        is SongAction.Favourite -> if (a.on) addToFavourites else removeFromFavourites
        SongAction.PlayOriginal -> r.getString(R.string.menu_play_original)
        SongAction.PlayNext -> menuPlayNext
        SongAction.AddToQueue -> addToQueue
        SongAction.AddToPlaylist -> menuAddToPlaylist
        SongAction.RemoveDownload -> menuRemoveDownload
        SongAction.StopDownload -> stopDownload
        SongAction.Download -> menuDownload
        is SongAction.GoToAlbum -> menuGoToAlbum
        is SongAction.GoToArtist -> if (a.named) r.getString(R.string.menu_go_to_named, a.name.isolatedName()) else menuGoToArtist
        SongAction.AddToLibrary -> r.getString(R.string.menu_add_to_library)
        SongAction.Lyrics -> menuLyricsTiming
        SongAction.SleepTimer -> menuSleepTimer
        SongAction.Radio -> instantMix
        is SongAction.ExcludeFromMixes -> if (a.on) menuExclude else menuInclude
        SongAction.Share -> menuShare
        SongAction.Details -> details
    }

    /** One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros). */
    fun sleepChoice(c: SleepChoice): String = when {
        c.endOfTrack -> r.getString(R.string.sleep_choice_end_of_track)
        c.songs > 0u -> r.getString(R.string.sleep_choice_after_songs, c.songs.toInt())
        c.minutes > 0u -> r.getString(R.string.sleep_choice_minutes, c.minutes.toInt())
        else -> r.getString(R.string.sleep_choice_off)
    }

    /** What letting go of a swiped row does, under the row: one of the words read above, nothing made. */
    fun rowSwipe(a: RowSwipeAct): String = when (a) {
        RowSwipeAct.Queue -> addToQueue
        RowSwipeAct.PlayNext -> menuPlayNext
        is RowSwipeAct.Favourite -> if (a.on) favourite else remove
        RowSwipeAct.Download -> menuDownload
    }

    /** A page's download entry: "Download", "Remove downloads", or "Download the other 3" for the [missing]. */
    fun downloadEntry(act: DownloadAct, missing: Int): String = when (act) {
        DownloadAct.ALL -> menuDownload
        DownloadAct.STOP -> stopDownload
        DownloadAct.REMOVE -> r.getString(R.string.entry_remove_downloads)
        DownloadAct.MISSING -> r.getString(R.string.entry_download_other, missing)
    }

    /** A "For you" tile's or page's name. */
    fun mixName(n: MixName): String = when (n) {
        MixName.FAVOURITES -> favourites
        MixName.QUICK_PICKS -> r.getString(R.string.mix_quick_picks)
        MixName.DISCOVER -> r.getString(R.string.mix_discover)
        MixName.REWIND -> r.getString(R.string.mix_rewind)
        MixName.LISTEN_AGAIN -> r.getString(R.string.mix_listen_again)
        MixName.TOP -> r.getString(R.string.mix_top)
    }

    val mixUnknown: String get() = r.getString(R.string.mix_unknown)

    /** A ready-made smart playlist's name. */
    fun smartBuiltin(b: SmartBuiltin): String = r.getString(
        when (b) {
            SmartBuiltin.MOST_PLAYED -> R.string.smart_most_played
            SmartBuiltin.RECENTLY_PLAYED -> R.string.smart_recently_played
            SmartBuiltin.RECENTLY_ADDED -> R.string.smart_recently_added
            SmartBuiltin.NEVER_PLAYED -> R.string.smart_never_played
            SmartBuiltin.TOP_RATED -> R.string.smart_top_rated
            SmartBuiltin.FORGOTTEN_FAVOURITES -> R.string.smart_forgotten_favourites
            SmartBuiltin.LONG_TRACKS -> R.string.smart_long_tracks
        },
    )

    /** A smart playlist's name: the one the user gave it, a ready-made one's, or "Smart playlist" for one left blank. */
    fun smartProblem(problem: SmartProblem): String = r.getString(
        when (problem) {
            SmartProblem.NOT_JSON -> R.string.smart_problem_not_json
            SmartProblem.NOT_OBJECT -> R.string.smart_problem_not_object
            SmartProblem.UNKNOWN_KEY -> R.string.smart_problem_unknown_key
            SmartProblem.NOT_RULE_OR_GROUP -> R.string.smart_problem_not_rule_or_group
            SmartProblem.SINGLE_RULE -> R.string.smart_problem_single_rule
            SmartProblem.TOO_DEEP -> R.string.smart_problem_too_deep
            SmartProblem.NOT_FLAG -> R.string.smart_problem_not_flag
            SmartProblem.NOT_LIST -> R.string.smart_problem_not_list
            SmartProblem.NO_FIELD -> R.string.smart_problem_no_field
            SmartProblem.UNKNOWN_FIELD -> R.string.smart_problem_unknown_field
            SmartProblem.NO_OPERATOR -> R.string.smart_problem_no_operator
            SmartProblem.WRONG_OPERATOR -> R.string.smart_problem_wrong_operator
            SmartProblem.NO_VALUE -> R.string.smart_problem_no_value
            SmartProblem.TAKES_NO_VALUE -> R.string.smart_problem_takes_no_value
            SmartProblem.NOT_NUMBER -> R.string.smart_problem_not_number
            SmartProblem.NOT_DATE -> R.string.smart_problem_not_date
            SmartProblem.NOT_TEXT -> R.string.smart_problem_not_text
            SmartProblem.DAYS_OUT_OF_RANGE -> R.string.smart_problem_days
            SmartProblem.BACKWARDS -> R.string.smart_problem_backwards
            SmartProblem.CANNOT_SORT -> R.string.smart_problem_cannot_sort
            SmartProblem.NEGATIVE -> R.string.smart_problem_negative
        },
    )

    fun smartFailure(e: Throwable): String =
        if (e is CoreException.Smart) smartProblem(e.problem)
        else Failures.known(e) ?: r.getString(R.string.note_could_not_evaluate)

    fun pageFailure(e: Throwable): String = Failures.known(e) ?: r.getString(R.string.note_load_try_again)

    fun smartName(p: dev.nori.music.ffi.model.SmartPlaylist): String = p.builtin?.let(::smartBuiltin) ?: p.name.ifEmpty { smartPlaylist }

    /** An artist's shelf heading: "Albums", "EPs", or a type the app does not know by its tag ("Mixtapes"). */
    fun releaseShelf(g: ReleaseGroup): String = when (g.kind) {
        ReleaseKind.ALBUM -> albums
        ReleaseKind.EP -> r.getString(R.string.shelf_eps)
        ReleaseKind.SINGLE -> r.getString(R.string.shelf_singles)
        ReleaseKind.LIVE -> r.getString(R.string.shelf_live)
        ReleaseKind.COMPILATION -> r.getString(R.string.shelf_compilations)
        ReleaseKind.SOUNDTRACK -> r.getString(R.string.shelf_soundtracks)
        ReleaseKind.REMIX -> r.getString(R.string.shelf_remixes)
        ReleaseKind.OTHER -> r.getString(R.string.shelf_other)
    }

    /** One of the album grid's orders. */
    fun albumSort(s: AlbumSort): String = when (s) {
        AlbumSort.BY_NAME -> r.getString(R.string.sort_title)
        AlbumSort.BY_ARTIST -> r.getString(R.string.sort_artist)
        AlbumSort.ARTIST_ROWS -> r.getString(R.string.sort_artist)
        AlbumSort.NEWEST -> r.getString(R.string.sort_added)
        AlbumSort.RECENT -> r.getString(R.string.sort_played)
        AlbumSort.FREQUENT -> r.getString(R.string.sort_most_played)
        AlbumSort.STARRED -> starredFavourites
        AlbumSort.BY_YEAR -> r.getString(R.string.sort_year)
        AlbumSort.NEW_RELEASES -> r.getString(R.string.home_row_new_releases)
        AlbumSort.RANDOM -> r.getString(R.string.sort_random)
        AlbumSort.BY_GENRE -> genres
    }

    /** One of the songs list's orders, by the name the core keeps it under (`browse::song_sorts`). */
    fun songSort(name: String): String = when (name) {
        "TITLE" -> r.getString(R.string.sort_title)
        "ARTIST" -> r.getString(R.string.sort_artist)
        "ALBUM" -> r.getString(R.string.sort_album)
        "YEAR" -> r.getString(R.string.sort_year)
        "ADDED" -> r.getString(R.string.sort_added)
        "RECENT" -> r.getString(R.string.sort_played)
        "PLAYS" -> r.getString(R.string.sort_most_played)
        "LONGEST" -> r.getString(R.string.sort_longest)
        else -> name
    }

    /** One of the artists list's orders (`browse::artist_sorts`). */
    fun artistSort(s: ArtistSort): String = when (s) {
        ArtistSort.BY_NAME -> name
        ArtistSort.RECENT -> r.getString(R.string.sort_played)
        ArtistSort.FREQUENT -> r.getString(R.string.sort_most_played)
        ArtistSort.FAVORITE -> starredFavourites
    }

    /** One of the playlists list's orders (`browse::playlist_sorts`). */
    fun playlistSort(s: PlaylistSort): String = when (s) {
        PlaylistSort.BY_NAME -> name
        PlaylistSort.RECENT -> r.getString(R.string.sort_played)
        PlaylistSort.FAVORITE -> starredFavourites
    }

    /** One of a playlist's songs' orders (`browse::playlist_songs_ordered`). */
    fun playlistSongSort(s: dev.nori.music.ffi.library.PlaylistSongSort): String = when (s) {
        dev.nori.music.ffi.library.PlaylistSongSort.CUSTOM -> r.getString(R.string.sort_custom)
        dev.nori.music.ffi.library.PlaylistSongSort.TITLE -> r.getString(R.string.sort_title)
        dev.nori.music.ffi.library.PlaylistSongSort.ARTIST -> r.getString(R.string.sort_artist)
        dev.nori.music.ffi.library.PlaylistSongSort.ALBUM -> r.getString(R.string.sort_album)
        dev.nori.music.ffi.library.PlaylistSongSort.ADDED -> r.getString(R.string.sort_added)
        dev.nori.music.ffi.library.PlaylistSongSort.FAVORITE -> starredFavourites
        dev.nori.music.ffi.library.PlaylistSongSort.LENGTH -> r.getString(R.string.sort_length)
    }

    /** One of the All page's orders (`browse::library_sorts`). */
    fun librarySort(s: LibrarySort): String = when (s) {
        LibrarySort.FAVORITE -> starredFavourites
        LibrarySort.RECENT -> r.getString(R.string.sort_played)
        LibrarySort.FREQUENT -> r.getString(R.string.sort_most_played)
        LibrarySort.BY_NAME -> name
        LibrarySort.RANDOM -> r.getString(R.string.sort_random)
    }

    /** One of the genres list's orders (`browse::genre_sorts`). */
    fun genreSort(s: GenreSort): String = when (s) {
        GenreSort.SONGS -> songs
        GenreSort.BY_NAME -> name
    }

    /** The decades list's one order (`browse::decade_sorts`), and which way it runs. */
    fun decadeSort(s: dev.nori.music.ffi.library.DecadeSort): String = when (s) {
        dev.nori.music.ffi.library.DecadeSort.DECADE -> r.getString(R.string.decade_order)
    }
    val newestFirst: String get() = r.getString(R.string.newest_first)
    val oldestFirst: String get() = r.getString(R.string.oldest_first)

    /** A pill of the library. */
    fun librarySection(s: LibrarySection): String = when (s) {
        LibrarySection.ALL -> r.getString(R.string.library_all)
        LibrarySection.ALBUMS -> albums
        LibrarySection.FAVOURITES -> favourites
        LibrarySection.ARTISTS -> artists
        LibrarySection.SONGS -> songs
        LibrarySection.PLAYLISTS -> playlists
        LibrarySection.SMART -> smart
        LibrarySection.HISTORY -> history
        LibrarySection.GENRES -> genres
        LibrarySection.DECADES -> decades
        LibrarySection.FOLDERS -> folders
        LibrarySection.RADIO -> radio
        LibrarySection.DOWNLOADS -> downloads
    }

    val searchAll: String get() = r.getString(R.string.search_all)
    val topResult: String get() = r.getString(R.string.top_result)

    /** A kind's chip on the search page. */
    fun searchKind(k: dev.nori.music.ffi.library.SearchKind): String = when (k) {
        dev.nori.music.ffi.library.SearchKind.SONGS -> songs
        dev.nori.music.ffi.library.SearchKind.ALBUMS -> albums
        dev.nori.music.ffi.library.SearchKind.ARTISTS -> artists
        dev.nori.music.ffi.library.SearchKind.PLAYLISTS -> playlists
    }

    /** A kind's chip on the downloads page. */
    fun downloadKind(k: dev.nori.music.ffi.library.DownloadKind): String = when (k) {
        dev.nori.music.ffi.library.DownloadKind.ALBUMS -> albums
        dev.nori.music.ffi.library.DownloadKind.ARTISTS -> artists
        dev.nori.music.ffi.library.DownloadKind.SONGS -> songs
        dev.nori.music.ffi.library.DownloadKind.PLAYLISTS -> playlists
    }

    /** What the search's top result is, over its name. */
    fun topKind(k: dev.nori.music.ffi.library.SearchKind): String = r.getString(
        when (k) {
            dev.nori.music.ffi.library.SearchKind.SONGS -> R.string.top_kind_song
            dev.nori.music.ffi.library.SearchKind.ALBUMS -> R.string.top_kind_album
            dev.nori.music.ffi.library.SearchKind.ARTISTS -> R.string.top_kind_artist
            dev.nori.music.ffi.library.SearchKind.PLAYLISTS -> R.string.top_kind_playlist
        },
    )

    /** The server search failed and the offline answer stays; [reason] is what the failure said. */
    fun searchFallback(reason: String?): String = r.getString(R.string.search_fallback, reason ?: "null")

    private val homeRows: Array<String> = HomeRow.entries.map { row ->
        when (row) {
            HomeRow.PLAYLISTS -> playlists
            HomeRow.RECENT -> r.getString(R.string.home_row_recent)
            HomeRow.NEWEST -> r.getString(R.string.home_row_newest)
            HomeRow.FREQUENT -> r.getString(R.string.home_row_frequent)
            HomeRow.TOP_SONGS -> r.getString(R.string.home_row_top_songs)
            HomeRow.RANDOM -> r.getString(R.string.home_row_random)
            HomeRow.STARRED -> r.getString(R.string.home_row_starred)
            HomeRow.NEW_RELEASES -> r.getString(R.string.home_row_new_releases)
        }
    }.toTypedArray()

    /** A home shelf's title: read once per locale, so a shelf composed again allocates nothing. */
    fun homeRow(row: HomeRow): String = homeRows[row.ordinal]

    private val bandKinds: Array<String> = arrayOf(
        R.string.band_peak, R.string.band_low_shelf, R.string.band_high_shelf, R.string.band_low_pass, R.string.band_high_pass,
        R.string.band_band_pass, R.string.band_notch, R.string.band_all_pass, R.string.band_low_shelf_slope, R.string.band_high_shelf_slope,
    ).map(r::getString).toTypedArray()
    private val bandChannels: Array<String> = arrayOf(R.string.channel_both, R.string.channel_left, R.string.channel_right).map(r::getString).toTypedArray()

    /** A kind of band as the band editor names it: read once, so the list's rows allocate nothing. */
    fun bandKind(k: EqKind): String = bandKinds[k.ordinal]
    fun bandChannel(c: BandChannel): String = bandChannels[c.ordinal]

    /** A built-in equalizer curve's name. */
    fun preset(k: PresetKind): String = when (k) {
        PresetKind.FLAT -> flat
        PresetKind.BASS_BOOST -> r.getString(R.string.preset_bass_boost)
        PresetKind.BASS_CUT -> r.getString(R.string.preset_bass_cut)
        PresetKind.TREBLE_BOOST -> r.getString(R.string.preset_treble_boost)
        PresetKind.TREBLE_CUT -> r.getString(R.string.preset_treble_cut)
        PresetKind.VOCAL_BOOST -> r.getString(R.string.preset_vocal_boost)
        PresetKind.LOUDNESS -> r.getString(R.string.preset_loudness)
        PresetKind.SMALL_SPEAKERS -> r.getString(R.string.preset_small_speakers)
    }

    /** Why nothing on the equalizer screen reaches the sound. */
    fun eqBypass(b: EqBypass): String = r.getString(
        when (b) {
            EqBypass.BIT_PERFECT -> R.string.eq_bypass_bit_perfect
            EqBypass.OUTPUT -> R.string.eq_bypass_output
        },
    )

    fun profileUse(devices: List<String>): String? =
        if (devices.isEmpty()) null else r.getString(R.string.profile_used_for, devices.joinToString(", "))

    // ---- output devices: a key's parts (`outputs::parts`) in words ----

    private val outputSpeaker: String = r.getString(R.string.output_speaker)
    private val outputWired: String = r.getString(R.string.output_wired)
    private val outputUsb: String = r.getString(R.string.output_usb)
    private val outputBluetooth: String = r.getString(R.string.output_bluetooth)

    /** Where a device is plugged in, when that is worth saying: "USB", "Bluetooth". */
    fun outputKind(port: OutputPort): String? = when (port) {
        OutputPort.USB -> outputUsb
        OutputPort.BLUETOOTH -> outputBluetooth
        else -> null
    }

    /** A device's name: its own, or the app's for one without ("Phone speaker", "DAC"). */
    fun outputName(port: OutputPort, name: String?): String = when (port) {
        OutputPort.SPEAKER -> outputSpeaker
        OutputPort.WIRED -> outputWired
        OutputPort.USB -> name ?: r.getString(R.string.output_usb_nameless)
        OutputPort.BLUETOOTH -> name ?: r.getString(R.string.output_bluetooth_nameless)
        OutputPort.OTHER -> name ?: r.getString(R.string.output_other)
    }

    /** A device with where it is plugged in: "USB: K3", "Bluetooth: buds", "Phone speaker". */
    fun outputLabel(port: OutputPort, name: String?): String =
        outputKind(port)?.let { r.getString(R.string.output_named, it, outputName(port, name)) } ?: outputName(port, name)

    /** What the player's output button says to a screen reader. */
    fun outputDescription(port: OutputPort, name: String?): String = r.getString(R.string.output_description, outputLabel(port, name).isolatedName())

    /** What the output button says while device [name] plays: "Playing on S22". */
    fun devicePlayingOn(name: String): String = r.getString(R.string.devices_playing_on, name.isolatedName())
    fun noise(n: dev.nori.music.ffi.plugins.Noise): String = r.getString(
        when (n) {
            dev.nori.music.ffi.plugins.Noise.OFF -> R.string.device_noise_off
            dev.nori.music.ffi.plugins.Noise.CANCELING -> R.string.device_noise_canceling
            dev.nori.music.ffi.plugins.Noise.TRANSPARENCY -> R.string.device_noise_transparency
            dev.nori.music.ffi.plugins.Noise.ADAPTIVE -> R.string.device_noise_adaptive
        },
    )
    /** Each battery a device has: "80%", or "L 80% · R 70% · Case 50%"; empty when it said none. */
    fun battery(b: dev.nori.music.ffi.plugins.Battery): String = b.single?.let { r.getString(R.string.device_battery, it.toInt()) }
        ?: listOfNotNull(
            b.left?.let { r.getString(R.string.device_battery_left, it.toInt()) },
            b.right?.let { r.getString(R.string.device_battery_right, it.toInt()) },
            b.case?.let { r.getString(R.string.device_battery_case, it.toInt()) },
        ).joinToString(" · ")
    /** An output's name with its battery: "WH-1000XM5 · 80%". */
    fun withLevel(name: String, level: UByte): String = r.getString(R.string.device_with_level, name.isolatedName(), level.toInt())
    val allowBluetooth: String get() = r.getString(R.string.plugins_allow_bluetooth)
    val allowUsb: String get() = r.getString(R.string.plugins_allow_usb)

    /** The words under a device's name in its sheet. */
    fun deviceIntro(kind: String?): String =
        r.getString(R.string.device_sheet_intro, if (kind == null) r.getString(R.string.device_this) else r.getString(R.string.device_this_kind, kind))

    /** The line under "Automatic": whether a known curve is used or offered. */
    fun deviceAutomatic(enabled: Boolean, autoApply: Boolean): String = r.getString(when {
        !enabled -> R.string.device_auto_off
        autoApply -> R.string.device_auto_uses
        else -> R.string.device_auto_offers
    })

    val syncThisDevice: String get() = r.getString(R.string.sync_this_device)
    val syncNotPaired: String get() = r.getString(R.string.sync_not_paired)
    val syncMoved: String get() = r.getString(R.string.sync_moved)
    val syncMovedPair: String get() = r.getString(R.string.sync_moved_pair)
    val syncPair: String get() = r.getString(R.string.sync_pair)
    val syncReset: String get() = r.getString(R.string.sync_reset)
    val syncResetTitle: String get() = r.getString(R.string.sync_reset_title)
    fun syncRemoveTitle(name: String): String = r.getString(R.string.sync_remove_title, name.isolatedName())
    /** With an auth key held ([authKey]), a lost device could still get in with it. */
    fun syncRemoveNote(authKey: Boolean): String = r.getString(if (authKey) R.string.sync_remove_note_auth_key else R.string.sync_remove_note)
    val syncRenameNote: String get() = r.getString(R.string.sync_rename_note)
    val syncRemoveFailed: String get() = r.getString(R.string.sync_remove_failed)
    val syncResetConfirm: String get() = r.getString(R.string.sync_reset_confirm)
    val syncSectionDevices: String get() = r.getString(R.string.sync_section_devices)
    val syncSectionServer: String get() = r.getString(R.string.sync_section_server)
    val syncServerNori: String get() = r.getString(R.string.sync_server_nori)
    val syncServerNoriDetail: String get() = r.getString(R.string.sync_server_nori_detail)
    val syncServerMine: String get() = r.getString(R.string.sync_server_mine)
    val syncServerFixed: String get() = r.getString(R.string.sync_server_fixed)
    val syncServerBad: String get() = r.getString(R.string.sync_server_bad)
    val syncServerPlaceholder: String get() = r.getString(R.string.sync_server_placeholder)
    val syncServerOwn: String get() = r.getString(R.string.sync_server_own)
    val syncAuthKey: String get() = r.getString(R.string.sync_auth_key)
    val syncAuthKeyPlaceholder: String get() = r.getString(R.string.sync_auth_key_placeholder)
    val syncAuthKeyWrong: String get() = r.getString(R.string.sync_auth_key_wrong)
    val syncKeepCopy: String get() = r.getString(R.string.sync_keep_copy)
    val syncKeepCopyDetail: String get() = r.getString(R.string.sync_keep_copy_detail)
    val syncSectionInstall: String get() = r.getString(R.string.sync_section_install)
    val syncInstallFile: String get() = r.getString(R.string.sync_install_file)
    val syncOn: String get() = r.getString(R.string.settings_sync)
    val syncServer: String get() = r.getString(R.string.settings_sync_server)
    val syncPaired: String get() = r.getString(R.string.sync_paired)
    val syncSectionCode: String get() = r.getString(R.string.sync_section_code)
    val syncAnotherDevice: String get() = r.getString(R.string.sync_another_device)
    val syncCodeLasts: String get() = r.getString(R.string.sync_code_lasts)
    val syncCodeType: String get() = r.getString(R.string.sync_code_type)
    val syncCodeRanOut: String get() = r.getString(R.string.sync_code_ran_out)
    val syncNewCode: String get() = r.getString(R.string.sync_new_code)
    val syncCopyLink: String get() = r.getString(R.string.sync_copy_link)
    val syncScan: String get() = r.getString(R.string.sync_scan)
    val syncPaste: String get() = r.getString(R.string.sync_paste)
    val syncLink: String get() = r.getString(R.string.sync_link)
    val syncTypeCode: String get() = r.getString(R.string.sync_type_code)
    val syncScanHint: String get() = r.getString(R.string.sync_scan_hint)
    val syncCameraDenied: String get() = r.getString(R.string.sync_camera_denied)
    val syncNoCamera: String get() = r.getString(R.string.sync_no_camera)
    val syncSectionNearby: String get() = r.getString(R.string.sync_section_nearby)
    val syncStarting: String get() = r.getString(R.string.sync_starting)
    val syncConfirmWords: String get() = r.getString(R.string.sync_confirm_words)
    fun syncMergeGroupsTitle(name: String): String = r.getString(R.string.sync_merge_groups_title, name.isolatedName())
    val syncMergingGroups: String get() = r.getString(R.string.sync_merging_groups)
    val syncMergeGroupsDetail: String get() = r.getString(R.string.sync_merge_groups_detail)
    fun syncJoinTitle(name: String): String = r.getString(R.string.sync_join_title, name.isolatedName())
    val syncJoinAction: String get() = r.getString(R.string.sync_join_action)
    fun syncWaitingFor(name: String): String = r.getString(R.string.sync_waiting_for, name.isolatedName())
    val syncPairAction: String get() = r.getString(R.string.sync_pair_action)
    val syncProfile: String get() = r.getString(R.string.sync_profile)
    val syncProfileOffText: String get() = r.getString(R.string.sync_profile_off_text)
    val syncProfileOffRemove: String get() = r.getString(R.string.sync_profile_off_remove)
    val syncProfileOffKeep: String get() = r.getString(R.string.sync_profile_off_keep)
    fun syncProfileOffTitle(name: String): String = r.getString(R.string.sync_profile_off_title, name.isolatedName())
    val syncAddressTitle: String get() = r.getString(R.string.sync_address_title)
    val syncAddressText: String get() = r.getString(R.string.sync_address_text)
    val syncAddressAll: String get() = r.getString(R.string.sync_address_all)
    val syncAddressHere: String get() = r.getString(R.string.sync_address_here)
    val syncRemoveEverywhere: String get() = r.getString(R.string.sync_remove_everywhere)
    val syncMergeTitle: String get() = r.getString(R.string.sync_merge_title)
    val syncMerge: String get() = r.getString(R.string.sync_merge)
    val syncKeepBoth: String get() = r.getString(R.string.sync_keep_both)

    /** "Give MacBook your sign-ins for 3 profiles?" */
    fun syncConfirmTitle(name: String, profiles: Int): String = r.getQuantityString(R.plurals.sync_confirm_title, profiles, name.isolatedName(), profiles)

    /** "MacBook will stop syncing with its 1 other device." */
    fun syncConfirmLeaves(name: String, others: Int): String = r.getQuantityString(R.plurals.sync_confirm_leaves, others, name.isolatedName(), others)

    /** Reset pairing's confirmation: the others stop syncing with this device. */
    val syncResetText: String get() = r.getString(R.string.sync_reset_text)

    /** When another device of the group was last there: online now, or how long ago. */
    fun syncSeen(d: dev.nori.music.ffi.sync.Seen, nowMs: Long): String =
        when {
            d.online -> r.getString(R.string.sync_online)
            nowMs - d.lastMs < android.text.format.DateUtils.MINUTE_IN_MILLIS -> r.getString(R.string.sync_seen_now)
            else -> r.getString(R.string.sync_seen, android.text.format.DateUtils.getRelativeTimeSpanString(d.lastMs, nowMs, android.text.format.DateUtils.MINUTE_IN_MILLIS).toString())
        }

    /** Where sync stands, in one line; nothing while it does not run. */
    fun syncState(s: dev.nori.music.ffi.sync.SyncState): String = when (s) {
        dev.nori.music.ffi.sync.SyncState.Idle -> ""
        dev.nori.music.ffi.sync.SyncState.Connecting -> r.getString(R.string.sync_state_connecting)
        dev.nori.music.ffi.sync.SyncState.Connected -> r.getString(R.string.sync_state_connected)
        is dev.nori.music.ffi.sync.SyncState.Offline -> r.getString(R.string.sync_state_offline)
        is dev.nori.music.ffi.sync.SyncState.Refused -> r.getString(R.string.sync_retry, syncRefusal(s.refused), clock(s.retryMs))
        is dev.nori.music.ffi.sync.SyncState.Stopped -> syncRefusal(s.refused)
        dev.nori.music.ffi.sync.SyncState.Resting -> r.getString(R.string.sync_state_resting)
    }

    /** Why the sync server refused, in one sentence. */
    fun syncRefusal(why: dev.nori.music.ffi.sync.Refusal): String = r.getString(
        when (why) {
            dev.nori.music.ffi.sync.Refusal.LIMIT -> R.string.sync_refused_limit
            dev.nori.music.ffi.sync.Refusal.DAILY_WALL -> R.string.sync_refused_daily
            dev.nori.music.ffi.sync.Refusal.VERSION -> R.string.sync_refused_version
            dev.nori.music.ffi.sync.Refusal.WRONG_SECRET -> R.string.sync_refused_secret
            dev.nori.music.ffi.sync.Refusal.UNAVAILABLE -> R.string.sync_refused_unavailable
            dev.nori.music.ffi.sync.Refusal.INVALID -> R.string.sync_refused_invalid
            dev.nori.music.ffi.sync.Refusal.AUTH_KEY -> R.string.sync_refused_auth_key
        },
    )

    /** Why pairing stopped, or what the new device goes on waiting after. */
    fun pairingRefused(why: dev.nori.music.ffi.sync.PairingRefused): String = when (why) {
        dev.nori.music.ffi.sync.PairingRefused.NotACode -> r.getString(R.string.sync_refused_not_a_code)
        dev.nori.music.ffi.sync.PairingRefused.Newer -> r.getString(R.string.sync_refused_newer)
        is dev.nori.music.ffi.sync.PairingRefused.MissingKey -> r.getString(R.string.sync_merge_missing_key, why.name)
        dev.nori.music.ffi.sync.PairingRefused.MergeUnconfirmed -> r.getString(R.string.sync_merge_unconfirmed)
        dev.nori.music.ffi.sync.PairingRefused.Older -> r.getString(R.string.sync_refused_older)
        dev.nori.music.ffi.sync.PairingRefused.Expired -> r.getString(R.string.sync_refused_expired)
        dev.nori.music.ffi.sync.PairingRefused.AlreadyPaired -> r.getString(R.string.sync_refused_already)
        dev.nori.music.ffi.sync.PairingRefused.Gone -> r.getString(R.string.sync_refused_gone)
        dev.nori.music.ffi.sync.PairingRefused.Tampered -> r.getString(R.string.sync_refused_tampered)
        dev.nori.music.ffi.sync.PairingRefused.Spent -> r.getString(R.string.sync_refused_spent)
        is dev.nori.music.ffi.sync.PairingRefused.Server -> syncRefusal(why.reason)
        dev.nori.music.ffi.sync.PairingRefused.SyncOff -> r.getString(R.string.sync_refused_off)
        is dev.nori.music.ffi.sync.PairingRefused.NoDevice -> r.getString(R.string.sync_refused_no_device, why.server)
        dev.nori.music.ffi.sync.PairingRefused.WrongCode -> r.getString(R.string.sync_refused_wrong_code)
    }

    /** What happened in the group, as the app's notice. */
    fun syncEvent(e: dev.nori.music.ffi.sync.SyncEvent): String = when (e) {
        is dev.nori.music.ffi.sync.SyncEvent.NewDevice -> r.getString(R.string.sync_new_device, e.name.isolatedName())
        is dev.nori.music.ffi.sync.SyncEvent.DeviceLeft -> r.getString(R.string.sync_device_left, e.name.isolatedName())
        is dev.nori.music.ffi.sync.SyncEvent.Unpaired -> r.getString(R.string.sync_unpaired, e.name.isolatedName())
        dev.nori.music.ffi.sync.SyncEvent.UpdateThis -> r.getString(R.string.sync_update_this)
        is dev.nori.music.ffi.sync.SyncEvent.UpdateOther -> r.getString(R.string.sync_update_other, e.name.isolatedName())
        is dev.nori.music.ffi.sync.SyncEvent.Refused -> syncRefusal(e.reason)
        is dev.nori.music.ffi.sync.SyncEvent.Conflict -> r.getString(R.string.sync_conflict, e.profile.isolatedName(), e.other.isolatedName(), e.kept.isolatedName())
        is dev.nori.music.ffi.sync.SyncEvent.RemovedWhileChanged -> r.getString(R.string.sync_removed_while_changed, e.profile.isolatedName(), e.removed.isolatedName(), e.changed.isolatedName())
        is dev.nori.music.ffi.sync.SyncEvent.CertificateDropped -> r.getString(R.string.sync_certificate_dropped, e.profile.isolatedName())
        dev.nori.music.ffi.sync.SyncEvent.CopyTooLarge -> r.getString(R.string.sync_copy_too_large)
    }

    /** What a sync notice's button does: take the other side, or restore the profile removed. */
    fun syncUseOther(e: dev.nori.music.ffi.sync.SyncEvent): String? = when (e) {
        is dev.nori.music.ffi.sync.SyncEvent.Conflict -> r.getString(R.string.sync_use_other)
        is dev.nori.music.ffi.sync.SyncEvent.RemovedWhileChanged -> r.getString(R.string.sync_restore)
        else -> null
    }

    /** A sign-in to another account than the one profile sync holds, which [name] is (null when unknown). */
    fun syncOtherAccount(name: String?): String =
        if (name == null) r.getString(R.string.sync_other_account_unnamed) else r.getString(R.string.sync_other_account, name.isolatedName())

    /** A time of day in Unix ms, as the phone shows times. */
    private fun clock(unixMs: Long): String = java.time.format.DateTimeFormatter.ofLocalizedTime(java.time.format.FormatStyle.SHORT)
        .format(java.time.Instant.ofEpochMilli(unixMs).atZone(java.time.ZoneId.systemDefault()))

    /** The snackbar about the device that just connected: its words and its one action. */
    fun deviceNotice(offer: Boolean, curve: String): Pair<String, String> =
        if (offer) r.getString(R.string.device_notice_offer, curve) to r.getString(R.string.device_notice_apply)
        else r.getString(R.string.device_notice_applied, curve) to r.getString(R.string.device_notice_undo)

    /** The size of the AutoEQ list, and the search field's hint. */
    fun autoeqSearch(n: Int): String = r.getString(R.string.autoeq_search_count, n)

    fun autoeqCaption(e: AutoEqEntry): String {
        val form = when (e.form) {
            "over-ear" -> r.getString(R.string.autoeq_over_ear)
            "in-ear" -> r.getString(R.string.autoeq_in_ear)
            "earbud" -> r.getString(R.string.autoeq_earbud)
            else -> e.form
        }
        return listOf(e.source, form, e.target).filter { it.isNotEmpty() }.joinToString(" · ") { it.isolatedName() }
    }

    // ---- confirmations ----

    fun addedToPlaylist(name: String): String = r.getString(R.string.said_added_to_playlist, name.isolatedName())
    val sync: String = r.getString(R.string.sync)
    val syncing: String = r.getString(R.string.said_syncing)
    val syncUnreadable: String = r.getString(R.string.said_sync_unreadable)
    /** What syncing an imported playlist changed, the added and the removed, or that nothing did. */
    fun synced(added: Int, removed: Int): String = listOfNotNull(
        r.getString(R.string.said_synced_added, added).takeIf { added > 0 },
        r.getString(R.string.said_synced_removed, removed).takeIf { removed > 0 },
    ).joinToString(" · ").ifEmpty { r.getString(R.string.said_in_sync) }
    /** A playlist of source [source], which takes only that source's songs. */
    fun takesOnlyItsSongs(name: String, source: String): String = r.getString(R.string.said_takes_only_its_songs, name.isolatedName(), source.isolatedName())
    /** A playlist offered for songs of another source: it takes only [source]'s. */
    fun onlySongsFrom(source: String): String = r.getString(R.string.only_songs_from, source)
    fun playlistCreated(name: String): String = r.getString(R.string.said_playlist_created, name.isolatedName())
    val playingNext: String get() = r.getString(R.string.said_playing_next)
    val addedToQueue: String get() = r.getString(R.string.said_added_to_queue)
    fun jamJoin(result: JamJoin): String? = when (result) {
        is JamJoin.Joined -> null
        JamJoin.Own -> r.getString(R.string.jam_own)
        JamJoin.Ended -> r.getString(R.string.jam_invite_ended)
    }

    fun jamFailure(e: Throwable, joining: Boolean): String = when (e) {
        is JamException.NoSyncServer -> r.getString(R.string.jam_no_sync_server)
        is JamException.InvalidInvite -> r.getString(R.string.jam_invalid_invite)
        is JamException.BrowserLan -> r.getString(R.string.jam_native_required)
        is JamException.Local -> e.reason
        is JamException.Request -> Failures.describe(e.error)
        else -> r.getString(if (joining) R.string.jam_join_failed else R.string.jam_failed)
    }

    fun jamAsked(title: String): String = r.getString(R.string.jam_asked, title.isolatedName())
    fun jamCall(call: dev.nori.music.ffi.JamCall): String = dev.nori.music.remote.jamCallWords(r, call)
    val homeClosedToGuests: String get() = r.getString(R.string.home_closed_to_guests)
    val homeOfflineOff: String get() = r.getString(R.string.home_offline_off)
    val offlineMode: String get() = r.getString(R.string.settings_offline_mode)
    val searchIsTheWayIn: String get() = r.getString(R.string.search_is_the_way_in)
    /** What repairing the app's damaged data did, said once. */
    fun repaired(repair: dev.nori.music.ffi.db.Repair): String {
        val done = r.getString(if (repair.saved) R.string.repair_done else R.string.repair_unsaved)
        if (repair.lost.isEmpty()) return done
        val lost = repair.lost.joinToString(", ") {
            r.getString(
                when (it) {
                    dev.nori.music.ffi.db.UserData.SETTINGS -> R.string.repair_lost_settings
                    dev.nori.music.ffi.db.UserData.SOUND_PROFILES -> R.string.repair_lost_sound_profiles
                    dev.nori.music.ffi.db.UserData.FAVORITES -> R.string.repair_lost_favorites
                    dev.nori.music.ffi.db.UserData.PLAYLISTS -> R.string.repair_lost_playlists
                    dev.nori.music.ffi.db.UserData.SEARCHES -> R.string.repair_lost_searches
                    dev.nori.music.ffi.db.UserData.HISTORY -> R.string.repair_lost_history
                    dev.nori.music.ffi.db.UserData.MIX_EXCLUSIONS -> R.string.repair_lost_mix_exclusions
                    dev.nori.music.ffi.db.UserData.UNSENT -> R.string.repair_lost_unsent
                    dev.nori.music.ffi.db.UserData.DOWNLOADS -> R.string.repair_lost_downloads
                    dev.nori.music.ffi.db.UserData.QUEUE -> R.string.repair_lost_queue
                },
            )
        }
        return r.getString(R.string.repair_lost, done, lost)
    }
    fun jamEnded(host: String?): String = host?.let { r.getString(R.string.jam_ended_by, it.isolatedName()) } ?: r.getString(R.string.jam_ended)
    val backInMixes: String get() = r.getString(R.string.said_back_in_mixes)
    val excludedFromMixes: String get() = r.getString(R.string.said_excluded_from_mixes)
    val serverDownloading: String get() = r.getString(R.string.said_server_downloading)
    val saidFailed: String get() = r.getString(R.string.said_failed)
    val nothingToPlay: String get() = r.getString(R.string.said_nothing_to_play)
    val noNewDownloads: String get() = r.getString(R.string.settings_download_none)
    fun downloadingSongs(n: Int): String = r.getQuantityString(R.plurals.said_downloading, n, n)
    fun downloadSubmission(result: DownloadSubmission): String? {
        val queued = result.accepted.takeIf { it > 0 }?.let(::downloadingSongs)
        val cause = result.failure ?: return queued
        val reason = when (cause) {
            is DownloadSourceUnavailable -> r.getString(R.string.download_source_unavailable)
            else -> Failures.known(cause) ?: r.getString(R.string.download_queue_failed)
        }
        return if (queued != null) r.getString(R.string.download_queue_partial, queued, reason) else reason
    }

    fun downloadFailure(failure: DownloadFailure?): String = when (failure) {
        DownloadFailure.Authentication -> r.getString(R.string.download_failure_authentication)
        DownloadFailure.Forbidden -> r.getString(R.string.download_failure_forbidden)
        DownloadFailure.NotFound -> r.getString(R.string.download_failure_not_found)
        DownloadFailure.Network -> r.getString(R.string.download_failure_network)
        DownloadFailure.Timeout -> r.getString(R.string.download_failure_timeout)
        DownloadFailure.Storage -> r.getString(R.string.download_failure_storage)
        is DownloadFailure.Http -> Failures.http(failure.status.toInt()) ?: note(Note.DOWNLOAD_FAILED)
        DownloadFailure.Other, null -> note(Note.DOWNLOAD_FAILED)
    }

    fun downloadsRemoved(n: Int): String = r.getQuantityString(R.plurals.said_downloads_removed, n, n)
    fun analysingDownloads(n: Int): String = r.getQuantityString(R.plurals.said_analysing_downloads, n, n)
    fun analysisOfferTitle(n: Int): String = r.getQuantityString(R.plurals.analysis_offer_title, n, n)
    fun analysisOfferWhy(reason: dev.nori.music.ffi.AnalysisReason): String = r.getString(when (reason) {
        dev.nori.music.ffi.AnalysisReason.TURNED_ON -> R.string.analysis_offer_turned_on
        dev.nori.music.ffi.AnalysisReason.CHANGED -> R.string.analysis_offer_changed
    })
    /** "About 5 min", "About 1 h 20 min": the core rounds the wait (`AnalysisOffer.minutes`). */
    fun analysisOfferMinutes(minutes: Int): String = when {
        minutes == 0 -> r.getString(R.string.analysis_offer_under_a_minute)
        minutes < 60 -> r.getString(R.string.analysis_offer_minutes, minutes)
        minutes % 60 == 0 -> r.getString(R.string.analysis_offer_hours, minutes / 60)
        else -> r.getString(R.string.analysis_offer_hours_minutes, minutes / 60, minutes % 60)
    }
    val analysisOfferTime: String = r.getString(R.string.analysis_offer_time)
    val analysisOfferBattery: String = r.getString(R.string.analysis_offer_battery)
    val analysisOfferBatteryCost: String = r.getString(R.string.analysis_offer_battery_cost)
    val analysisOfferCharging: String = r.getString(R.string.analysis_offer_charging)
    val analysisOfferYes: String = r.getString(R.string.analysis_offer_yes)
    val analysisOfferNo: String = r.getString(R.string.analysis_offer_no)
    fun autoeqApplied(name: String): String = r.getString(R.string.autoeq_applied, name.isolatedName())
    fun deleteNamed(name: String): String = r.getString(R.string.delete_named, name.isolatedName())
    fun deleteQuestion(name: String): String = r.getString(R.string.delete_question, name.isolatedName())
    val cannotBeUndone: String get() = r.getString(R.string.cannot_be_undone)

    /** Stopping every download: its title, and what it does to [unfinished] songs. */
    val stopAllTitle: String get() = r.getString(R.string.stop_all_title)
    val discardChanges: String get() = r.getString(R.string.discard_changes)
    val discard: String get() = r.getString(R.string.discard)
    val keepEditing: String get() = r.getString(R.string.keep_editing)
    fun stopAllText(unfinished: Int): String = r.getQuantityString(R.plurals.stop_all_text, unfinished, unfinished)
    /** "34 of 412": the song in flight of the batch's. */
    fun downloadPosition(position: Int, total: Int): String = r.getString(R.string.download_position, position, total)
    fun downloadsToGo(n: Int): String = r.getString(R.string.downloads_to_go, n)
    fun downloadsFailedCount(n: Int): String = r.getString(dev.nori.music.core.R.string.downloads_failed, n)
    /** Under a list cut short: "380 more". */
    fun downloadsMore(n: Int): String = r.getQuantityString(R.plurals.downloads_more, n, n)
    fun downloadAskTitle(songs: Int): String = r.getQuantityString(R.plurals.download_ask_title, songs, songs)
    /** What [ask]'s songs take and the room for them, then, [mobile], that they come over mobile data. */
    fun downloadAskText(ask: dev.nori.music.ffi.transfers.DownloadAsk?, mobile: Boolean): String {
        val size = ask?.let { a ->
            val bytes = dev.nori.music.text.Fmt.bytes(a.bytes.toLong())
            val free = a.freeBytes?.let { dev.nori.music.text.Fmt.bytes(it.toLong()) }
            when {
                free == null -> r.getString(R.string.download_ask_size, bytes)
                a.fits -> r.getString(R.string.download_ask_free, bytes, free)
                else -> r.getString(R.string.download_ask_full, bytes, free)
            }
        }
        val data = if (mobile) r.getString(if (ask == null) R.string.download_mobile_text else R.string.download_ask_mobile) else null
        return listOfNotNull(size, data).joinToString(" ")
    }
    val shareLastsLabel: String get() = r.getString(R.string.share_lasts)
    fun shareLasts(l: dev.nori.music.ffi.ShareLasts): String = r.getString(
        when (l) {
            dev.nori.music.ffi.ShareLasts.DAY -> R.string.share_day
            dev.nori.music.ffi.ShareLasts.WEEK -> R.string.share_week
            dev.nori.music.ffi.ShareLasts.MONTH -> R.string.share_month
            dev.nori.music.ffi.ShareLasts.YEAR -> R.string.share_year
        },
    )
    val shareDownloads: String get() = r.getString(R.string.share_downloads)
    val shareLinkButton: String get() = r.getString(R.string.share_link_button)
    val openInNori: String get() = r.getString(R.string.share_in_nori)
    /** A nori link opened to what this library does not hold; [sharedInBrowser] when its public link opened instead. */
    fun sharedElsewhere(name: String): String = r.getString(R.string.shared_elsewhere, name.isolatedName())
    fun sharedInBrowser(name: String): String = r.getString(R.string.shared_in_browser, name.isolatedName())
    fun removeDownloadsTitle(n: Int): String = r.getQuantityString(R.plurals.remove_downloads_title, n, n)
    fun removeDownloadsText(n: Int): String = r.getQuantityString(R.plurals.remove_downloads_text, n, n)

    fun note(n: Note): String = r.getString(n.id)

    // ---- the equalizer ----

    val autoPreamp: String = r.getString(R.string.eq_auto_preamp)
    /** The pre-amp in effect: "-3.5 dB". */
    fun preamp(db: Float): String = r.getString(R.string.settings_db, Fmt.signedDb(db))
    /** "centre", "L 30%", "R 5%". */
    fun balance(balance: Float): String = when {
        balance == 0f -> r.getString(R.string.eq_balance_centre)
        else -> r.getString(if (balance < 0f) R.string.eq_balance_left else R.string.eq_balance_right, Fmt.fixed((kotlin.math.abs(balance) * 100f).toDouble(), 0))
    }
    /** "Ceiling -1.0 dB". */
    fun ceiling(db: Float): String = r.getString(R.string.eq_ceiling, Fmt.fixed(db.toDouble(), 1))
    /** What the limiter is pulling back right now, or that it is not: "−2.3 dB", "not clipping". */
    /** What the compressor is taking off right now, or that it is resting: "Compressing 3.2 dB". */
    fun compression(db: Float): String =
        if (db > 0.05f) r.getString(R.string.eq_compressing, Fmt.fixed(db.toDouble(), 1)) else r.getString(R.string.eq_not_compressing)
    fun reduction(db: Float): String =
        if (db > 0.05f) r.getString(R.string.eq_reduction, Fmt.fixed(db.toDouble(), 1)) else r.getString(R.string.eq_not_clipping)
    fun hzTitle(freq: Float): String {
        val places = if (freq < 100f && freq % 1f != 0f) 1 else 0
        return r.getString(R.string.eq_hz_title, Fmt.fixed(freq.toDouble(), places))
    }
    /** "Slope 0.71" for a shelf given by its slope, "Q 1.41" for the rest. */
    /** What a band's width is called in its editor: a shelf's slope, or Q. */
    fun widthName(slope: Boolean): String = if (slope) slopeName else qName
    private val slopeName: String = r.getString(R.string.eq_slope_name)
    private val qName: String = r.getString(R.string.eq_q_name)
    /** A band's label: its frequency and a mark for its channel or kind (the core's `band_mark`). */
    fun band(freq: Float, mark: BandMark): String {
        val hz = hzTitle(freq)
        return when (mark) {
            BandMark.NONE -> hz
            BandMark.LEFT -> r.getString(R.string.eq_band_left, hz)
            BandMark.RIGHT -> r.getString(R.string.eq_band_right, hz)
            BandMark.LOW_SHELF -> "$hz ↙"
            BandMark.HIGH_SHELF -> "$hz ↗"
            BandMark.NO_GAIN -> "$hz ∿"
        }
    }

    // ---- listening stats ----

    /** A time range on the listening page. */
    fun statsPeriod(p: StatsPeriod): String = r.getString(
        when (p) {
            StatsPeriod.WEEK -> R.string.stats_week
            StatsPeriod.MONTH -> R.string.stats_month
            StatsPeriod.YEAR -> R.string.stats_year
            StatsPeriod.ALL_TIME -> R.string.stats_all_time
        },
    )
    /** Whose plays the stats can count, as the source selector names it. */
    fun statsSource(s: StatsSource): String = r.getString(
        when (s) {
            StatsSource.DEVICE -> R.string.stats_this_device
            StatsSource.SERVER_ACCOUNT -> R.string.stats_all_devices
        },
    )
    fun statsPlays(n: UInt): String {
        val counts = java.text.NumberFormat.getIntegerInstance(resources.configuration.locales[0])
        return r.getQuantityString(R.plurals.stats_plays, n.toInt(), counts.format(n.toLong()))
    }

    private val listeningUnits by lazy {
        MeasureFormat.getInstance(r.configuration.locales[0], MeasureFormat.FormatWidth.NARROW)
    }

    fun statsDuration(ms: Long, estimated: Boolean): String {
        if (estimated && ms <= 0) return ""
        val minutes = ms / 60_000
        val duration = when {
            minutes == 0L -> listeningUnits.formatMeasures(Measure(ms / 1000, MeasureUnit.SECOND))
            minutes < 60 -> listeningUnits.formatMeasures(Measure(minutes, MeasureUnit.MINUTE))
            minutes % 60 == 0L -> listeningUnits.formatMeasures(Measure(minutes / 60, MeasureUnit.HOUR))
            else -> listeningUnits.formatMeasures(Measure(minutes / 60, MeasureUnit.HOUR), Measure(minutes % 60, MeasureUnit.MINUTE))
        }
        return if (estimated) "≈$duration" else duration
    }

    fun statsTime(p: StatsPage): String? = statsDuration(p.stats.listenedMs, p.source == StatsSource.SERVER_ACCOUNT)
        .takeIf { it.isNotEmpty() }?.let { r.getString(R.string.stats_time, it) }

    /** What the server account's figures are, or why they are missing or old. */
    fun statsServerNote(h: ServerHistory?): String = r.getString(
        when (h) {
            ServerHistory.RECENT -> R.string.stats_server_recent
            ServerHistory.SIGN_IN_REQUIRED -> R.string.stats_server_sign_in
            ServerHistory.UNSUPPORTED -> R.string.stats_server_unsupported
            ServerHistory.FAILED -> R.string.stats_server_failed
            ServerHistory.UNREACHED -> R.string.stats_server_unreached
            ServerHistory.UNAVAILABLE -> R.string.stats_server_unavailable
            ServerHistory.CURRENT, null -> R.string.stats_server_since
        },
    )
    fun statsHour(hour: Int): String = r.getString(R.string.stats_habit, hour)
    fun statsDay(day: Int): String = r.getString(R.string.stats_day, r.getStringArray(R.array.stats_weekdays)[day])

    fun statsCount(t: dev.nori.music.ffi.library.StatTile): String {
        val n = t.value.toInt()
        return when (t.kind) {
            StatKind.SONGS -> songs(n)
            StatKind.ARTISTS -> r.getQuantityString(R.plurals.stat_artists, n, n)
            StatKind.ALBUMS -> albums(n)
            StatKind.SKIPS -> r.getQuantityString(R.plurals.stat_skips, n, n)
            StatKind.ACTIVE_DAYS -> r.getQuantityString(R.plurals.stat_active_days, n, n)
            StatKind.DAY_STREAK -> r.getQuantityString(R.plurals.stat_day_streak, n, n)
        }
    }

    // ---- about ----

    /** What About says this build is made of, one line each, and all of it together for a bug report. */
    class AboutFacts(val title: String, val build: String, val playback: String, val library: String, val automix: String, val ui: String, val report: String)

    /**
     * About's facts for the app [version], from [versions] as the build writes them ("media3=1.8.0;
     * okhttp=5.1.0;...", an empty value for one it could not read), a [debug] build or not, its commit
     * [sha] (blank outside a checkout), the first [abi] the phone runs and its Android [release] and [sdk].
     */
    fun about(version: String, versions: String, debug: Boolean, sha: String, abi: String?, release: String, sdk: Int): AboutFacts {
        val known = versions.split(';').mapNotNull { p -> p.indexOf('=').takeIf { it >= 0 }?.let { p.substring(0, it) to p.substring(it + 1) } }
            .filter { (_, v) -> '=' !in v && v.isNotBlank() }
        fun v(name: String) = known.firstOrNull { it.first == name }?.let { " ${it.second}" }.orEmpty()
        val build = r.getString(
            R.string.about_build, r.getString(if (debug) R.string.about_debug else R.string.about_release),
            sha.ifBlank { r.getString(R.string.about_no_commit) }, abi ?: r.getString(R.string.about_unknown_abi), release, sdk,
        )
        val playback = r.getString(R.string.about_playback, v("media3"), v("okhttp"))
        val library = r.getString(R.string.about_library, v("rusqlite"), v("uniffi"))
        val automix = r.getString(R.string.about_automix, v("rustfft"))
        val ui = r.getString(R.string.about_ui, v("composeBom"))
        val title = r.getString(R.string.about_title, version)
        return AboutFacts(title, build, playback, library, automix, ui, r.getString(R.string.about_report, title, build, playback, library, automix, ui))
    }


    // Home: the Continue card and the mix cards.
    val continueLabel: String = r.getString(R.string.continue_label)
    val resume: String = r.getString(R.string.resume)
    fun offerPlace(artist: String, at: Int, of: Int): String = r.getString(R.string.offer_place, artist.isolatedName(), at, of)

    companion object {
        /** Counts up to this are made once and kept. */
        private const val COUNTS = 512

        private val revision = androidx.compose.runtime.mutableIntStateOf(0)
        @Volatile private var res: Resources? = null
        private var locales: android.os.LocaleList? = null
        @Volatile private var made: Say? = null

        /**
         * The app's resources, once at start and again when the locale changes: the words are read anew. A
         * turned screen or a new theme brings new resources with the same words, and everything reading them
         * stays as it is: Compose crashes when a word read in the `semantics` of a Material button moves
         * while its row is kept for reuse off a list ("visitAncestors called on an unattached node"). For the
         * same reason a `semantics` block is given its words, never reads `say`.
         */
        fun use(r: Resources) {
            // Kept apart: the app's own resources change in place.
            val now = r.configuration.locales
            if (locales == now) return
            locales = now
            res = r
            made = null
            revision.intValue++
        }

        /** The words in the app's locale now. */
        val current: Say get() {
            revision.intValue
            return made ?: Say(checkNotNull(res) { "Say.use was not called" }).also { made = it }
        }
    }
}

/** The empty-list, failure and help lines around the app, by where they are shown. */
enum class Note(val id: Int) {
    /** No index yet: the songs and decades lists. */
    NO_INDEX(R.string.note_no_index),
    NO_PLAYLISTS(R.string.note_no_playlists),
    NOTHING_KEPT(R.string.note_nothing_kept),
    NO_ALBUMS(R.string.note_no_albums),
    NO_ARTISTS(R.string.note_no_artists),
    NO_SONGS(R.string.note_no_songs),
    NO_STATIONS(R.string.note_no_stations),
    NOTHING_DOWNLOADED(R.string.note_nothing_downloaded),
    NO_DOWNLOADS(R.string.note_no_downloads),
    NO_DOWNLOADS_HELP(R.string.note_no_downloads_help),
    DOWNLOAD_FAILED(R.string.note_download_failed),
    NO_FAVOURITE_SONGS(R.string.note_no_favourite_songs),
    NO_FAVOURITE_ALBUMS(R.string.note_no_favourite_albums),
    NOTHING_TO_MIX(R.string.note_nothing_to_mix),
    SMART_HELP(R.string.note_smart_help),
    NO_HISTORY(R.string.note_no_history),
    NOTHING_FOUND(R.string.note_nothing_found),
    /** Over the reason, where a page could not be read. */
    COULD_NOT_LOAD(R.string.note_could_not_load),
}
