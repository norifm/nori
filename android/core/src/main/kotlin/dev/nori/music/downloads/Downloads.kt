package dev.nori.music.downloads

import android.app.Notification
import dalvik.annotation.optimization.FastNative
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Resources
import android.net.Network
import android.net.Uri
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.media3.common.util.NotificationUtil
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.PlaybackException
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.cache.Cache.CacheException
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.exoplayer.offline.DefaultDownloadIndex
import androidx.media3.exoplayer.offline.DefaultDownloaderFactory
import androidx.media3.exoplayer.offline.Download
import androidx.media3.exoplayer.offline.DownloadManager
import androidx.media3.exoplayer.offline.DownloadRequest
import androidx.media3.exoplayer.offline.DownloadService
import androidx.media3.exoplayer.offline.Downloader
import androidx.media3.exoplayer.offline.DownloaderFactory
import androidx.media3.exoplayer.scheduler.Requirements
import androidx.media3.exoplayer.scheduler.Scheduler
import dalvik.annotation.optimization.CriticalNative
import dev.nori.music.Nori
import dev.nori.music.text.isolatedName
import dev.nori.music.SafeHandler
import dev.nori.music.core.R
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.Core
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import dev.nori.music.ffi.transfers.DownloadFailure
import dev.nori.music.ffi.transfers.DownloadKnown
import dev.nori.music.ffi.transfers.DownloadQueued
import dev.nori.music.ffi.transfers.KeptChange
import dev.nori.music.ffi.transfers.NoticeKind
import dev.nori.music.ffi.transfers.SummaryText
import dev.nori.music.ffi.transfers.SummaryTitle
import dev.nori.music.ffi.transfers.downloadOwner
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.model.itemKeyTexts
import dev.nori.music.ffi.model.itemKeysOf
import dev.nori.music.data.key
import dev.nori.music.playback.MediaSources
import dev.nori.music.settings.Settings
import dev.nori.music.text.Fmt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.StateFlow
import java.io.File
import java.net.SocketTimeoutException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/**
 * The downloads table as the screens read it: how many songs are downloaded and how many are still to
 * come, and whether one song is either - asked of the core's memory of the table, not copied here, so a
 * song finishing costs the same with ten downloads as with ten thousand. A new value whenever the table
 * changes. The songs themselves are only read when something asks for them, off the main thread.
 */
class DownloadState internal constructor(
    val doneCount: Int = 0,
    val pendingCount: Int = 0,
    /** Whose table this is: each core counts its own [version]s. */
    private val core: Core? = null,
    private val version: Long = 0,
    private val songs: (Boolean) -> List<Song> = { emptyList() },
    private val ids: (Boolean) -> List<ItemKey> = { emptyList() },
) {
    val doneIds: Set<ItemKey> = Membership(DownloadsJni.DONE, doneCount)
    val pendingIds: Set<ItemKey> = Membership(DownloadsJni.PENDING, pendingCount)

    /** Every downloaded song, newest first: read from the core the first time it is asked, never on the main thread. */
    val done: List<Song> by lazy { songs(true) }
    /** Every song still to download, newest first; read as [done] is. */
    val pending: List<Song> by lazy { songs(false) }

    override fun equals(other: Any?) = other is DownloadState && other.core === core && other.version == version
    override fun hashCode() = version.hashCode()

    /**
     * One side of the table as a set: a lookup is one question to the core. Equal only to itself, so
     * nothing compares two of them song by song; a change to the table is a new [DownloadState].
     */
    private inner class Membership(private val kind: Int, override val size: Int) : AbstractSet<ItemKey>() {
        override fun contains(element: ItemKey) = size > 0 && DownloadsJni.held(DownloadsJni.h, element.source, element.id) == kind
        override fun iterator() = ids(kind == DownloadsJni.DONE).iterator()
        override fun equals(other: Any?) = this === other
        override fun hashCode() = System.identityHashCode(this)
    }
}

/** The number sent to the download manager and any failure that stopped or limited submission. */
data class DownloadSubmission(val accepted: Int, val failure: Exception? = null)

sealed interface DownloadMove {
    data class Running(val progress: Float) : DownloadMove
    data object Failed : DownloadMove
    data object LocationFailed : DownloadMove
}

class DownloadSourceUnavailable : Exception()

/**
 * media3 moves and stores the bytes; the index in Rust remembers what each file is.
 *
 * media3 keeps its own queue in [DefaultDownloadIndex], which outlives the process: a force stop
 * mid-download leaves it saying "queued" for every song that had not finished. Everything this class
 * shows - the marks, the batch the notification counts - is rebuilt from that queue and from what the
 * manager reports, never kept only in memory, and the service is started again at launch whenever the
 * index says something is unfinished (see [resume]).
 */
@UnstableApi
class Downloads(
    private val context: Context,
    /** The words of its notifications, in the app's language. */
    private val language: dev.nori.music.AppLanguage,
    private val coreOf: () -> Core,
    private val clientOf: () -> Client,
    /** The core when the profile is open, else null: what the main thread asks ([dev.nori.music.Nori.coreNow]). */
    private val coreNow: () -> Core?,
    private val analyses: () -> Long,
    lazySources: Lazy<MediaSources>,
    private val settings: Settings,
    /** The process's watch on the default network ([dev.nori.music.net.Http.watch]). */
    private val watch: () -> dev.nori.music.net.NetworkWatch<Network, android.net.NetworkCapabilities>,
) {
    private val core get() = coreOf()
    /** Follows the core's processing marks ([watchMarks]). */
    private val watcher = CoroutineScope(SupervisorJob() + Dispatchers.IO + dev.nori.music.caught)
    private val sources by lazySources
    /** The index's bookkeeping. Downloads never run here: see [TrackedDownloaders]. */
    private val io = Executors.newFixedThreadPool(2)
    /**
     * Fetches the downloads' covers, which can take minutes: apart from [io], whose work marks and removes songs,
     * and one pass at a time, as one that read the downloads before another's change would let go of its covers.
     */
    private val covering = Executors.newSingleThreadExecutor()
    /** A pass over the covers waits already, and will see what is downloaded by then. */
    private val coversDue = java.util.concurrent.atomic.AtomicBoolean()
    private val main = SafeHandler()
    private val _state = MutableStateFlow(DownloadState())
    val state: StateFlow<DownloadState> = _state

    private val _marks = MutableStateFlow<Map<ItemKey, DownloadMark>>(emptyMap())
    /**
     * The songs this session's downloads are doing something with: downloading, failed, or finished
     * lately. A pending song with no mark is waiting its turn. It changes when a download changes phase,
     * never with its progress, which each mark carries in a flow of its own - so a list watching this
     * map is not redrawn per percent. The phases and the bookkeeping are the core's
     * (crates/transfers/src/transfers.rs); this mirrors them for the screens.
     */
    val marks: StateFlow<Map<ItemKey, DownloadMark>> = _marks

    /** Each marked song's progress, 0..1 or negative while its size is unknown. */
    private val progress = ConcurrentHashMap<ItemKey, MutableStateFlow<Float>>()

    private fun progressOf(id: ItemKey) = progress.getOrPut(id) { MutableStateFlow(DownloadsJni.startFraction(DownloadsJni.h, id.source, id.id)) }

    /**
     * media3's network requirement waits for a network Android validated as reaching the internet, which a
     * home network with only the music server never is. A download needs only the server, as streaming
     * does: the requirement stands only while there is no network at all, so media3 still waits then (its
     * service staying, its notification saying so) and starts on any network. The default network is the
     * one requests go through; following it reports the one already up at once.
     */
    private val network = object : dev.nori.music.net.NetworkWatch.Follower<Network, android.net.NetworkCapabilities> {
        var current: Network? = null

        override fun available(network: Network) {
            main.post {
                if (following != true) return@post
                current = network
                manager.requirements = Requirements(0)
            }
        }

        override fun lost(network: Network) {
            main.post {
                if (following != true || network != current) return@post
                current = null
                manager.requirements = Requirements(Requirements.NETWORK)
            }
        }
    }

    /** Whether [network] follows the network now; null until the manager first says what it holds. Main thread. */
    private var following: Boolean? = null

    /** The downloads that need the network, from the moment each is added. Main thread. */
    private val needs = NetworkNeed()

    /**
     * The network is followed only while a download waits or runs, or was just added. Otherwise nothing
     * waits for it, and the requirement is left off, so media3 holds no watch of its own either. Main thread.
     */
    private fun followWhileBusy(m: DownloadManager) {
        val busy = needs.busy(m.currentDownloads.map { it.state })
        if (busy == following) return
        following = busy
        if (busy) {
            m.requirements = Requirements(Requirements.NETWORK)
            watch().follow(network)
        } else {
            watch().leave(network)
            network.current = null
            m.requirements = Requirements(0)
        }
    }

    /** The songs still to be handed to media3, and the opening they belong to. Main thread. */
    private var waitingFor: DownloadOpening<Core>? = null
    private var claimedFor: DownloadOpening<Core>? = null
    private val waiting = Feed<ItemKey>(needs, active = ::activeNames)

    private fun activeNames(): Sequence<String> =
        manager.currentDownloads.asSequence().filter { it.stopReason == Download.STOP_REASON_NONE }.map { it.request.id }

    // A stop can arrive between switching away and the next opening resetting the waiting songs.
    private fun currentFeed() = waitingFor?.takeIf { it === DownloadsJni.opening && it.core === coreNow() }

    // Reconciliation can post lost songs before opened() claims an already initialized manager.
    private fun nextBatch(): List<ItemKey> =
        if (claimedFor === waitingFor && manager.isInitialized) waiting.next() else emptyList()

    /** Hands media3 the next of [waiting] once it runs low. Main thread. */
    private fun feed() {
        val h = currentFeed()?.handle ?: return
        val next = nextBatch()
        if (next.isEmpty()) return
        io.execute {
            // Made here: their addresses are the client's, which the main thread does not ask.
            val made = runCatching { requests(next) }.onFailure { Log.w(TAG, "could not ask for ${next.size} songs", it); resumed = false }.getOrDefault(emptyList())
            main.post {
                if (h != currentFeed()?.handle) return@post
                waiting.made(next)
                runCatching {
                    if (manager.isIdle) DownloadService.start(context, DownloadWorker::class.java)
                    hand(made)
                }.onFailure { Log.w(TAG, "could not go on with the downloads", it); resumed = false }
                feed()
            }
        }
    }

    /** Adds [made] to media3's queue, but for songs taken out meanwhile. Main thread. */
    private fun hand(made: List<Pair<ItemKey, DownloadRequest>>) {
        for ((id, request) in made) {
            if (DownloadsJni.held(DownloadsJni.h, id.source, id.id) != DownloadsJni.PENDING) continue
            add(request)
            unmark(listOf(id))
        }
    }

    /** Counts [ids] into the batch, as media3 will say each queued: those that wait are part of it. Off the main thread. */
    private fun counted(ids: List<ItemKey>, h: Long = DownloadsJni.h) {
        var flags = 0
        for (id in ids) flags = flags or DownloadsJni.followed(h, id.source, id.id, Download.STATE_QUEUED, SystemClock.elapsedRealtime())
        if (flags == 0) return
        main.post {
            if (flags and DownloadsJni.NEW_BATCH != 0) cancelResult()
            if (flags and DownloadsJni.MARKS != 0) refreshMarks()
        }
    }

    /** Takes [ids], which media3 was never handed, out of the batch: it says nothing of them. */
    private fun uncounted(ids: List<ItemKey>, h: Long = DownloadsJni.h) {
        var flags = 0
        for (id in ids) flags = flags or DownloadsJni.removed(h, id.source, id.id)
        main.post {
            if (flags and DownloadsJni.MARKS != 0) refreshMarks()
            if (flags and DownloadsJni.DRAINED != 0) summarise()
        }
    }

    /** Adds [request] to media3's queue, the network required before it can start. Main thread. */
    private fun add(request: DownloadRequest) {
        needs.added(request.id)
        try {
            followWhileBusy(manager)
            manager.addDownload(request)
        } catch (e: Exception) {
            needs.said(request.id)
            throw e
        }
    }

    /**
     * media3's own wiring (DefaultDownloaderFactory over the download cache) for a download saved by profile
     * [owner], over that profile's own network ([MediaSources.downloadNetwork]).
     *
     * Runnable::run: each download copies its bytes on the thread media3 already gave it. Handing them to a
     * pool instead caps the downloads that actually move at the pool's size, whatever maxParallelDownloads
     * says - a pool of two was why "5 at once" moved two songs and left three rings standing at nought.
     * What comes from the network is analysed as it downloads (MeasuringSink): AutoMix, the lyrics' sync and
     * the loudness of an untagged song read it later, and a song so measured is not read back from the disk.
     */
    private fun downloadNetwork(owner: String?, publicFile: Boolean, files: dev.nori.music.playback.WrittenFiles?): androidx.media3.datasource.DataSource.Factory {
        val resolved = androidx.media3.datasource.ResolvingDataSource.Factory(sources.downloadNetwork(owner, publicFile)) { spec ->
            spec.withUri(Uri.parse(clientOf().resolveStreamUrl(spec.uri.toString(), spec.position.toULong())))
        }
        return androidx.media3.datasource.DataSource.Factory {
            androidx.media3.datasource.TeeDataSource(resolved.createDataSource(), dev.nori.music.playback.MeasuringSink(analyses(), files))
        }
    }

    private val managerReady = CompletableDeferred<Unit>()
    private val lazyManager = lazy {
        // Each downloader is wrapped so its progress reaches [progress]. media3 itself only tells whoever asks
        // for the list of downloads, and asking would mean polling.
        DownloadManager(context, DefaultDownloadIndex(sources.database), TrackedDownloaders()).apply {
            // The queue runs in the order songs were asked for, this many at a time; a failure or a
            // cancel frees its slot for the next in line. DownloadWorker keeps it in step with the setting.
            maxParallelDownloads = parallel()
            addListener(object : DownloadManager.Listener {
                // The queue as media3 restored it from its index: the downloads a force stop interrupted
                // start again from where their bytes end, and the batch counts them from here.
                override fun onInitialized(m: DownloadManager) {
                    claim(m)
                    for (d in m.currentDownloads) follow(d, d.request.key ?: continue)
                    feed()
                    managerReady.complete(Unit)
                }

                override fun onDownloadChanged(m: DownloadManager, d: Download, e: Exception?) {
                    waiting.changed(d.request.id, d.isTerminalState, d.stopReason, ::feed)
                    followWhileBusy(m)
                    val h = DownloadsJni.h
                    val id = d.request.keyIn(h) ?: return
                    follow(d, id, e?.let(::downloadFailure))
                    if (d.state == Download.STATE_COMPLETED) settle(h, id, true)
                }

                override fun onDownloadRemoved(m: DownloadManager, d: Download) {
                    needs.said(d.request.id)
                    needs.finished(d.request.id)
                    followWhileBusy(m)
                    feed()
                    val h = DownloadsJni.h
                    val id = d.request.keyIn(h) ?: return
                    val flags = DownloadsJni.removed(h, id.source, id.id)
                    progress.remove(id)
                    if (flags and DownloadsJni.MARKS != 0) refreshMarks()
                    settle(h, id, false)
                    if (flags and DownloadsJni.DRAINED != 0) summarise()
                }

                // Nothing left to download: the service stops itself next (this listener is told first). Saved songs
                // still being processed keep it, and its notification says what they wait for.
                override fun onIdle(m: DownloadManager) {
                    if (processingNow() != null) hold()
                }
            })
        }
    }
    val manager: DownloadManager by lazyManager

    /**
     * The profile in use is about to change: every download stops where it is, its bytes kept, until a profile
     * holding it opens ([claim]). Until then none makes a request, and never through another profile's
     * connections ([dev.nori.music.net.Http.downloadCalls]).
     */
    fun switching() {
        main.post {
            waitingFor = null
            claimedFor = null
            needs.claim(emptyList())
            if (lazyManager.isInitialized()) {
                manager.setStopReason(null, STOP_PROFILE_AWAY)
                followWhileBusy(manager)
            }
        }
    }

    /**
     * The downloads the profile open holds run, and any other profile's wait for it, as all do while none is
     * open ([stopReasons]). Main thread, where media3 reports; media3 applies them after a stop sent before.
     */
    private fun claim(m: DownloadManager) {
        claimedFor = currentFeed()
        val h = claimedFor?.handle
        val holds = if (h == null) null else { name: String -> DownloadsJni.named(h, name) != null }
        val reasons = stopReasons(m.currentDownloads.map { it.request.id }, holds)
        needs.claim(reasons)
        followWhileBusy(m)
        for ((name, reason) in reasons) m.setStopReason(name, reason)
    }

    /** How many songs download at once (the core's `transfers::DOWNLOADS_AT_ONCE`). */
    fun parallel() = dev.nori.music.ffi.transfers.downloadsAtOnce().toInt()

    /** Whether the queue has been handed back to media3 in this process; see [resume]. */
    @Volatile private var resumed = false

    private val storage = MutableStateFlow(0L)
    val storageChanges: StateFlow<Long> = storage

    /** Opens the profile on the pool, which publishes its table ([opened]); called once, when [Nori] is built. */
    fun start() {
        watcher.launch {
            // Before the first card is selected only the open storage picker needs mount events.
            combine(settings.prefs, storage.subscriptionCount) { prefs, viewers ->
                viewers > 0 || prefs.downloadFolders.selected != null || prefs.downloadFolders.previous.isNotEmpty()
            }.distinctUntilChanged().collectLatest { watch ->
                if (watch) sources.cardEvents().collect { removed ->
                    dev.nori.music.logged("refreshing download cards") { sources.refreshCards(removed) }
                    if (removed == null) {
                        dev.nori.music.logged("retrying public download removals") { sources.retryPublicRemovals() }
                        retryMoves()
                    }
                    storage.update { it + 1 }
                }
            }
        }
        io.execute {
            // Saved songs are read back from the download cache (their analysis, the beat model), whether or not
            // the playback service runs.
            val saved = dev.nori.music.playback.MeasureBridge({ id -> sources.downloadKey(id)?.let { sources.downloadFiles(it) } })
            runCatching { dev.nori.music.playback.MeasureJni.processStart(saved, analyses()) }.onFailure { Log.w(TAG, "downloads will not be read back", it) }
            dev.nori.music.logged("opening the profile") { core }
        }
    }

    /**
     * Makes [core]'s downloads the ones followed and shown ([DownloadsJni.use]): the marks and progress of the
     * profile before go, as its downloads do ([switching]).
     */
    fun use(core: Core) {
        DownloadsJni.use(core)
        val opening = DownloadsJni.opening
        // What still waited is found again as its profile opens ([reconcile]).
        main.post {
            progress.clear()
            _marks.value = emptyMap()
            waiting.reset()
            waitingFor = opening
        }
    }

    /**
     * A profile opened ([dev.nori.music.Nori]): its downloads are the ones shown and run from now on. The table
     * is published and what an earlier process left of them picked up, on the pool.
     */
    fun opened() = io.execute {
        publish()
        resumed = false
        reconcile()
        if (sources.hasPublicDownloads) watcher.launch { checkPublicDownloads(newProfile = true) }
        main.post {
            if (lazyManager.isInitialized() && manager.isInitialized) {
                claim(manager)
                feed()
            }
        }
        keepCovers()
    }

    /**
     * Keeps the covers of the profile's downloads and lets go of the others, on the pool: which covers is the
     * core's (`Core::download_covers`), a cover not on the device yet is fetched.
     */
    private fun keepCovers() {
        if (coversDue.getAndSet(true)) return
        covering.execute {
            coversDue.set(false)
            runCatching { dev.nori.music.data.CoverLoader.get(context).keepOnly(core.downloadCovers()) }
                .onFailure { Log.w(TAG, "could not keep the downloads' covers", it) }
        }
    }

    /** Off the main thread. Remove or defer the files before letting the core forget their names. */
    fun forget(names: List<String>): Boolean {
        if (names.isEmpty()) return true
        dev.nori.music.logged("remove download files") {
            sources.removeDownloads(names.map { dev.nori.music.ffi.net.downloadKey(it) })
        } ?: return false
        // Of a long queue media3 was handed only the start ([Feed]), and looks up each name it is asked about.
        val known = if (names.size <= waiting.most) names else {
            val held = dev.nori.music.logged("media3's downloads") { DefaultDownloadIndex(sources.database).getDownloads().use { d -> buildSet { while (d.moveToNext()) add(d.download.request.id) } } }
            if (held == null) names else names.filter(held::contains)
        }
        if (known.isNotEmpty()) main.post {
            runCatching {
                DownloadService.start(context, DownloadWorker::class.java)
                for (name in known) manager.removeDownload(name)
            }.onFailure { Log.w(TAG, "could not remove ${known.size} downloads", it) }
        }
        return true
    }

    /**
     * Downloads saved before their rows said how their files are named (the core's `download_names_unsettled`):
     * a group named its members' songs otherwise than each member did. [c], a profile's core as it opens, is
     * told which of the names it asks about media3 holds: one asked whole as a finished download, any other as a
     * download not finished, or cached bytes media3 has no download for. Each row keeps its name from then on.
     * Off the main thread; nothing is read once every row has its name.
     */
    fun settleNames(c: Core) {
        dev.nori.music.logged("download names") {
            val names = c.downloadNamesUnsettled()
            if (names.isEmpty()) return@logged
            val saved = sources.downloadKeys()
            val states = DefaultDownloadIndex(sources.database).getDownloads().use { d -> buildMap { while (d.moveToNext()) put(d.download.request.id, d.download.state) } }
            c.downloadNamesSettled(names.filter { n ->
                val state = states[n.name]
                when {
                    n.whole -> state == Download.STATE_COMPLETED
                    state != null -> state != Download.STATE_COMPLETED
                    else -> dev.nori.music.ffi.net.downloadKey(n.name) in saved
                }
            })
        }
    }

    /** The table's counts, from the core's memory of it: nothing is read or copied, however many songs it holds. */
    private fun publish() {
        val (c, n) = dev.nori.music.logged("download counts") { core.let { it to it.downloadCounts() } } ?: return
        _state.value = DownloadState(n.done.toInt(), n.pending.toInt(), c, n.version.toLong(), ::songs, ::ids)
    }

    private fun songs(done: Boolean): List<Song> = runCatching { core.downloads(done) }.getOrDefault(emptyList())

    /** Every downloaded song, newest first, read from the core now (never on the main thread). */
    fun doneSongs(): List<Song> = songs(true)
    private fun ids(done: Boolean): List<ItemKey> = runCatching { core.downloadIds(done) }.getOrDefault(emptyList())

    /**
     * Downloads that finished (true) or left the queue (false) and are not written down yet, in order, with the
     * handle ([DownloadsJni.h]) each was keyed in.
     */
    private val settledIds = ArrayList<ItemKey>()
    private val settledDone = ArrayList<Boolean>()
    private val settledIn = ArrayList<Long>()

    /**
     * Writes down that a download finished or went. They are gathered and written together, in one call
     * and one transaction, followed by one [publish]: stopping a library's worth of downloads reports each
     * song on its own, and writing each on its own was a call, a statement and a count per song.
     */
    private fun settle(h: Long, id: ItemKey, finished: Boolean) {
        val first = synchronized(settledIds) {
            settledIds.add(id); settledDone.add(finished); settledIn.add(h)
            settledIds.size == 1
        }
        if (first) io.execute(::writeSettled)
    }

    private fun writeSettled() {
        val c = runCatching { core }.getOrNull()
        val h = DownloadsJni.opening?.takeIf { it.core === c }?.handle
        // One keyed in the profile before a switch is written by that profile's own [reconcile] as it opens again.
        val (ids, done) = synchronized(settledIds) {
            val mine = settledIn.indices.filter { settledIn[it] == h }
            (mine.map(settledIds::get) to mine.map(settledDone::get)).also { settledIds.clear(); settledDone.clear(); settledIn.clear() }
        }
        if (ids.isEmpty() || c == null) return
        // A finished download is the permanent copy; the streamed one is the same bytes twice, so it
        // goes. (A song streamed before it was downloaded lives in both.)
        for (i in ids.indices) if (done[i]) sources.dropStreamCopies(c.streamCacheItem(ids[i]))
        val move = dev.nori.music.logged("write ${ids.size} settled downloads") {
            synchronized(movePlan) {
                val ready = c.downloadSettleForMove(ids, done)
                if (ready.isEmpty()) null else Triple(selectedFolder(), ready, moveGeneration)
            }
        }
        val got = ids.filterIndexed { i, _ -> done[i] }
        probeFinished(got)
        move?.let { (path, ready, generation) ->
            watcher.launch(moves) {
                if (generation == moveGeneration) moveReady(path, ready, incremental = true)
            }
        }
        publish()
        readBack(got)
    }

    /** Probes newly saved or unprobed downloads [got] for their actual file quality. Off the main thread. */
    private fun probeFinished(got: List<ItemKey>) {
        if (got.isEmpty()) return
        runCatching { dev.nori.music.playback.MeasureJni.probeDownloads(analyses(), itemKeyTexts(got).toTypedArray()) }
            .onFailure { Log.w(TAG, "could not probe ${got.size} downloads", it) }
    }

    /** Probes saved download [id] for its actual file quality and stores it on its row. Off the main thread. */
    fun probe(id: ItemKey) {
        runCatching { dev.nori.music.playback.MeasureJni.probeDownload(analyses(), id.source, id.id) }
            .onFailure { Log.w(TAG, "could not probe download $id", it) }
    }

    /** Downloaded tracks of album [id] of [source], probing any legacy unprobed files first. Off the main thread. */
    fun downloadedAlbum(id: String, source: String?): dev.nori.music.ffi.library.AlbumDetail? {
        val detail = core.downloadedAlbum(id, source) ?: return null
        val unprobed = detail.songs.map { it.key }.filter { core.downloadNeedsProbe(it) }
        if (unprobed.isEmpty()) return detail
        probeFinished(unprobed)
        return core.downloadedAlbum(id, source)
    }

    /**
     * Saved songs [got] get what each needs - its lyrics, its analysis read back from the disk, the beat model -
     * which is the core's, decided and started here, one song at a time on threads of its own.
     */
    private fun readBack(got: List<ItemKey>) {
        if (got.isEmpty()) return
        runCatching { dev.nori.music.playback.MeasureJni.processSaved(analyses(), itemKeyTexts(got).toTypedArray()) }.onFailure { Log.w(TAG, "could not read ${got.size} downloads back", it) }
        watchMarks()
        // Each shows as processing until its lyrics, analysis and beats are over, or a step runs past its time.
        main.post {
            main.removeCallbacks(expire)
            expire.run()
            // Recovery may find finished files without ever starting media3's service.
            if (worker == null && processingNow() != null) hold(foreground = true)
        }
    }

    private val _analysisOffer = kotlinx.coroutines.flow.MutableStateFlow<dev.nori.music.ffi.AnalysisOffer?>(null)
    /** Downloaded songs offered an analysis (`Core::analysis_offer_*`), waiting for an answer. */
    val analysisOffer: kotlinx.coroutines.flow.StateFlow<dev.nori.music.ffi.AnalysisOffer?> = _analysisOffer

    /** Whether an update left the downloads to analyse again, asked of the core once per change, on the pool. */
    fun offerAtStart() = io.execute {
        runCatching { core.analysisOfferAtStart() }.onFailure { Log.w(TAG, "could not ask about the analysis", it) }.getOrNull()?.let { _analysisOffer.value = it }
    }

    /** AutoMix went from [before] to [after]: turned on, the downloads lacking its analysis are offered one. */
    fun offerOnSwitch(before: dev.nori.music.ffi.settings.AutoMixMode, after: dev.nori.music.ffi.settings.AutoMixMode) {
        if (before == after) return
        io.execute { runCatching { core.analysisOfferOnSwitch(before, after) }.getOrNull()?.let { _analysisOffer.value = it } }
    }

    /** The answer to [analysisOffer]: a yes reads the downloads back ([analyse]); [done] hears how many. */
    fun answerOffer(yes: Boolean, done: (Int) -> Unit) {
        _analysisOffer.value = null
        if (yes) analyse(done)
    }

    /**
     * The downloads with no analysis of the current version, and with AutoMix on those the beat model has not
     * read, read back as a download's are once saved, under the download service and its notification. [done]
     * hears how many, on the main thread.
     */
    fun analyse(done: (Int) -> Unit) = io.execute {
        val ids = runCatching { core.downloadUnanalysed() }.getOrElse { Log.w(TAG, "could not list the downloads to analyse", it); emptyList() }
        val n = if (ids.isEmpty()) 0 else runCatching { dev.nori.music.playback.MeasureJni.processAnalyse(analyses(), itemKeyTexts(ids).toTypedArray()) }.getOrDefault(0)
        if (n > 0) {
            watchMarks()
            main.post {
                // Asked from the app's own screen: the service may start in the foreground, and is held for the work.
                hold(foreground = true)
                refreshMarks()
                main.removeCallbacks(expire); expire.run()
            }
        }
        main.post { done(n) }
    }

    /** The coroutine following the core's marks while saved songs are processing; see [watchMarks]. */
    private var watching: kotlinx.coroutines.Job? = null

    /**
     * While saved songs are processing, the rows and the notification follow the work the core does on its own
     * threads: woken each time a mark moves (`download_marks_moved`), never by asking every so often, and done
     * once nothing is processing.
     */
    private fun watchMarks() = synchronized(this) {
        if (watching?.isActive == true) return@synchronized
        watching = watcher.launch {
            while (true) {
                runCatching { core.downloadMarksMoved() }
                // Applied before waiting again: the marks read are what the next wait starts from.
                kotlinx.coroutines.suspendCancellableCoroutine { c -> main.post { dev.nori.music.surviving("the marks could not be read", ::refreshMarks); c.resumeWith(Result.success(Unit)) } }
                if (processingNow() == null) break
            }
        }
    }

    /** What the saved songs are still waiting for, or null when nothing is processing (or the profile is not open). */
    internal fun processingNow() = runCatching { coreNow()?.downloadProcessing(SystemClock.elapsedRealtime()) }.getOrNull()

    /** The download service while it runs; it holds on for songs still processing ([hold]). */
    @Volatile internal var worker: DownloadWorker? = null

    /** The service is held: its notification says what the saved songs wait for from now on. Main thread. */
    internal fun held() {
        // media3's last word may be on its notification: built and shown again.
        working = null
        summarise()
    }

    /**
     * Keeps the download service up for the songs still processing once nothing is left to download: a start
     * of its own is the newest, so the stop media3 asks for when it goes idle does not take (see
     * [DownloadWorker.onStartCommand]). For analysis without an active download, start directly with
     * the hold so media3 cannot stop an idle service between two starts.
     */
    internal fun hold(foreground: Boolean = false) {
        val intent = Intent(context, DownloadWorker::class.java).setAction(ACTION_HOLD)
        runCatching {
            if (foreground) context.startForegroundService(intent) else context.startService(intent)
        }.onFailure { Log.w(TAG, "could not keep the download service for the songs still processing", it) }
    }

    /** Ends the processing that has run its time (`download_processing_expire`), and comes back for the next. */
    private val expire = object : Runnable {
        override fun run() {
            val next = runCatching { coreNow()?.downloadProcessingExpire(SystemClock.elapsedRealtime()) }.getOrNull() ?: -1
            dev.nori.music.surviving("the marks could not be read", ::refreshMarks)
            if (next >= 0) main.postDelayed(this, next)
        }
    }

    /**
     * Picks up what an earlier process left unfinished. Asked at launch (from the application, and
     * again once there is a screen, since a process started in the background may not start services).
     * Costs one query of media3's table when something is pending and nothing at all otherwise.
     */
    fun resume() {
        if (!resumed) io.execute { if (!resumed) reconcile() }
    }

    /**
     * nori came on screen. Downloads that went on in the background without their service (Android stopped it,
     * or refused it the foreground) get it back, and their notification with it. Main thread.
     */
    fun shown() {
        // Songs queued while Android let nothing start from the background still wait.
        resume()
        if (resumed && moving.value == DownloadMove.Failed) retryMoves()
        if (resumed && sources.hasPublicDownloads) watcher.launch { checkPublicDownloads(newProfile = false) }
        worker?.let { return it.shown() }
        if (processingNow() != null) return hold(foreground = true)
        if (!lazyManager.isInitialized() || manager.isIdle) return
        dev.nori.music.logged("bring the download service back") { DownloadService.start(context, DownloadWorker::class.java) }
    }

    private fun checkPublicDownloads(newProfile: Boolean) {
        val opening = DownloadsJni.opening ?: return
        dev.nori.music.logged("checking shared downloads") {
            sources.reconcilePublic(newProfile) { keys ->
                if (opening !== DownloadsJni.opening) return@reconcilePublic emptySet()
                val removed = keys.mapNotNull { key ->
                    val name = key.removePrefix("dl:")
                    val text = DownloadsJni.named(opening.handle, name) ?: return@mapNotNull null
                    val id = itemKeysOf(listOf(text)).single()
                    if (DownloadsJni.held(opening.handle, id.source, id.id) != DownloadsJni.DONE) return@mapNotNull null
                    if (sources.downloadKey(id) != key) return@mapNotNull null
                    key to id
                }.toMap()
                if (removed.isNotEmpty() && opening === DownloadsJni.opening) {
                    val index = DefaultDownloadIndex(sources.database)
                    val names = removed.values.mapNotNullTo(mutableSetOf()) { DownloadsJni.name(opening.handle, it.source, it.id) }
                    val db = sources.database.writableDatabase
                    db.beginTransactionNonExclusive()
                    try {
                        for (name in names) if (index.getDownload(name)?.state == Download.STATE_COMPLETED) index.removeDownload(name)
                        db.setTransactionSuccessful()
                    } finally {
                        db.endTransaction()
                    }
                    opening.core.downloadSettle(removed.values.toList(), List(removed.size) { false })
                    publish()
                    storage.update { it + 1 }
                    removed.keys
                } else emptySet()
            }
        }
    }

    /**
     * Brings the Rust index and media3's queue back into agreement after the process died. What each
     * song left pending needs is the core's (`download_recover`); this reads media3's table for it and
     * does what it says: the finished ones' streamed copies go, the failed ones show how far they got,
     * the lost ones are asked for again, and when anything is queued or was interrupted the download
     * service is started, which starts the manager, which restores and resumes them.
     */
    private fun reconcile() {
        val pending = _state.value.pendingIds
        if (pending.isEmpty()) {
            resumed = true
            retryMoves()
            return
        }
        val opening = DownloadsJni.opening ?: return
        val known = runCatching {
            val table = DefaultDownloadIndex(sources.database).getDownloads().use { c -> buildList { while (c.moveToNext()) add(c.download) } }
            table.mapNotNull { d -> d.request.keyIn(opening.handle)?.takeIf { it in pending }?.let { DownloadKnown(it, d.state, d.contentLength, d.bytesDownloaded) } }
        }.getOrDefault(emptyList())
        if (opening !== DownloadsJni.opening) return
        val owner = opening.core
        val r = runCatching { owner.downloadRecover(known) }.getOrElse { Log.w(TAG, "could not recover the queue", it); return }
        if (opening !== DownloadsJni.opening) return
        for (id in r.finished) sources.dropStreamCopies(owner.streamCacheItem(id))
        probeFinished(r.finished)
        if (opening !== DownloadsJni.opening) return
        retryMoves()
        if (r.finished.isNotEmpty()) { publish(); readBack(r.finished) }
        for (f in r.failed) progress.getOrPut(f.id) { MutableStateFlow(f.progress) }
        if (r.failed.isNotEmpty()) main.post { refreshMarks() }
        if (!r.unfinished && r.lost.isEmpty()) { resumed = true; return }
        Log.i(TAG, "resuming: ${pending.size} pending, ${r.lost.size} asked for again, ${r.failed.size} failed")
        counted(r.lost, opening.handle)
        main.post {
            if (opening !== currentFeed()) return@post
            resumed = runCatching {
                DownloadService.start(context, DownloadWorker::class.java)
                // Include restored downloads in the limit. A new manager calls feed from onInitialized.
                waiting.add(r.lost)
                if (manager.isInitialized) feed()
            }.onFailure { Log.w(TAG, "could not start the download service yet", it) }.isSuccess
        }
    }

    /**
     * Hands one download's state to the core, which keeps the batch and the phases, and follows what it
     * says: a new batch takes the last one's result away, the phases changed, or the batch is over and
     * says how it went. Runs on the main thread, where media3 reports.
     */
    private fun follow(d: Download, id: ItemKey, failure: DownloadFailure? = null) {
        val flags = DownloadsJni.followed(DownloadsJni.h, id.source, id.id, d.state, SystemClock.elapsedRealtime())
        if (flags and DownloadsJni.NEW_BATCH != 0) cancelResult()
        when (d.state) {
            Download.STATE_DOWNLOADING -> progressOf(id)
            Download.STATE_COMPLETED -> progress.getOrPut(id) { MutableStateFlow(1f) }.value = 1f
        }
        if (flags and DownloadsJni.MARKS != 0) refreshMarks(id, failure)
        if (flags and DownloadsJni.DRAINED != 0) summarise()
    }

    private fun downloadFailure(e: Exception): DownloadFailure {
        val status = MediaSources.httpStatus(e)
        if (status != 0) return when (status) {
            401 -> DownloadFailure.Authentication
            403 -> DownloadFailure.Forbidden
            404, 410 -> DownloadFailure.NotFound
            408, 504 -> DownloadFailure.Timeout
            else -> DownloadFailure.Http(status.toUShort())
        }
        for (cause in generateSequence<Throwable>(e) { it.cause }) {
            when (cause) {
                is SocketTimeoutException -> return DownloadFailure.Timeout
                is CacheException -> return DownloadFailure.Storage
                is DataSourceException -> when (cause.reason) {
                    PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT -> return DownloadFailure.Timeout
                    PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED -> return DownloadFailure.Network
                }
            }
        }
        return DownloadFailure.Other
    }

    /**
     * The core's phases as the screens read them, each with its song's progress flow. Only the marks that
     * moved since the last time come over; a song that lost its mark and is not waiting any more also
     * loses its progress. Runs on the main thread, the only one that applies them.
     */
    private fun refreshMarks(failed: ItemKey? = null, failure: DownloadFailure? = null) {
        val m = dev.nori.music.logged("download marks") { coreNow()?.downloadMarksChanged() } ?: return
        if (m.ids.isEmpty()) return
        val next = HashMap(_marks.value)
        for (i in m.ids.indices) {
            val id = m.ids[i]
            val phase = m.phases[i]
            if (phase != null) {
                val cause = m.failures[i] ?: failure?.takeIf { id == failed && phase == DownloadPhase.FAILED }
                next[id] = DownloadMark(phase, progressOf(id), m.at[i], cause)
            }
            else if (next.remove(id) != null && DownloadsJni.held(DownloadsJni.h, id.source, id.id) != DownloadsJni.PENDING) progress.remove(id)
        }
        _marks.value = next
        if (summaryWaits || next.values.any { it.phase.processing }) summarise()
    }

    private fun unmark(ids: Collection<ItemKey>) {
        var changed = false
        for (id in ids) { progress.remove(id); if (DownloadsJni.unmark(DownloadsJni.h, id.source, id.id) and DownloadsJni.MARKS != 0) changed = true }
        if (changed) main.post { refreshMarks() }
    }

    private val moving = MutableStateFlow<DownloadMove?>(null)
    val move: StateFlow<DownloadMove?> = moving

    // Keep slow copies off the settlement pool. Only the choice and its database plan
    // must be atomic with settlement, including when a later choice returns to the same folder.
    private val moves = Dispatchers.IO.limitedParallelism(1)
    private val movePlan = Any()
    private var moveGeneration = 0L
    private fun selectedFolder() = settings.value.downloadFolders.selected.orEmpty()

    fun hasMovableDownloads(): Boolean? {
        val movable = dev.nori.music.logged("check movable downloads") { core.hasMovableDownloads() }
        if (movable == null) moving.value = DownloadMove.LocationFailed
        return movable
    }

    /** A confirmed move belongs to the app, even after the settings screen closes. */
    fun changeLocation(path: String, moveExisting: Boolean) {
        watcher.launch(moves) {
            if (path == selectedFolder()) return@launch
            val ready = dev.nori.music.logged("change download location") {
                synchronized(movePlan) {
                    val change = checkNotNull(settings.core.selectDownloadFolder(path, moveExisting))
                    moveGeneration++
                    settings.took(change)
                    if (moveExisting) core.pendingDownloadMoves(path) else emptyList()
                }
            }
            moving.value = if (ready == null) DownloadMove.LocationFailed else null
            if (!ready.isNullOrEmpty()) moveReady(path, ready)
            storage.update { it + 1 }
        }
    }

    private fun retryMoves() {
        val folders = settings.value.downloadFolders
        if (folders.selected == null && folders.previous.isEmpty()) return
        watcher.launch(moves) {
            val path = selectedFolder()
            val owner = coreNow() ?: return@launch
            val ready = dev.nori.music.logged("recover download moves") { owner.pendingDownloadMoves(path) }
            if (ready == null) moving.value = DownloadMove.Failed
            else if (ready.isNotEmpty()) moveReady(path, ready)
            else if (moving.value == DownloadMove.Failed) moving.value = null
        }
    }

    private fun moveReady(path: String, names: List<String>, incremental: Boolean = false) {
        if (path != selectedFolder()) return
        // A newly finished song says nothing about an earlier failure on an absent card.
        val priorFailure = incremental && moving.value == DownloadMove.Failed
        moving.value = DownloadMove.Running(0f)
        val moved = dev.nori.music.logged("move downloads") {
            val owner = core
            var completed = 0
            // Bound the work to repeat if the app stops halfway through a large library.
            for (start in names.indices step 64) {
                val batch = names.subList(start, minOf(start + 64, names.size))
                var visited = 0
                val finished = sources.moveDownloads(path, batch, owner) { processed ->
                    visited = processed
                    moving.value = DownloadMove.Running((start + processed).toFloat() / names.size)
                }
                if (finished.isNotEmpty()) owner.finishDownloadMoves(path, finished)
                completed += finished.size
                if (visited < batch.size) break
            }
            completed == names.size
        }
        moving.value = if (moved == true && !priorFailure) null else DownloadMove.Failed
    }

    /** The room left where downloads are kept; null when it can't be read. */
    fun freeBytes(): Long? = runCatching { sources.downloadDir?.let { android.os.StatFs(it.path).availableBytes } }.getOrNull()

    /**
     * Queues what is not downloaded yet. Which songs are new and which are asked for again is the core's
     * (`download_queue`); one asked again that media3 is still working on is left to it.
     */
    suspend fun download(songs: List<Song>, playlist: String? = null): DownloadSubmission = submit {
        val owner = core
        val opening = DownloadsJni.opening
        if (opening?.core !== owner || coreNow() !== owner) return@submit DownloadSubmission(0)
        if (playlist == null) queued(owner.downloadQueue(songs), opening.handle) else applyKept(owner, owner.downloadPlaylist(playlist, songs))
    }

    /** Applies automatic changes to kept playlists. */
    fun kept(owner: Core, change: KeptChange) {
        // [submit] catches what queueing throws.
        watcher.launch { submit { applyKept(owner, change) } }
    }

    private suspend fun applyKept(owner: Core, change: KeptChange): DownloadSubmission {
        val opening = DownloadsJni.opening
        if (opening?.core !== owner || coreNow() !== owner) return DownloadSubmission(0)
        val result = queued(change.queued, opening.handle)
        if (change.gone.isNotEmpty()) main.post(opening.removal(coreNow) { h -> remove(change.gone, h) })
        return result
    }

    // A preference can change even when no songs were queued or removed.
    private val libraryVersion = MutableStateFlow(0L)
    val libraryChanges: StateFlow<Long> = libraryVersion

    suspend fun stopAutomatic(owner: Core) = withContext(Dispatchers.IO) {
        if (coreNow() === owner) {
            owner.stopLibraryDownloads()
            libraryVersion.update { it + 1 }
        }
    }

    suspend fun downloadLibrary(owner: Client, batch: dev.nori.music.ffi.AccountDownloads, automatic: Boolean): DownloadSubmission = submit {
        val opening = DownloadsJni.opening
        if (opening == null || opening.core !== coreNow() || clientOf() !== owner) DownloadSubmission(0)
        else {
            val result = batch.queue(automatic)
            if (automatic) libraryVersion.update { it + 1 }
            queued(result, opening.handle)
        }
    }

    // A submission finishes even if its caller leaves the screen after the queue has been written.
    private suspend fun submit(queue: suspend () -> DownloadSubmission): DownloadSubmission =
        withContext(NonCancellable + Dispatchers.IO) {
            val result = try {
                queue()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                DownloadSubmission(0, e)
            }
            result.failure?.let { Log.w(TAG, "could not submit downloads", it) }
            result
        }

    private suspend fun queued(q: DownloadQueued, h: Long): DownloadSubmission {
        if (q.fresh.isNotEmpty()) publish()
        val asked = (q.fresh + q.again).distinct()
        // The songs of a source the profile no longer has get no request.
        val gone = asked.distinctBy { it.source }.filter { requests(listOf(it)).isEmpty() }.mapTo(HashSet()) { it.source }
        val again = q.again.associateWith(::name)
        val (taken, next) = withContext(Dispatchers.Main.immediate) {
            if (h != currentFeed()?.handle) return@withContext null
            // Let the first submission see restored downloads and still start the service itself.
            if (asked.isNotEmpty() && !manager.isInitialized) managerReady.await()
            if (h != currentFeed()?.handle) return@withContext null
            // Asked for again, one that media3 still works on or that waits its turn is left as it is.
            val working = if (again.isEmpty()) emptySet() else manager.currentDownloads.mapTo(HashSet()) { it.request.id }
            val taken = asked.filter { id ->
                val name = again[id]
                id.source !in gone && id !in waiting && (name == null || name !in working && name !in needs.adding)
            }
            waiting.add(taken)
            taken to nextBatch()
        } ?: return DownloadSubmission(0)
        // Its requests first: the service stops by itself while nothing is asked of it.
        val made = runCatching { requests(next) }
        counted(taken, h)
        return withContext(Dispatchers.Main.immediate) {
            if (h != currentFeed()?.handle) return@withContext DownloadSubmission(0)
            waiting.made(next)
            try {
                if (next.isNotEmpty()) {
                    val service = Intent(context, DownloadWorker::class.java)
                    checkNotNull(context.startService(service)) { "download service not found" }
                    hand(made.getOrThrow())
                }
                DownloadSubmission(taken.size, if (gone.isNotEmpty()) DownloadSourceUnavailable() else null)
            } catch (e: Exception) {
                // Still in the table: found again as nori comes on screen, or at the next start ([resume]).
                waiting.drop(taken)
                io.execute { uncounted(taken, h) }
                resumed = false
                DownloadSubmission(0, e)
            } finally {
                if (next.isNotEmpty()) feed()
            }
        }.also { if (it.accepted > 0) keepCovers() }
    }

    /**
     * Songs' requests, each named as its row names its file ([DownloadsJni.name]): the same request and
     * cache key from the profile that holds the song and from a group it is a member of. What the song is
     * and how much it should weigh the core knows from its own downloads table. A song of a source the
     * profile no longer has gets none.
     */
    private fun requests(ids: List<ItemKey>): List<Pair<ItemKey, DownloadRequest>> =
        ids.mapNotNull { id ->
            val name = name(id) ?: return@mapNotNull null
            val (url, quality) = sources.downloadRequest(id) ?: return@mapNotNull null
            id to DownloadRequest.Builder(name, Uri.parse(url)).setData(quality).setCustomCacheKey(dev.nori.music.ffi.net.downloadKey(name)).build()
        }

    /** The name [id]'s download is saved under: media3's request id for it. Null before a profile is open. */
    private fun name(id: ItemKey): String? = DownloadsJni.name(DownloadsJni.h, id.source, id.id)

    /**
     * Removes downloads. The index entry goes at once as well as through media3's callback: a song media3
     * has no download for (left pending by an earlier session, or finished just before a power cut rolled
     * media3's own record back) gets no callback, and would otherwise stay for ever.
     */
    fun remove(ids: List<ItemKey>) = remove(ids, DownloadsJni.h)

    private fun remove(ids: List<ItemKey>, h: Long) {
        if (ids.isEmpty()) return
        val names = ids.mapNotNull { DownloadsJni.name(h, it.source, it.id) }
        main.post {
            if (h == DownloadsJni.h) waiting.drop(ids).takeIf { it.isNotEmpty() }?.let { uncounted(it, h) }
        }
        io.execute {
            if (!forget(names)) return@execute
            for (id in ids) settle(h, id, false)
            keepCovers()
        }
    }

    /** Clear this opening only. Keep the rows until their files (including legacy names) are gone. */
    suspend fun clear(owner: Core) = withContext(NonCancellable + Dispatchers.IO) {
        val opening = DownloadsJni.opening
        if (opening?.core !== owner || coreNow() !== owner) return@withContext
        val h = opening.handle
        val ids = owner.downloadsToClear()
        libraryVersion.update { it + 1 }
        if (ids.isEmpty()) return@withContext
        val names = ids.map { DownloadsJni.name(h, it.source, it.id) ?: return@withContext }
        withContext(Dispatchers.Main.immediate) {
            if (h == DownloadsJni.h) waiting.drop(ids)
        }
        if (!forget(names)) return@withContext
        owner.downloadSettle(ids, List(ids.size) { false })
        if (h == DownloadsJni.h) {
            for (id in ids) progress.remove(id)
            uncounted(ids, h)
            publish()
            keepCovers()
        }
    }

    /** Stops downloads that have not finished and forgets them. */
    fun cancel(ids: List<ItemKey>) {
        if (ids.isEmpty()) return
        unmark(ids)
        remove(ids)
    }

    /**
     * Everything not yet downloaded, in one go: the core takes it out of the table and forgets its marks
     * in one call and says which songs they were, and they go straight to the manager rather than one
     * service intent per song, which for a whole library queued would be thousands. Finished downloads
     * stay, which media3's own "remove all" would not leave.
     */
    fun cancelAll() = io.execute {
        // Their names, read before their rows go: a row says how its file is named.
        val names = runCatching { core.downloadIds(false).mapNotNull(::name) }.getOrDefault(emptyList())
        val ids = runCatching { core.downloadCancelAll() }.getOrElse { Log.w(TAG, "could not stop the downloads", it); return@execute }
        if (ids.isEmpty()) return@execute
        for (id in ids) progress.remove(id)
        publish()
        keepCovers()
        main.post { waiting.clear(); refreshMarks() }
        uncounted(ids)
        forget(names)
    }

    /**
     * The download notification while a batch runs: where it is ("Downloading: 12 of 49"), the song
     * in flight, how fast the bytes arrive and how long they should take, and a bar over the whole
     * batch that moves with the bytes of the songs in flight. The service asks once a second;
     * nothing else redraws it. The batch's aggregate speed is published for the downloads screen.
     */
    internal fun progressNotification(context: Context, downloads: List<Download>, notMetRequirements: Int): Notification {
        // The facts and the bar are the core's, the words these; asked once a second, it says whether the
        // facts changed, and a notification whose words and bar did not is handed back as it was rather
        // than built again.
        // Another profile's downloads wait for it ([switching]): neither counted nor stopped here.
        val listed = downloads.count { it.stopReason != STOP_PROFILE_AWAY }
        when (NoticeChange.entries[DownloadsJni.notice(DownloadsJni.h, listed, notMetRequirements, SystemClock.elapsedRealtime())]) {
            NoticeChange.SAME -> lastProgress?.let { return it }
            NoticeChange.CHANGED -> {}
            // The bytes are in and saved songs are still processing: the service stays for them, and says so.
            NoticeChange.BATCH_OVER -> processingNow()?.let { return workingNotification(it, DOWNLOAD_NOTIFICATION, SystemClock.elapsedRealtime()) } ?: return complete ?: NotificationCompat.Builder(context, CHANNEL)
                // Nothing left: the service is on its way out, and the batch's own summary (its own id,
                // so stopping the service does not take it) says how it went. No bar here.
                .setSmallIcon(R.drawable.ic_stat_done)
                .setContentTitle(language.words.getString(R.string.notice_complete))
                .setContentIntent(openDownloads(context))
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setSilent(true)
                .setShowWhen(false)
                .build().also { complete = it }
        }
        val (current, album, artist, cover) = (DownloadsJni.noticeFacts(DownloadsJni.h, noticeFacts) ?: "\n\n\n").split('\n', limit = 4)
        val kind = NoticeKind.entries[noticeFacts[0].toInt()]
        val res = language.words
        val words = noticeWords(res, kind, current, album, artist, noticeFacts)
        val permille = noticeFacts[3].toInt()
        val picture = cover(cover)
        lastProgress?.let { if (words == lastWords && permille == lastPermille && picture === lastPicture) return it }
        lastWords = words; lastPermille = permille; lastPicture = picture
        downloadedThisBatch = true
        val chip = if (kind == NoticeKind.MANY) res.getString(R.string.notice_chip_of, noticeFacts[1].toInt(), noticeFacts[2].toInt()) else percent(permille)
        return working(context, R.drawable.ic_stat_download, words, picture)
            .stages(1, 0, permille, chip)
            .addAction(R.drawable.ic_stat_cancel, res.getString(R.string.notice_cancel), cancelIntent(context))
            .build().also { lastProgress = it }
    }

    private var lastProgress: Notification? = null
    private var lastWords: NoticeWords? = null
    private var lastPermille = -1
    private var lastPicture: android.graphics.Bitmap? = null
    /** The batch downloaded something: the work on its saved songs is drawn as its second stage. Main thread. */
    private var downloadedThisBatch = false

    /** The cover with id [id] for the notification, once loaded; asked for when it changes. Main thread. */
    private fun cover(id: String): android.graphics.Bitmap? {
        if (id.isEmpty()) return null
        val shown = noticeCover
        if (shown?.first == id) return shown.second
        noticeCover = id to null
        val px = context.resources.getDimensionPixelSize(android.R.dimen.notification_large_icon_width)
        val url = runCatching { Nori.get(context).library.coverUrl(id, px) }.getOrNull() ?: return null
        dev.nori.music.data.CoverLoader.get(context).load(url, px, px) { b ->
            // A notification takes software pixels; it is drawn again when the next second's facts come.
            if (noticeCover?.first == id) noticeCover = id to b?.let { if (it.config == android.graphics.Bitmap.Config.HARDWARE) it.copy(android.graphics.Bitmap.Config.ARGB_8888, false) else it }
        }
        return null
    }
    private var noticeCover: Pair<String, android.graphics.Bitmap?>? = null
    /** The notification's facts, `[kind, position, total, permille, speed_bps, eta_s]`. */
    private val noticeFacts = LongArray(6)
    private var complete: Notification? = null

    /**
     * The notification's words from the core's facts ([kind], the song in flight [current] by [artist], the
     * batch's [album]): what downloads as the title, the song and where it is in the batch below, and how
     * long and how fast in the header, each only when there is one.
     */
    private fun noticeWords(res: Resources, kind: NoticeKind, current: String, album: String, artist: String, facts: LongArray): NoticeWords {
        val (position, total) = facts[1].toInt() to facts[2].toInt()
        val title = when {
            kind == NoticeKind.WAITING -> res.getString(R.string.notice_waiting)
            kind == NoticeKind.ONE_NAMED -> res.getString(R.string.notice_downloading_named, current.isolatedName())
            kind == NoticeKind.ONE -> res.getString(R.string.notice_downloading_one)
            album.isNotEmpty() -> res.getString(R.string.notice_downloading_named, album.isolatedName())
            else -> res.getString(R.string.notice_downloading_of, position, total)
        }
        val text = StringBuilder()
        if (kind == NoticeKind.WAITING || album.isNotEmpty() && kind == NoticeKind.MANY) text.part { it.append(res.getString(R.string.notice_chip_of, position, total)) }
        if (kind != NoticeKind.ONE_NAMED && current.isNotEmpty()) text.part { it.append(current.isolatedName()) }
        if (artist.isNotEmpty()) text.part { it.append(artist.isolatedName()) }
        val header = StringBuilder()
        header.part { appendEta(res, it, facts[5]) }
        if (kind != NoticeKind.WAITING) header.part { it.append(Fmt.speed(facts[4])) }
        return NoticeWords(title, text.toString(), header.toString())
    }

    /** "42 %": the bar's share as the status bar's chip says it. */
    private fun percent(permille: Int) = language.words.getString(R.string.notice_chip_percent, permille / 10)

    /** A notification of work under way: [icon] in the status bar, [words], and the [picture] of what it works on. */
    private fun working(context: Context, icon: Int, words: NoticeWords, picture: android.graphics.Bitmap?) =
        NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(icon)
            .setContentTitle(words.title)
            .setContentText(words.text.ifEmpty { null })
            .setSubText(words.header.ifEmpty { null })
            .setLargeIcon(picture)
            .setContentIntent(openDownloads(context))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setShowWhen(false)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)

    /**
     * The bar: [count] stages of equal length, [stage] of them over and the next [permille] done. On Android 16 a
     * Live Update, its [chip] in the status bar; before it, a plain bar over the whole.
     */
    private fun NotificationCompat.Builder.stages(count: Int, stage: Int, permille: Int, chip: String): NotificationCompat.Builder =
        setStyle(
            NotificationCompat.ProgressStyle()
                .setProgressSegments(List(count) { NotificationCompat.ProgressStyle.Segment(1000) })
                .setProgress(stage * 1000 + permille.coerceIn(0, 1000)),
        ).setRequestPromotedOngoing(true).setShortCriticalText(chip)

    /**
     * What the downloads say once their bytes are in, asked again as the marks change. While saved songs are
     * still finding their lyrics, being analysed or having their beats read, the notification says which and
     * how many, counting down song by song: the held service's own ([DownloadWorker]), or one of its own if the
     * service could not be kept. Then the service goes, and how the batch went is said under its own id (the
     * service takes the progress one with it when it stops): all done, a quiet line that goes by itself;
     * something failed, it stays, and a tap shows which.
     */
    private fun summarise() {
        val nm = context.getSystemService(NotificationManager::class.java) ?: return
        val p = processingNow()
        if (p != null) {
            summaryWaits = true
            val w = worker
            // Still downloading: the progress notification is the service's, drawn every second.
            if (w != null && !manager.isIdle) return
            val on = if (w?.holding == true && w.shows) DOWNLOAD_NOTIFICATION else DOWNLOAD_RESULT_NOTIFICATION
            // At most one update a second: marks change many times a second while songs process.
            val now = SystemClock.elapsedRealtime()
            val shown = working
            if (shown?.id == on && now - shown.at < 1000) {
                main.removeCallbacks(summariseAgain)
                main.postDelayed(summariseAgain, shown.at + 1000 - now)
                return
            }
            val n = workingNotification(p, on, now)
            // The time left counts down between the marks too, a second at a time, while there is one, as the
            // download's own notification does.
            main.removeCallbacks(summariseAgain)
            if (p.etaS > 0) main.postDelayed(summariseAgain, 1000)
            if (shown?.id == on && n === shown.notification) return
            if (shown?.id == DOWNLOAD_RESULT_NOTIFICATION && on != DOWNLOAD_RESULT_NOTIFICATION) nm.cancel(DOWNLOAD_RESULT_NOTIFICATION)
            runCatching { nm.notify(on, n) }
            return
        }
        val wasWorking = summaryWaits
        summaryWaits = false
        working = null
        downloadedThisBatch = false
        // Nothing is processing: the service goes, and its notification with it.
        worker?.release()
        val facts = IntArray(4)
        val album = DownloadsJni.summary(DownloadsJni.h, facts)
        if (album == null) {
            if (wasWorking) nm.cancel(DOWNLOAD_RESULT_NOTIFICATION)
            return
        }
        val res = language.words
        val (done, failedCount) = facts[2] to facts[3]
        val failed = failedCount > 0
        val title = when (SummaryTitle.entries[facts[0]]) {
            SummaryTitle.FAILED -> res.getQuantityString(R.plurals.summary_failed, failedCount, failedCount)
            SummaryTitle.ALBUM -> res.getString(R.string.summary_album, album)
            SummaryTitle.DOWNLOADED -> res.getQuantityString(R.plurals.summary_downloaded, done, done)
        }
        val text = when (SummaryText.entries[facts[1]]) {
            SummaryText.SOME_FAILED -> res.getString(R.string.summary_some_failed, done)
            SummaryText.TRY_AGAIN -> res.getString(R.string.summary_try_again)
            SummaryText.NONE -> null
        }
        val b = NotificationCompat.Builder(context, CHANNEL)
            .setContentTitle(title)
            .setContentIntent(openDownloads(context))
            .setAutoCancel(true)
            .setSilent(true)
            .setOnlyAlertOnce(true)
            .setSmallIcon(if (failed) R.drawable.ic_stat_failed else R.drawable.ic_stat_done)
            .setContentText(text)
        if (!failed) b.setTimeoutAfter(RESULT_TIMEOUT_MS)
        runCatching { nm.notify(DOWNLOAD_RESULT_NOTIFICATION, b.build()) }
    }

    /**
     * The notification while saved songs are processing: what most of them wait for as the title ("Finding lyrics
     * for 3 songs…", "Analysing 2 songs…", "Detecting beats for 5 songs…"), the rest and the time left below, and a
     * bar of the work done (the core's). The same one is handed back while its words and bar are; [working] from
     * now on, shown under [id] at [now].
     */
    private fun workingNotification(p: dev.nori.music.ffi.transfers.Processing, id: Int, now: Long): Notification {
        val res = language.words
        val title = workTitle(res, p.lyrics, p.analysing, p.beats)
        val text = StringBuilder()
        if (p.lyrics > 0 && p.analysing > 0) text.part { it.append(res.getQuantityString(R.plurals.processing_analysing, p.analysing, p.analysing)) }
        if ((p.lyrics > 0 || p.analysing > 0) && p.beats > 0) text.part { it.append(res.getQuantityString(R.plurals.processing_beats, p.beats, p.beats)) }
        val header = StringBuilder().also { h -> h.part { appendEta(res, it, p.etaS) } }
        val words = NoticeWords(title, text.toString(), header.toString())
        val key = "$words\n${p.permille}\n$downloadedThisBatch"
        working?.let { if (key == it.words) { working = Working(id, now, key, it.notification); return it.notification } }
        // After a batch's downloads the bar keeps them as its first stage, done.
        val stages = if (downloadedThisBatch) 2 else 1
        return working(context, if (p.lyrics > 0) R.drawable.ic_stat_lyrics else R.drawable.ic_stat_measure, words, null)
            .stages(stages, stages - 1, p.permille, percent(p.permille))
            .build().also { working = Working(id, now, key, it) }
    }

    /** Saved songs are processing and the notification says so: [summarise] again as the marks change. Main thread. */
    private var summaryWaits = false
    /** The processing notification last shown: the id it was shown under, when, and its words. */
    private class Working(val id: Int, val at: Long, val words: String, val notification: Notification)
    private var working: Working? = null
    private val summariseAgain = Runnable { if (summaryWaits) summarise() }

    /** A new batch starting takes the last one's result away: the progress notification replaces it. */
    private fun cancelResult() {
        summaryWaits = false
        context.getSystemService(NotificationManager::class.java)?.cancel(DOWNLOAD_RESULT_NOTIFICATION)
    }

    /** The service is in the foreground: its notification takes over from the one [summarise] showed without it. Main thread. */
    internal fun fronted() {
        if (working?.id != DOWNLOAD_RESULT_NOTIFICATION) return
        working = null
        cancelResult()
    }

    /**
     * Reports each downloader's chunks to the core against a slot of its own - three numbers a chunk,
     * nothing looked up or allocated - and passes on only the progress the core says is worth drawing.
     */
    private inner class TrackedDownloaders : DownloaderFactory {
        override fun createDownloader(request: DownloadRequest): Downloader {
            val key = request.customCacheKey ?: dev.nori.music.ffi.net.downloadKey(request.id)
            val h = DownloadsJni.h
            val id = request.keyIn(h)
            val owner = coreNow()?.takeIf { h == DownloadsJni.h }
            var folder: String? = null
            val cache = dev.nori.music.logged("opening download storage") {
                val pending = id != null && DownloadsJni.held(h, id.source, id.id) == DownloadsJni.PENDING
                folder = if (id != null && pending) (owner ?: core).downloadDestination(id) else null
                sources.downloadTarget(key, folder)
            }
            val tree = folder?.takeIf { it.startsWith("content://") }
            val files = cache?.let { dev.nori.music.playback.WrittenFiles(it) }
            val network = downloadNetwork(downloadOwner(request.id), cache == null && tree != null, files)
            val downloader = when {
                files != null -> {
                    val upstream = CacheDataSource.Factory().setCache(files).setUpstreamDataSourceFactory(network)
                    DefaultDownloaderFactory(upstream, Runnable::run).createDownloader(request)
                }
                tree != null && owner != null && id != null -> sources.publicDownloads.downloader(key, tree, request, network) { prefix ->
                    owner.downloadLayout(id, prefix)
                }
                else -> return object : Downloader {
                    override fun download(listener: Downloader.ProgressListener?) = throw CacheException("Download storage unavailable")
                    override fun cancel() = Unit
                    override fun remove() = sources.removeDownloads(listOf(key))
                }
            }
            // Another profile's download, not yet stopped for it ([claim]): its requests are refused, and nothing here follows it.
            val flow = id?.let(::progressOf)
            return object : Downloader {
                override fun download(listener: Downloader.ProgressListener?) {
                    fetch(listener)
                    // Media3 records completion on return, even for requests restored before their profile
                    // opens. The files must reach disk first so the song survives a power loss.
                    if (cache != null) sources.syncToDisk(cache, key) else sources.onWhole?.invoke()
                }

                private fun fetch(listener: Downloader.ProgressListener?) {
                    if (id == null || flow == null) return downloader.download(listener)
                    // The tracker it started in: after a switch its chunks reach no other profile's rows.
                    // Media3 persists this request across restarts. A retry built while it was
                    // already active may have a different quality and never reach this worker.
                    if (request.data.isNotEmpty()) {
                        owner?.downloadRecordTarget(id, request.data.decodeToString())
                    }
                    val slot = DownloadsJni.open(h, id.source, id.id, SystemClock.elapsedRealtime())
                    downloader.download { length, bytes, percent ->
                        listener?.onProgress(length, bytes, percent)
                        val f = DownloadsJni.note(h, slot, length, bytes, SystemClock.elapsedRealtime())
                        if (!f.isNaN()) flow.value = f
                    }
                }
                override fun cancel() = downloader.cancel()
                override fun remove() = sources.removeDownloads(listOf(key))
            }
        }
    }

    companion object {
        internal const val TAG = "noridl"
        /** media3's stop reason for a download whose profile is not in use ([switching]). */
        internal const val STOP_PROFILE_AWAY = 1
        /** How long a batch's result stays when nothing failed; one that failed stays until tapped. */
        private const val RESULT_TIMEOUT_MS = 8_000L
    }
}

/** A work notification's words: its title, the line under it and the header's (how long, how fast). */
private data class NoticeWords(val title: String, val text: String, val header: String)

/** The core's side of the downloads; see crates/transfers/src/transfers.rs. */
internal object DownloadsJni {
    init { System.loadLibrary("norimusic") }

    const val NEW_BATCH = 1
    const val DRAINED = 2
    const val MARKS = 4

    /** What [held] says of a song. */
    const val PENDING = 1
    const val DONE = 2

    /**
     * The downloads of the core in use, as the doors below take them; 0 before a core is open, which every
     * door answers as "nothing downloaded". Set by [use].
     */
    val h get() = opening?.handle ?: 0L
    @Volatile var opening: DownloadOpening<Core>? = null
        private set

    /**
     * Makes [core]'s downloads the ones the doors reach. The previous core's are let go: whoever waits for
     * their marks to move (`download_marks_moved`) stops waiting, and a report still on its way to them
     * finds nothing.
     */
    fun use(core: Core) = synchronized(this) {
        val old = h
        opening = DownloadOpening(core, attach(core.uniffiCloneHandle()))
        release(old)
    }

    /** [core]'s downloads (a `uniffiCloneHandle()`, taken over) as a handle. */
    @JvmStatic external fun attach(core: Long): Long
    @JvmStatic external fun release(h: Long)
    /** Whether a song is in the downloads table: 0 no, [PENDING] queued or failed, [DONE] downloaded. */
    @JvmStatic @FastNative external fun held(h: Long, source: String?, id: String): Int
    /** The name a song's download is saved under (the core's `Held::name`); null before a core is open. */
    @JvmStatic @FastNative external fun name(h: Long, source: String?, id: String): String?
    /** The song saved under [name] as the profile keys it, as text (`ItemKey::text`); null for another profile's. */
    @JvmStatic @FastNative external fun named(h: Long, name: String): String?
    @JvmStatic external fun followed(h: Long, source: String?, id: String, state: Int, now: Long): Int
    @JvmStatic external fun removed(h: Long, source: String?, id: String): Int
    @JvmStatic external fun unmark(h: Long, source: String?, id: String): Int
    @JvmStatic external fun startFraction(h: Long, source: String?, id: String): Float
    @JvmStatic external fun open(h: Long, source: String?, id: String, now: Long): Int
    /** Per chunk: the progress to show, or NaN when it has not moved enough to draw. */
    @JvmStatic @CriticalNative external fun note(h: Long, slot: Int, length: Long, bytes: Long, now: Long): Float
    /** A [NoticeChange] by its ordinal. */
    @JvmStatic @CriticalNative external fun notice(h: Long, listed: Int, waiting: Int, now: Long): Int
    /**
     * The notification's facts, `[kind, position, total, permille, speed_bps, eta_s]` into [out], and the
     * song in flight's title, the batch's album, the song's artist and cover id as "title\nalbum\nartist\ncover":
     * one crossing for all of it.
     */
    @JvmStatic @FastNative external fun noticeFacts(h: Long, out: LongArray): String?
    /**
     * How the batch went, `[title, text, done, failed]` into [out] (title 0 failed, 1 an album, 2 downloaded;
     * text 0 none, 1 some failed, 2 try again), and the album; null when there is nothing to say.
     */
    @JvmStatic @FastNative external fun summary(h: Long, out: IntArray): String?
}

/**
 * The downloads screen's lines, worded here from the core's facts (crates/transfers/src/transfers.rs). A
 * running row's line is asked whenever its ring moves and the summary once a second: one JNI call each,
 * numbers into an array kept for it, the words from string resources. Main thread only.
 */
object DownloadLines {
    private val facts = LongArray(4)
    private val batchFacts = LongArray(6)
    private val out = StringBuilder(64)

    /** A song's second line: its artist, then, while it runs, "45% · 2.1 MB/s · 1:20 left". */
    fun row(res: Resources, id: ItemKey): String {
        val artist = DownloadFacts.row(DownloadsJni.h, id.source, id.id, facts) ?: return ""
        if (facts[0] == 0L) return artist
        out.setLength(0)
        out.append(artist.isolatedName())
        if (facts[1] >= 0) out.part { it.append(facts[1]).append('%') }
        out.part { it.append(Fmt.speed(facts[2])) }
        out.part { appendEta(res, it, facts[3]) }
        return out.toString()
    }

    /** What the downloads are doing, for the Downloads page's head; [fraction] how far it is (0..1), [pace] its speed and time left. */
    sealed class Head(val fraction: Float, val pace: String) {
        /** A batch's songs arrive: the one in flight (from 1) of [total]. */
        class Fetching(val position: Int, val total: Int, fraction: Float, pace: String) : Head(fraction, pace)
        /** Saved songs are worked on: [title] says what most of them wait for ("Finding lyrics for 3 songs…"). */
        class Working(val title: String, fraction: Float, pace: String) : Head(fraction, pace)
    }

    /** The head now ([DownloadFacts.batch]); null while nothing runs. */
    fun head(res: Resources): Head? {
        val f = batchFacts
        DownloadFacts.batch(DownloadsJni.h, f)
        out.setLength(0)
        return when (f[0]) {
            1L -> {
                out.append(Fmt.speed(f[1]))
                out.part { appendEta(res, it, f[2]) }
                Head.Fetching(f[3].toInt(), f[4].toInt(), f[5] / 1000f, out.toString())
            }
            2L -> {
                appendEta(res, out, f[4])
                Head.Working(workTitle(res, f[1].toInt(), f[2].toInt(), f[3].toInt()), f[5] / 1000f, out.toString())
            }
            else -> null
        }
    }
}

/** What most of the saved songs being worked on wait for: "Finding lyrics for 3 songs…", "Analysing 2 songs…", "Detecting beats for 5 songs…". */
fun workTitle(res: Resources, lyrics: Int, analysing: Int, beats: Int): String = when {
    lyrics > 0 -> res.getQuantityString(R.plurals.summary_finding_lyrics, lyrics, lyrics)
    analysing > 0 -> res.getQuantityString(R.plurals.summary_analysing, analysing, analysing)
    else -> res.getQuantityString(R.plurals.summary_detecting_beats, beats, beats)
}

/** Adds `" · "` and what [f] writes, or nothing when it writes nothing (the first part has no dot). */
internal inline fun StringBuilder.part(f: (StringBuilder) -> Unit) {
    val start = length
    if (start > 0) append(" · ")
    val mark = length
    f(this)
    if (length == mark) setLength(start)
}

/** "45 s left", "12:34 left", "2:05:00 left" onto [out]; nothing when it cannot be said (negative). */
fun appendEta(res: Resources, out: StringBuilder, sec: Long) {
    when {
        sec < 0 -> Unit
        sec < 60 -> out.append(res.getString(R.string.eta_seconds, sec.toInt()))
        else -> out.append(res.getString(R.string.eta_clock, Fmt.clock(sec, false)))
    }
}

/** The core's facts for the downloads screen (crates/android/src/transfers.rs). */
internal object DownloadFacts {
    init { System.loadLibrary("norimusic") }

    /** A song's artist (null when the id is null), and `[running, percent, speed_bps, eta_s]` into [out]. */
    @JvmStatic @FastNative external fun row(h: Long, source: String?, id: String, out: LongArray): String?
    /** `[1, speed_bps, eta_s, position, total, permille]` while a batch arrives, `[2, lyrics, analysing, beats, eta_s, permille]` while saved songs are worked on, else `[0, …]`, into [out]. */
    @JvmStatic @FastNative external fun batch(h: Long, out: LongArray)
}

/** Asks the app to open on its downloads screen. The activity answers it; the core only names it. */
const val ACTION_OPEN_DOWNLOADS = "dev.nori.music.OPEN_DOWNLOADS"

/** The notification's Cancel: everything not yet downloaded leaves the queue, finished songs stay. */
private const val ACTION_CANCEL_DOWNLOADS = "dev.nori.music.CANCEL_DOWNLOADS"

/** Keeps the download service for the saved songs still processing ([Downloads.hold]). */
private const val ACTION_HOLD = "dev.nori.music.HOLD_DOWNLOADS"

private const val CHANNEL = "downloads"

@Volatile private var openDownloadsIntent: PendingIntent? = null

/**
 * Where a tap on a download notification goes: the app's launcher activity, asked to show its
 * downloads. The action differs from the launcher's own, so a running app is handed the request
 * (onNewIntent) instead of only being brought to the front.
 */
fun openDownloads(context: Context): PendingIntent? = openDownloadsIntent ?: run {
    val launcher = context.packageManager.getLaunchIntentForPackage(context.packageName)?.component ?: return null
    val intent = Intent(ACTION_OPEN_DOWNLOADS).setComponent(launcher)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    PendingIntent.getActivity(context, 1, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        .also { openDownloadsIntent = it }
}

@UnstableApi
private fun cancelIntent(context: Context): PendingIntent =
    PendingIntent.getService(
        context, 2, Intent(context, DownloadWorker::class.java).setAction(ACTION_CANCEL_DOWNLOADS),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

/** What a second's notice found (crates/transfers `NoticeChange`, whose discriminants are these ordinals). */
internal enum class NoticeChange { SAME, CHANGED, BATCH_OVER }

/**
 * The progress of a download batch, for as long as the service runs. Not 1001: that is media3's
 * playback notification id, and sharing it replaced the now-playing notification while downloading.
 */
const val DOWNLOAD_NOTIFICATION = 2001

/** How the batch went, once it has: a separate id, so the service stopping does not take it away. */
const val DOWNLOAD_RESULT_NOTIFICATION = 2002

/**
 * The service the downloads run under. It goes to the foreground by itself ([show]) instead of leaving it to
 * media3, which throws where Android refuses: a download that starts while nori is away from the screen, or
 * past the hours Android 15 gives such a service a day. That ended the app; refused, the downloads go on
 * without a notification for as long as the app lives, and it asks again once nori is on screen ([shown]).
 */
@UnstableApi
class DownloadWorker : DownloadService(FOREGROUND_NOTIFICATION_ID_NONE) {
    override fun attachBaseContext(base: Context) = super.attachBaseContext(Nori.get(base).language.around(base))
    override fun getDownloadManager(): DownloadManager = Nori.get(this).downloads.manager
    override fun getScheduler(): Scheduler? = null

    /**
     * The start that holds the service for the saved songs still processing, null when none does. media3 stops the
     * service once nothing is left to download with the id of the last start it was handed; a start it is never
     * handed is newer, and that stop does not take. [release] stops it with this one when the work is over.
     */
    private var holdId: Int? = null

    internal val holding get() = holdId != null

    /**
     * The CPU lock, held exactly while there is work: songs downloading (the manager is not idle, which it also is
     * while it waits for the network) or saved songs processing under the hold. A foreground service alone does
     * not keep the CPU up, and with the screen off the analysis stood still until the phone woke.
     */
    @Suppress("DEPRECATION")
    private val wakeLock by lazy { getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "nori:downloads").apply { setReferenceCounted(false) } }

    private val working = object : DownloadManager.Listener {
        override fun onInitialized(m: DownloadManager) { awake(); if (m.currentDownloads.any(::moves)) move() }
        override fun onDownloadChanged(m: DownloadManager, d: Download, e: Exception?) {
            awake()
            // While songs move, the second's turn draws it: a library of small ones changes many times in one.
            if (moves(d)) move() else if (shows && !moving) show()
        }
        override fun onDownloadRemoved(m: DownloadManager, d: Download) { if (shows && !moving) show() }
        override fun onIdle(m: DownloadManager) {
            awake()
            moving = false
            clock.removeCallbacks(tick)
            // Only while the service stays, for a network or the saved songs' work: else its notification goes
            // with it, and one drawn now would be left behind.
            if (shows && (m.isWaitingForRequirements || Nori.get(this@DownloadWorker).downloads.processingNow() != null)) show()
        }
        override fun onDownloadsPausedChanged(m: DownloadManager, paused: Boolean) = awake()
        override fun onWaitingForRequirementsChanged(m: DownloadManager, waiting: Boolean) = awake()
    }

    private val clock = SafeHandler()
    private val tick = Runnable(::show)
    /** Songs are on their way: the notification is drawn again each second until the manager is idle. */
    private var moving = false
    /** Whether Android took the service to the foreground; null until it is asked. */
    private var inFront: Boolean? = null

    /** In the foreground, with its notification up. */
    internal val shows get() = inFront == true

    private fun moves(d: Download) = d.state == Download.STATE_DOWNLOADING || d.state == Download.STATE_REMOVING || d.state == Download.STATE_RESTARTING

    private fun move() {
        if (moving && shows) return
        moving = true
        show()
    }

    /** Puts up how the downloads stand, the service in the foreground from the first time on. Main thread. */
    private fun show() {
        clock.removeCallbacks(tick)
        if (inFront == false) return
        // The next tick comes after one that failed too.
        dev.nori.music.surviving("the downloads' notification failed") {
            val m = getDownloadManager()
            val notice = getForegroundNotification(m.currentDownloads, m.notMetRequirements)
            if (shows) getSystemService(NotificationManager::class.java).notify(DOWNLOAD_NOTIFICATION, notice)
            else {
                inFront = dev.nori.music.logged("downloads stay in the background") {
                    ServiceCompat.startForeground(this, DOWNLOAD_NOTIFICATION, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
                } != null
                if (shows) Nori.get(this).downloads.fronted()
            }
        }
        if (moving && shows) clock.postDelayed(tick, 1000)
    }

    /** nori is on screen, where Android allows what it refused away from it. */
    internal fun shown() {
        if (inFront != false) return
        inFront = null
        if (moving || holding) show()
    }

    /** Takes or lets go of the CPU lock for what is going on now. Main thread. */
    private fun awake(done: Boolean = false) {
        // onIdle runs before Android delivers ACTION_HOLD. Keep the CPU awake across that gap.
        val hold = !done && (holding || !getDownloadManager().isIdle || Nori.get(this).downloads.processingNow() != null)
        if (hold == wakeLock.isHeld) return
        if (hold) wakeLock.acquire() else wakeLock.release()
    }

    override fun onCreate() {
        super.onCreate()
        NotificationUtil.createNotificationChannel(this, CHANNEL, androidx.media3.exoplayer.R.string.exo_download_notification_channel_name, 0, NotificationUtil.IMPORTANCE_LOW)
        Nori.get(this).downloads.worker = this
        getDownloadManager().addListener(working)
        awake()
        // Restored already: no onInitialized comes.
        if (getDownloadManager().currentDownloads.any(::moves)) move()
    }

    override fun onDestroy() {
        clock.removeCallbacks(tick)
        getDownloadManager().removeListener(working)
        awake(done = true)
        Nori.get(this).downloads.let { if (it.worker === this) it.worker = null }
        super.onDestroy()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val downloads = Nori.get(this).downloads
        if (intent?.action == ACTION_HOLD) {
            holdId = startId
            if (inFront == null) show()
            // Over already (a quick one): let go at once; otherwise its notification says what is left.
            if (downloads.processingNow() == null) release() else { awake(); downloads.held() }
            return START_NOT_STICKY
        }
        // Started with a promise to come to the foreground ([DownloadService.startForeground]).
        if (inFront == null && intent?.getBooleanExtra(DownloadService.KEY_FOREGROUND, false) == true) show()
        // Held: a start that finds nothing to download would stop the service under the songs still processing,
        // so a newer hold goes first.
        if (holdId != null && downloads.processingNow() != null) downloads.hold()
        if (intent?.action == ACTION_CANCEL_DOWNLOADS) {
            downloads.cancelAll()
            return super.onStartCommand(Intent(intent).setAction(DownloadService.ACTION_INIT), flags, startId)
        }
        return super.onStartCommand(intent, flags, startId)
    }

    /** The saved songs are processed: the hold goes, and the service with it unless downloads came meanwhile. */
    internal fun release() {
        val id = holdId
        holdId = null
        awake()
        if (id != null) stopSelfResult(id)
    }

    /**
     * Asked once a second while anything downloads ([show]), on the main thread the manager lives on -
     * which also makes it the place to follow a change to "Downloads at once" without a listener of its own.
     */
    override fun getForegroundNotification(downloads: MutableList<Download>, notMetRequirements: Int): Notification {
        val all = Nori.get(this).downloads
        all.parallel().let { if (all.manager.maxParallelDownloads != it) all.manager.maxParallelDownloads = it }
        return all.progressNotification(this, downloads, notMetRequirements)
    }
}

/**
 * The song a media3 download request is for, as the profile in use keys it: the request's id is the name
 * its row saves it under ([DownloadsJni.named]). Null for another profile's download.
 */
private val DownloadRequest.key: ItemKey? get() = keyIn(DownloadsJni.h)

/** [key] as the downloads behind handle [h] key it. */
private fun DownloadRequest.keyIn(h: Long): ItemKey? = DownloadsJni.named(h, id)?.let { itemKeysOf(listOf(it)).single() }

/**
 * The stop reason of each download saved under [names]: none for one the profile open holds ([holds]),
 * [Downloads.STOP_PROFILE_AWAY] for another profile's, and for every one while no profile is open ([holds]
 * null), so none fails for want of its profile. Each is said whatever media3's copy of it says: that copy
 * may not have caught up with a stop sent just before ([Downloads.switching]).
 */
internal fun stopReasons(names: List<String>, holds: ((String) -> Boolean)?): List<Pair<String, Int>> =
    names.map { it to if (holds?.invoke(it) == true) Download.STOP_REASON_NONE else Downloads.STOP_PROFILE_AWAY }
