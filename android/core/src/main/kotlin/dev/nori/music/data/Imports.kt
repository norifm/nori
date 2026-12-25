package dev.nori.music.data

import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import dev.nori.music.AppLanguage
import dev.nori.music.Nori
import dev.nori.music.NoriLog
import dev.nori.music.core.R
import dev.nori.music.caught
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.LinkRead
import dev.nori.music.ffi.library.ImportAsk
import dev.nori.music.ffi.library.ImportList
import dev.nori.music.ffi.library.ImportPick
import dev.nori.music.ffi.library.importSecondsLeft
import dev.nori.music.ffi.model.M3uEntry
import dev.nori.music.ffi.model.Playlist
import dev.nori.music.ffi.model.Song
import dev.nori.music.net.lifted
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Where an import's songs come from: a link the core reads, or a list a picked file held; or the songs a
 * sync of an imported [Missed.playlist] could not find ([Missed.asked]), to choose songs for.
 */
sealed interface ImportSource {
    data class Link(val link: String) : ImportSource
    data class Of(val list: ImportList) : ImportSource
    data class Missed(val playlist: Playlist, val asked: List<ImportAsk>) : ImportSource
}

/**
 * The list under review: its songs as named, what each became, whether Spotify gave only part of it
 * ([cut]), and about how many seconds looking for the rest takes ([secondsLeft], `m3u::import_seconds_left`).
 */
data class ImportReview(val list: ImportList, val picks: List<ImportPick>, val cut: Boolean, val secondsLeft: Int? = null) {
    val looked: Int get() = picks.count { it != ImportPick.Looking }
    val matching: Boolean get() = looked < picks.size
    val chosen: List<Song> get() = picks.mapNotNull { (it as? ImportPick.Found)?.song }
}

/** An import: its list being read, under review, or not read. */
sealed interface ImportState {
    data object Reading : ImportState
    data class Review(val review: ImportReview) : ImportState
    data object NotAList : ImportState
    data object Unreadable : ImportState
    data class Failed(val error: Exception) : ImportState
}

/**
 * The import under way, kept apart from any screen so its songs go on being looked for, a page at a time
 * (`Client::playlist_link_match`), while the app is away: a notification shows how far it is ([ImportService]
 * holds the app meanwhile), and one says it is ready when it ends with the app out of sight.
 */
class Imports(private val context: Context, private val language: AppLanguage, private val clientOf: () -> Client) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main + caught)
    private val _state = MutableStateFlow<Pair<ImportSource, ImportState>?>(null)
    /** The import open and what became of it; null when there is none. */
    val state: StateFlow<Pair<ImportSource, ImportState>?> = _state.asStateFlow()
    private var job: Job? = null
    private val _failures = kotlinx.coroutines.flow.MutableSharedFlow<Exception>(extraBufferCapacity = 1)
    /** Why the looking ended before every song was looked for, those found kept. */
    val failures: kotlinx.coroutines.flow.SharedFlow<Exception> = _failures

    /** Opens the import of [source] in place of any other; the one open already stays as it is. */
    fun open(source: ImportSource) {
        if (_state.value?.first == source) return
        job?.cancel()
        if (source is ImportSource.Missed) {
            val list = ImportList(source.playlist.name, source.asked.map { it.entry })
            _state.value = source to ImportState.Review(ImportReview(list, source.asked.map { ImportPick.Missing }, cut = false))
            return
        }
        _state.value = source to ImportState.Reading
        job = scope.launch {
            try {
                val (list, cut) = when (source) {
                    is ImportSource.Of -> source.list to false
                    is ImportSource.Missed -> return@launch
                    is ImportSource.Link -> when (val read = withContext(Dispatchers.IO) { lifted { clientOf().playlistLinkRead(source.link) } }) {
                        LinkRead.NotAList -> return@launch show(ImportState.NotAList)
                        LinkRead.Unreadable -> return@launch show(ImportState.Unreadable)
                        is LinkRead.List -> read.list to read.cut
                    }
                }
                val started = SystemClock.elapsedRealtime()
                show(ImportState.Review(ImportReview(list, list.songs.map { ImportPick.Looking }, cut)))
                ImportService.start(context)
                var from: UInt? = 0u
                while (from != null) {
                    val at = from
                    val page = withContext(Dispatchers.IO) { lifted { clientOf().playlistLinkMatch(list.songs, at) } }
                    edit { picks -> page.found.forEachIndexed { i, s -> picks[at.toInt() + i] = s?.let(ImportPick::Found) ?: ImportPick.Missing } }
                    review()?.let { r ->
                        val left = importSecondsLeft(r.looked.toUInt(), r.picks.size.toUInt(), (SystemClock.elapsedRealtime() - started).toULong())
                        reviewed { it.copy(secondsLeft = left?.toInt()) }
                    }
                    from = page.next
                }
                ended(review())
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                NoriLog.w("import", e)
                // What was found and chosen stays; the rest is as good as not found.
                if ((review()?.looked ?: 0) == 0) { show(ImportState.Failed(e)); return@launch ended(null) }
                _failures.tryEmit(e)
                edit { picks -> picks.replaceAll { if (it == ImportPick.Looking) ImportPick.Missing else it } }
                ended(review())
            }
        }
    }

    /** What may stand in for [entry]'s song, searched by [query] (`Client::playlist_import_candidates`). */
    suspend fun candidates(entry: M3uEntry, query: String): List<Song> =
        withContext(Dispatchers.IO) { lifted { clientOf().playlistImportCandidates(entry, query) } }

    /** Row [index] takes [song], or is left out. */
    fun choose(index: Int, song: Song?) = edit { it[index] = song?.let(ImportPick::Found) ?: ImportPick.LeftOut }

    private val _sending = MutableStateFlow<ImportSource?>(null)
    /** The import whose playlist is being made, or its songs added: it is not sent twice. */
    val sending: StateFlow<ImportSource?> = _sending.asStateFlow()

    /** The import open is sent now; null when it is already, or none is open. */
    fun sends(): ImportSource? = _state.value?.first?.takeIf { _sending.value == null }?.also { _sending.value = it }

    /** Import [source] was sent: [done], it is over, unless another was opened since. */
    fun sent(source: ImportSource, done: Boolean) {
        _sending.value = null
        if (done && _state.value?.first == source) close()
    }

    /** The import is over (made a playlist, or given up): it stops, and its notifications go. */
    fun close() {
        job?.cancel()
        _state.value = null
        ImportService.stop(context)
        notices().cancel(PROGRESS_NOTIFICATION)
        notices().cancel(READY_NOTIFICATION)
    }

    private fun show(state: ImportState) = _state.update { it?.copy(second = state) }

    private fun review(): ImportReview? = (_state.value?.second as? ImportState.Review)?.review

    private fun reviewed(change: (ImportReview) -> ImportReview) {
        _state.update { open ->
            val r = (open?.second as? ImportState.Review)?.review ?: return@update open
            open.copy(second = ImportState.Review(change(r)))
        }
        review()?.takeIf { it.matching }?.let { notices().notify(PROGRESS_NOTIFICATION, progress(it)) }
    }

    private fun edit(change: (MutableList<ImportPick>) -> Unit) = reviewed { it.copy(picks = it.picks.toMutableList().also(change)) }

    /** Matching ended: the service goes, and with the app out of sight a notification says the list is ready. */
    private fun ended(review: ImportReview?) {
        ImportService.stop(context)
        notices().cancel(PROGRESS_NOTIFICATION)
        if (review == null || inSight()) return
        val res = language.words
        val n = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.car_playlists)
            .setContentTitle(res.getString(R.string.import_ready, name(review.list)))
            .setContentText(res.getString(R.string.import_ready_found, review.chosen.size, review.picks.size))
            .setContentIntent(openImport(context))
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_STATUS)
            .build()
        runCatching { notices().notify(READY_NOTIFICATION, n) }
    }

    /** Matching under way: the list's name, how far it is, and about how long the rest takes. */
    internal fun progress(review: ImportReview?): Notification {
        val res = language.words
        // Its channel first: the service shows it before anything else is posted on it.
        notices()
        val b = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.car_playlists)
            .setContentIntent(openImport(context))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setShowWhen(false)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
        if (review == null) return b.setContentTitle(res.getString(R.string.import_matching_title)).build()
        val (looked, total) = review.looked to review.picks.size
        val left = StringBuilder().also { dev.nori.music.downloads.appendEta(res, it, review.secondsLeft?.toLong() ?: -1) }
        return b.setContentTitle(res.getString(R.string.import_matching, name(review.list)))
            .setContentText(res.getString(R.string.notice_chip_of, looked, total))
            .setSubText(left.toString().ifEmpty { null })
            .setStyle(NotificationCompat.ProgressStyle().setProgressSegments(listOf(NotificationCompat.ProgressStyle.Segment(total.coerceAtLeast(1)))).setProgress(looked))
            .setRequestPromotedOngoing(true)
            .setShortCriticalText(res.getString(R.string.notice_chip_percent, if (total > 0) looked * 100 / total else 0))
            .addAction(R.drawable.ic_stat_cancel, res.getString(R.string.notice_cancel), ImportService.cancel(context))
            .build()
    }

    /** The list's name; a Spotify data export's liked songs have none. */
    private fun name(list: ImportList) = list.name ?: language.words.getString(R.string.import_liked_songs)

    private fun notices(): NotificationManager {
        val nm = context.getSystemService(NotificationManager::class.java)
        if (nm.getNotificationChannel(CHANNEL) == null) {
            nm.createNotificationChannel(NotificationChannel(CHANNEL, language.words.getString(R.string.import_channel), NotificationManager.IMPORTANCE_LOW))
        }
        return nm
    }

    /** Whether the app is on screen, where the review page itself shows the import ended; a foreground service alone is not. */
    private fun inSight(): Boolean {
        val state = ActivityManager.RunningAppProcessInfo().also(ActivityManager::getMyMemoryState)
        return state.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND ||
            state.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_VISIBLE
    }

    internal companion object {
        const val PROGRESS_NOTIFICATION = 7301
        const val READY_NOTIFICATION = 7302
        const val CHANNEL = "imports"
    }
}

/** Asks the app to open on the import under way. The activity answers it; the core only names it. */
const val ACTION_OPEN_IMPORT = "dev.nori.music.OPEN_IMPORT"

/** Where a tap on an import's notification goes: the launcher activity, asked to show the import. */
private fun openImport(context: Context): PendingIntent? {
    val launcher = context.packageManager.getLaunchIntentForPackage(context.packageName)?.component ?: return null
    val intent = Intent(ACTION_OPEN_IMPORT).setComponent(launcher).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    return PendingIntent.getActivity(context, 3, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
}

/** Holds the app while an import's songs are looked for, its notification [Imports.progress]'s. */
class ImportService : Service() {
    override fun attachBaseContext(base: Context) = super.attachBaseContext(Nori.get(base).language.around(base))

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val imports = Nori.get(this).imports
        if (intent?.action == ACTION_CANCEL) {
            imports.close()
            return START_NOT_STICKY
        }
        val review = (imports.state.value?.second as? ImportState.Review)?.review
        val shown = runCatching {
            ServiceCompat.startForeground(this, Imports.PROGRESS_NOTIFICATION, imports.progress(review), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        }
        coming = false
        // Android may refuse it (the app started it from out of sight): the import goes on while the app lives.
        shown.onFailure { NoriLog.w("import: no foreground service", it) }
        if (shown.isFailure || over) stopSelf()
        return START_NOT_STICKY
    }

    /** Android 15 gives such a service some hours a day, then ends the app unless it stops; the import goes on while the app lives. */
    override fun onTimeout(startId: Int, fgsType: Int) = stopSelf()

    override fun onDestroy() {
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    companion object {
        /** The notification's Cancel: the import stops and is gone. */
        private const val ACTION_CANCEL = "dev.nori.music.CANCEL_IMPORT"

        internal fun cancel(context: Context): PendingIntent = PendingIntent.getService(
            context, 4, Intent(context, ImportService::class.java).setAction(ACTION_CANCEL),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        /** Asked for and not in the foreground yet: Android ends an app that stops it now, so it stops itself once there ([over]). Main thread. */
        private var coming = false
        private var over = false

        fun start(context: Context) {
            over = false
            coming = runCatching { context.startForegroundService(Intent(context, ImportService::class.java)) }
                .onFailure { NoriLog.w("import: could not start its service", it) }.isSuccess
        }

        fun stop(context: Context) {
            if (coming) over = true else context.stopService(Intent(context, ImportService::class.java))
        }
    }
}
