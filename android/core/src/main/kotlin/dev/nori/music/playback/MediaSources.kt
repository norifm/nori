package dev.nori.music.playback

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.Uri
import android.system.Os
import android.system.OsConstants
import androidx.core.content.ContextCompat
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.util.UnstableApi
import androidx.media3.database.StandaloneDatabaseProvider
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.datasource.cache.Cache
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.datasource.cache.CacheEvictor
import androidx.media3.datasource.cache.CacheSpan
import androidx.media3.datasource.cache.ContentMetadata
import androidx.media3.datasource.cache.ContentMetadataMutations
import androidx.media3.datasource.cache.NoOpCacheEvictor
import androidx.media3.datasource.cache.SimpleCache
import androidx.media3.datasource.okhttp.OkHttpDataSource
import dalvik.annotation.optimization.CriticalNative
import dalvik.annotation.optimization.FastNative
import dev.nori.music.downloads.DownloadsJni
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.net.StreamQuality
import dev.nori.music.ffi.net.isStreamErrorType
import dev.nori.music.ffi.settings.SavedQuality
import dev.nori.music.net.Http
import dev.nori.music.settings.Settings
import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.callbackFlow

/** The stream cache's keys and their order of use, kept in the core (crates/android/src/stream_cache.rs). */
internal object StreamCacheJni {
    init { System.loadLibrary("norimusic") }
    /** A new order, for one cache's evictor to hold for the cache's life. */
    @JvmStatic external fun create(): Long
    @JvmStatic @FastNative external fun touch(h: Long, key: String)
    /** What the cache held when this process first looked; told once. */
    @JvmStatic external fun seed(h: Long, keys: Array<String>)
    /** The next key to drop, forgotten by the core as it is handed out; null when there is none. */
    @JvmStatic @FastNative external fun next(h: Long): String?
    /** A song's streamed copies, forgotten by the core as they are handed out; null when they could not be handed over. */
    @JvmStatic external fun copies(h: Long, source: String?, id: String): Array<String>?
    @JvmStatic @CriticalNative external fun clear(h: Long)
}

/**
 * Eviction with a limit that follows the setting. media3's own evictor takes its maximum once, in the
 * constructor, so changing "Space for streamed music" would otherwise wait for a restart to mean
 * anything. What goes first is the core's (never used by this run, then least recently used); this
 * reports each use and, only when the cache is over its limit, drops whole resources in the order the
 * core names them. The core knows the keys, so they are handed over once rather than on every trim.
 */
class ResizableEvictor(
    @Volatile var maxBytes: Long,
    /** A piece of a song was written: [MediaSources] looks whether the song is whole now. */
    private val added: (Cache, String) -> Unit = { _, _ -> },
) : CacheEvictor {
    /** The core's order of the cache's keys. */
    private val order = StreamCacheJni.create()

    override fun onCacheInitialized() {}
    override fun onStartFile(cache: Cache, key: String, position: Long, length: Long) = touch(cache, key)
    override fun onSpanAdded(cache: Cache, span: CacheSpan) {
        touch(cache, span.key)
        added(cache, span.key)
    }
    override fun onSpanRemoved(cache: Cache, span: CacheSpan) {}
    override fun onSpanTouched(cache: Cache, oldSpan: CacheSpan, newSpan: CacheSpan) = touch(cache, newSpan.key)
    override fun requiresCacheSpanTouches() = true

    private fun touch(cache: Cache, key: String) = synchronized(this) {
        StreamCacheJni.touch(order, key)
        trimLocked(cache)
    }

    /**
     * Throws out whole resources until the cache fits. Runs wherever the caller is. Takes the cache's
     * lock before this one, as the cache does when it calls back: the other order deadlocks.
     */
    fun trim(cache: Cache) = synchronized(cache) { synchronized(this) { trimLocked(cache) } }

    private fun trimLocked(cache: Cache) {
        if (cache.cacheSpace <= maxBytes) return
        seed(cache)
        while (cache.cacheSpace > maxBytes) {
            val key = StreamCacheJni.next(order) ?: return
            runCatching { cache.removeResource(key) }
        }
    }

    @Volatile private var seeded = false

    /**
     * Tells the core, once, what an earlier run left in the cache; from then on it hears of every key
     * through the callbacks above. Only asked when something is to be dropped, so a run that never
     * trims never lists the cache. Told twice in a race it is the same: the core only adds keys it
     * does not know.
     */
    fun seed(cache: Cache) {
        if (seeded) return
        seeded = true
        StreamCacheJni.seed(order, cache.keys.toTypedArray())
    }

    /** A song's streamed copies, forgotten as they are handed out; none when the core could not say (they go as the cache fills). */
    fun copies(id: ItemKey): Array<String> = StreamCacheJni.copies(order, id.source, id.id) ?: emptyArray()

    /** The core forgets every key: the cache was emptied, and whatever it still holds is told again. */
    fun forget() {
        StreamCacheJni.clear(order)
        seeded = false
    }
}

/** A data source can outlive a mount. Media3 treats a missing file as a stale index entry. */
@UnstableApi
private class CardCache(private val dir: File, private val cache: SimpleCache) : Cache by cache {
    private var retired = false

    private fun available() {
        cache.checkInitialization()
        if (retired || !dir.isDirectory) throw Cache.CacheException("Download storage unavailable")
    }

    override fun startReadWrite(key: String, position: Long, length: Long): CacheSpan = synchronized(cache) {
        available()
        cache.startReadWrite(key, position, length)
    }

    override fun startReadWriteNonBlocking(key: String, position: Long, length: Long): CacheSpan? = synchronized(cache) {
        available()
        cache.startReadWriteNonBlocking(key, position, length)
    }

    override fun startFile(key: String, position: Long, length: Long): File = synchronized(cache) {
        available()
        cache.startFile(key, position, length)
    }

    override fun commitFile(file: File, length: Long) = synchronized(cache) {
        available()
        cache.commitFile(file, length)
    }

    override fun releaseHoleSpan(span: CacheSpan) = synchronized(cache) {
        if (!retired) cache.releaseHoleSpan(span)
    }

    override fun release() = synchronized(cache) {
        retired = true
        cache.release()
    }

    fun delete(keys: List<String>) = synchronized(cache) {
        available()
        for (key in keys) cache.removeResource(key)
        available()
    }
}

internal class DownloadCards<T : Any>(private val open: (File) -> T, private val release: (T) -> Unit) {
    private val cards = mutableMapOf<String, T>()
    @Volatile var mounted = emptyMap<String, File>()
        private set

    @Synchronized fun refresh(folders: Map<String, File>) {
        // SimpleCache.release drops index entries for absent files. Wait until the card is back.
        for (path in folders.keys - mounted.keys) cards.remove(path)?.let(release)
        mounted = folders
    }

    @Synchronized operator fun get(path: String): T? {
        val folder = mounted[path] ?: return null
        return cards.getOrPut(path) { open(folder) }
    }
}

/** CacheDataSource would store an empty resume's offset as the song's length, hiding the
 * missing tail from both the file check and the next retry. Check each network open first. */
@UnstableApi
internal class DownloadResponse {
    private var needsBytes = false

    fun opened(position: Long, requested: Long, status: Int, available: Long) {
        // For an open-ended probe OkHttpDataSource accepts 416 only at the exact end,
        // and a 200 that ignored Range has already supplied the entire skipped prefix.
        val probe = position > 0 && requested == C.LENGTH_UNSET.toLong()
        needsBytes = !(probe && available <= 0 && (status == 416 || status == 200))
        if (needsBytes && available == 0L) throw IOException("Empty download response")
    }

    fun read(count: Int) {
        if (needsBytes && count == C.RESULT_END_OF_INPUT) throw IOException("Empty download response")
        if (count > 0) needsBytes = false
    }
}

/** Media3 can finish an empty HTTP response without writing a single file. */
@UnstableApi
internal fun Cache.downloadSpans(key: String): Set<CacheSpan> {
    val spans = getCachedSpans(key)
    if (spans.isNotEmpty()) return spans
    // A cached end at byte zero would also let the retry finish without asking the server.
    if (ContentMetadata.getContentLength(getContentMetadata(key)) == 0L) {
        applyContentMetadataMutations(key, ContentMetadataMutations().remove(ContentMetadata.KEY_CONTENT_LENGTH))
    }
    throw IOException("Empty download")
}

/** The cache index may still name a missing or truncated file on a removable volume. */
@UnstableApi
internal fun CacheSpan.syncDownloadFile(): File {
    val saved = file ?: throw IOException("Missing download file")
    RandomAccessFile(saved, "r").use {
        if (length <= 0 || it.length() != length) throw IOException("Incomplete download file")
        it.fd.sync()
    }
    return saved
}

@UnstableApi
private fun Cache.completeFiles(key: String, requireRecordedLength: Boolean): List<File>? {
    val spans = getCachedSpans(key)
    val length = spans.sumOf { it.length }
    val expected = ContentMetadata.getContentLength(getContentMetadata(key))
    if (length <= 0 || expected > length || !isCached(key, 0, length)) return null
    if (requireRecordedLength && expected != length) return null
    return spans.map { span ->
        span.file?.takeIf { it.length() == span.length }
            ?: if (requireRecordedLength) return null else throw IOException("Missing download file")
    }
}

@UnstableApi
internal fun preferredDownloadCache(key: String, caches: List<Cache>): Cache? {
    var first: Cache? = null
    for (cache in caches) {
        if (cache.getCachedBytes(key, 0, Long.MAX_VALUE) <= 0) continue
        if (first == null) first = cache
        else {
            if (first.completeFiles(key, true) != null) return first
            if (cache.completeFiles(key, true) != null) return cache
        }
    }
    return first
}

@UnstableApi
internal fun verifiedMoveFiles(
    key: String, sources: List<Cache>, target: Cache?, publicFile: File?, publicFolder: File?,
): List<File> {
    // removeResource deletes one span at a time. Only a committed destination can
    // justify removing the remaining spans after an interrupted cleanup.
    val committed = if (target != null) target in sources && target.completeFiles(key, true) != null
        else publicFile != null && publicFolder != null && publicFile.length() > 0 &&
            publicFile.parentFile?.parentFile?.parentFile == publicFolder // folder/artist/album/song
    val copies = mutableListOf<List<File>>()
    for (source in sources) {
        val files = source.completeFiles(key, false)
        if (files != null) copies.add(files)
        else if (!committed || source === target) throw IOException("Incomplete download")
    }
    if (publicFile != null) copies.add(listOf(publicFile))
    verifyDownloadCopies(copies)
    return copies.firstOrNull() ?: throw IOException("Download unavailable")
}

/** After a crash the same song can occupy two caches with different span boundaries. */
internal fun verifyDownloadCopies(copies: List<List<File>>) {
    if (copies.size < 2) return
    val length = copies.first().sumOf { it.length() }
    if (copies.any { copy -> copy.sumOf { it.length() } != length }) throw IOException("Conflicting download copies")
    val buffer = ByteArray(64 * 1024)
    fun fingerprint(files: List<File>): ByteArray {
        val digest = java.security.MessageDigest.getInstance("SHA-256")
        for (file in files) file.inputStream().use { input ->
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
            }
        }
        return digest.digest()
    }
    val expected = fingerprint(copies.first())
    for (files in copies.drop(1)) {
        if (!expected.contentEquals(fingerprint(files))) throw IOException("Conflicting download copies")
    }
}

/**
 * Where audio bytes come from, in order: a finished download, the rolling
 * stream cache, the network. Both caches are keyed by song id and quality, never
 * by URL, so a replayed track costs no radio time at all.
 */
@UnstableApi
class MediaSources(private val context: Context, private val clientOf: () -> Client, private val http: Http, private val settings: Settings) {
    private val client get() = clientOf()
    val database = StandaloneDatabaseProvider(context)
    val streamEvictor = ResizableEvictor(settings.effective.value.cacheMb * 1024L * 1024L, ::streamAdded)
    val streamCache = SimpleCache(File(context.cacheDir, "stream"), streamEvictor, database)
    internal val streamWritten = WrittenFiles(streamCache)
    private val primary = File(context.getExternalFilesDir(null) ?: context.filesDir, "downloads")
    private val local = SimpleCache(primary, Arrivals(::added), database)
    private val cards = DownloadCards({ CardCache(it, SimpleCache(it, Arrivals(::added), database)) }, CardCache::release)
    private val moving = Any()
    internal val publicDownloads by lazy { PublicDownloads(context) }

    // Public storage is opt-in. Never open its index for an app-private library.
    internal val hasPublicDownloads: Boolean get() {
        val folders = settings.value.downloadFolders
        return folders.selected?.startsWith("content://") == true || folders.previous.any { it.startsWith("content://") }
    }

    private val publicStore: PublicDownloads? get() = if (hasPublicDownloads) publicDownloads else null

    init {
        val folders = settings.value.downloadFolders
        if (folders.selected != null || folders.previous.isNotEmpty()) refreshCards()
    }

    internal fun cardEvents() = callbackFlow<File?> {
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_MEDIA_MOUNTED)
            addAction(Intent.ACTION_MEDIA_UNMOUNTED)
            addAction(Intent.ACTION_MEDIA_REMOVED)
            addAction(Intent.ACTION_MEDIA_BAD_REMOVAL)
            addDataScheme("file")
        }
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                // A move may delay processing the eject until the same card has already returned.
                trySend(if (intent.action == Intent.ACTION_MEDIA_MOUNTED) null else intent.data?.path?.let(::File))
            }
        }
        ContextCompat.registerReceiver(context, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        trySend(null)
        awaitClose { context.unregisterReceiver(receiver) }
    }

    internal fun refreshCards(removed: File? = null) = synchronized(moving) {
        val folders = cardFolders().filterValues { removed == null || !it.startsWith(removed) }
        val arrived = folders.keys - cards.mounted.keys
        if (folders == cards.mounted) return@synchronized
        synchronized(cards) {
            cards.refresh(folders)
            for (path in arrived) dev.nori.music.logged("removing downloads from a returned card") {
                val keys = settings.core.pendingDownloadRemovals(path)
                if (keys.isNotEmpty()) {
                    val cache = cards[path] ?: return@logged
                    cache.delete(keys)
                    settings.core.downloadsDeleted(path, keys)
                }
            }
        }
    }

    private fun cardFolders(): Map<String, File> = context.getExternalFilesDirs(null).drop(1).filterNotNull()
        .filter { android.os.Environment.getExternalStorageState(it) == android.os.Environment.MEDIA_MOUNTED && it.canWrite() }
        .associate { it.path to File(it, "downloads") }

    fun publicDestination(tree: Uri): String? = PublicDownloads.destination(context, tree)

    internal fun retryPublicRemovals() = publicStore?.retryRemovals()

    internal fun reconcilePublic(newProfile: Boolean, missing: (Set<String>) -> Set<String>) {
        publicStore?.reconcile(newProfile) { keys ->
            synchronized(moving) {
                val private = caches()
                missing(keys.filterTo(mutableSetOf()) { key -> private.none { isWhole(it, key) } })
            }
        }
    }

    /** Android grants these app folders without permission to browse the rest of the card. */
    fun downloadVolumes(): Map<String, String> {
        val storage = context.getSystemService(android.os.storage.StorageManager::class.java)
        refreshCards()
        val folders = settings.value.downloadFolders
        return buildMap {
            for ((path, _) in cards.mounted) put(path, storage?.getStorageVolume(File(path))?.getDescription(context) ?: File(path).parentFile?.name.orEmpty())
            for (path in listOfNotNull(folders.selected) + folders.previous) {
                if (path.startsWith("content://")) publicDestination(Uri.parse(path))?.let { put(path, it) }
            }
        }
    }

    val downloadDir: File? get() {
        val selected = settings.value.downloadFolders.selected ?: return primary
        if (selected.startsWith("content://")) return PublicDownloads.directory(context, selected)
        return cards.mounted[selected]?.parentFile
    }

    private fun caches(): List<Cache> {
        val folders = settings.value.downloadFolders
        return buildList {
            add(local)
            folders.selected?.let { cards[it]?.let(::add) }
            folders.previous.mapNotNullTo(this, cards::get)
        }
    }

    /** Already cached bytes stay on their original volume. */
    internal fun downloadTarget(key: String, folder: String?): Cache? {
        val folders = settings.value.downloadFolders
        if (folders.selected == null && folders.previous.isEmpty()) return local
        preferredDownloadCache(key, caches())?.let { return it }
        return cards[folder ?: return local]
    }

    internal fun downloadCache(key: String): Cache = downloadTarget(key, null) ?: local

    /** The analysis bridge expects the key first. The decoder takes just the paths. */
    internal fun downloadFiles(key: String, tail: Long = TAIL): Array<String>? =
        publicStore?.file(key)?.let { arrayOf(key, it.path) } ?: AutoMixPrefetch.files(downloadCache(key), key, tail)

    fun isDownloadWhole(key: String): Boolean = publicStore?.file(key) != null || isWhole(downloadCache(key), key)

    internal fun downloadKeys(): Set<String> = caches().flatMapTo(mutableSetOf()) { it.keys }.apply {
        publicStore?.let { addAll(it.keys()) }
    }

    /** Also removes songs whose Media3 request was lost. Keep absent cards' keys until they return. */
    internal fun removeDownloads(keys: List<String>) = synchronized(moving) {
        val folders = settings.value.downloadFolders
        publicStore?.removeAll(keys)
        for (path in listOfNotNull(folders.selected) + folders.previous) {
            if (path.startsWith("content://")) continue
            val cache = cards[path]
            if (cache == null || runCatching { cache.delete(keys) }.isFailure) {
                settings.core.deferDownloadRemovals(path, keys)
            }
        }
        for (key in keys) local.removeResource(key)
    }

    /** Writes a downloaded song's files, and the folders listing them, through to the disk. */
    internal fun syncToDisk(cache: Cache, key: String) {
        val dirs = HashSet<File>()
        for (span in cache.downloadSpans(key)) {
            span.syncDownloadFile().parentFile?.let(dirs::add)
        }
        // Media3 creates numbered buckets under downloads. Persist each new directory entry too.
        for (dir in dirs) syncDirectory(dir)
        for (root in dirs.mapNotNull { it.parentFile }.distinct()) {
            syncDirectory(root)
            root.parentFile?.let(::syncDirectory)
        }
    }

    private fun syncDirectory(dir: File) {
        val fd = Os.open(dir.path, OsConstants.O_RDONLY, 0)
        try { Os.fsync(fd) } finally { Os.close(fd) }
    }

    /** Copy only local, finished bytes. Leave the source available until the new copy is durable. */
    internal fun moveDownloads(
        path: String, names: List<String>, owner: dev.nori.music.ffi.Core, progress: (Int) -> Unit,
    ): List<String> {
        val finished = mutableListOf<String>()
        val directory = downloadDir ?: return finished
        val publicFolder = directory.takeIf { path.startsWith("content://") }
        for ((index, name) in names.withIndex()) {
            if (settings.value.downloadFolders.selected.orEmpty() != path) break
            val moved = try {
                synchronized(moving) {
                    val key = dev.nori.music.ffi.net.downloadKey(name)
                    val target = when {
                        path.startsWith("content://") -> null
                        path.isEmpty() -> local
                        else -> cards[path] ?: return finished
                    }
                    val sources = caches().distinct().filter { it.getCachedBytes(key, 0, Long.MAX_VALUE) > 0 }
                    val publicFile = publicStore?.file(key)
                    if (target != null && publicFile == null && sources.singleOrNull() === target &&
                        target.completeFiles(key, true) != null) return@synchronized
                    val files = verifiedMoveFiles(key, sources, target, publicFile, publicFolder)
                    val inPlace = if (target != null) target in sources
                        else publicFile != null && publicFile.parentFile?.parentFile?.parentFile == publicFolder
                    // A missing destination or a full card stops the batch. Otherwise every
                    // remaining song could fill the same space and discard the partial copy.
                    if (!inPlace) {
                        val existing = generateSequence(directory) { it.parentFile }.firstOrNull { it.isDirectory }
                        if (existing != null && existing.usableSpace < files.sumOf { it.length() }) return finished
                    }
                    if (target == null) {
                        publicDownloads.move(key, path, files) { owner.movedDownloadLayout(name, it) }
                    } else {
                        // A restart may find the committed target before metadata sync or source deletion.
                        if (target in sources) finishCopy(target, key, files.sumOf { it.length() })
                        else moveDownload(key, files, target)
                        if (publicFile != null) publicDownloads.remove(key)
                    }
                    for (source in sources) if (source !== target) source.removeResource(key)
                }
                true
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("move downloaded song", e)
                if (generateSequence<Throwable>(e) { it.cause }.any {
                        it is android.system.ErrnoException && it.errno == OsConstants.ENOSPC ||
                            it.message?.contains("ENOSPC") == true
                    } || downloadDir == null) return finished
                false
            }
            if (moved) finished.add(name)
            progress(index + 1)
        }
        return finished
    }

    private fun moveDownload(key: String, files: List<File>, target: Cache) {
        val length = files.sumOf { it.length() }
        if (length <= 0) throw IOException("Empty download")
        val hole = target.startReadWriteNonBlocking(key, 0, length) ?: throw IOException("Download in use")
        if (hole.isCached || hole.length != length) {
            if (!hole.isCached) target.releaseHoleSpan(hole)
            throw IOException("Destination already holds part of this download")
        }
        try {
            val file = target.startFile(key, 0, length)
            // Media3 indexes .exo files on startup. A partial copy must never have that extension.
            val temp = File(file.parentFile, file.name + ".moving")
            try {
                temp.outputStream().use { out ->
                    for (input in files) input.inputStream().use { it.copyTo(out, 64 * 1024) }
                }
                if (temp.length() != length || !temp.renameTo(file)) throw IOException("Could not save download")
                target.commitFile(file, length)
                finishCopy(target, key, length)
            } catch (e: Exception) {
                temp.delete()
                target.removeResource(key)
                throw e
            }
        } finally {
            target.releaseHoleSpan(hole)
        }
    }

    private fun finishCopy(target: Cache, key: String, length: Long) {
        if (!target.isCached(key, 0, length)) throw IOException("Incomplete copy")
        target.applyContentMetadataMutations(key, ContentMetadataMutations().also { ContentMetadataMutations.setContentLength(it, length) })
        syncToDisk(target, key)
    }

    private val motionDir = File(context.cacheDir, "motion")

    /**
     * Looping sleeves (MotionPlayer): each loop is played from here after its first pass, so the video is
     * fetched once rather than once a loop. Built the first time one plays, and least recently played
     * first out past 64 MB, a dozen or so albums.
     */
    val motionCache: Cache by lazy { SimpleCache(motionDir, androidx.media3.datasource.cache.LeastRecentlyUsedCacheEvictor(64L * 1024 * 1024), database) }

    /**
     * Told when a song has become whole in either cache, on the thread that wrote its last piece (AutoMix's
     * measuring ahead, which only measures a song once it is all on the device). Null while nobody asks.
     */
    @Volatile var onWhole: (() -> Unit)? = null

    /** Told a song's key once all of it is in the stream cache, under that cache's lock: only to hand it on. */
    @Volatile var onCached: ((String) -> Unit)? = null

    /**
     * The songs whole in the stream cache, as the core asks for them (offline mode, the offline bridge). What
     * media3 throws is the core's to hear: a cache that can't be read is not an empty one.
     */
    val cachedSongs = object : dev.nori.music.ffi.StreamCache {
        override fun whole(): List<String> = streamCache.keys.filter { isWhole(streamCache, it) }
        override fun firstHeld(keys: List<String>): String? = keys.firstOrNull { isWhole(streamCache, it) }
    }

    private fun streamAdded(cache: Cache, key: String) {
        added(cache, key)
        onCached?.let { if (isWhole(cache, key)) it(key) }
    }

    private fun added(cache: Cache, key: String) {
        val tell = onWhole ?: return
        if (isWhole(cache, key)) tell()
    }

    /** A download cache keeps everything, and says when a piece of a song was written. */
    private class Arrivals(private val added: (Cache, String) -> Unit) : CacheEvictor by NoOpCacheEvictor() {
        override fun onSpanAdded(cache: Cache, span: CacheSpan) = added(cache, span.key)
    }

    /** Whether [id]'s download is complete, from the core's memory of its downloads table. */
    fun isDownloaded(id: ItemKey): Boolean = DownloadsJni.held(DownloadsJni.h, id.source, id.id) == DownloadsJni.DONE

    /**
     * The stream cache's copy of [id] (a whole one first) by its key, and whether it is whole; none. For the
     * perf build's timeline, which says where a song played from; asked once a song.
     */
    fun streamCopy(id: ItemKey): Pair<String, Boolean>? {
        val text = dev.nori.music.ffi.model.itemKeyTexts(listOf(id)).single()
        val keys = streamCache.keys.filter { it.substringBeforeLast(':') == text }
        return keys.firstOrNull { isWhole(streamCache, it) }?.let { it to true } ?: keys.firstOrNull()?.let { it to false }
    }

    val network: DataSource.Factory = OkHttpDataSource.Factory(http.streamFactory)

    private fun audioSource(calls: okhttp3.Call.Factory) =
        OkHttpDataSource.Factory(calls).setContentTypePredicate { !isStreamErrorType(it.orEmpty()) }

    val audioNetwork: DataSource.Factory = audioSource(http.streamFactory)

    /** The network for a download saved by profile [owner]: its own connections only ([Http.downloadCalls]). */
    fun downloadNetwork(owner: String?, publicFile: Boolean = false): DataSource.Factory {
        val network = audioSource(http.downloadCalls(owner))
        return DataSource.Factory {
            val source = network.createDataSource()
            object : DataSource by source {
                private val response = DownloadResponse()

                override fun open(dataSpec: DataSpec): Long {
                    val available = source.open(dataSpec)
                    val remaining = if (publicFile && source.responseCode == 206) {
                        val range = source.responseHeaders.entries.firstOrNull { header ->
                            header.key.equals("Content-Range", ignoreCase = true)
                        }?.value?.singleOrNull()
                        checkDownloadRange(dataSpec.position, available, range)
                    } else available
                    response.opened(dataSpec.position, dataSpec.length, source.responseCode, remaining)
                    return remaining
                }

                override fun read(buffer: ByteArray, offset: Int, length: Int): Int =
                    source.read(buffer, offset, length).also(response::read)
            }
        }
    }

    /** The rolling cache over the network. */
    val streamCached: CacheDataSource.Factory = CacheDataSource.Factory().setCache(streamCache).setUpstreamDataSourceFactory(audioNetwork)
        .setFlags(CacheDataSource.FLAG_IGNORE_CACHE_ON_ERROR)

    private fun cached(key: String, stream: DataSource.Factory): DataSource.Factory = CacheDataSource.Factory()
        .setCache(downloadCache(key))
        .setFlags(CacheDataSource.FLAG_IGNORE_CACHE_ON_ERROR)
        .setCacheWriteDataSinkFactory(null)
        .setUpstreamDataSourceFactory(stream)

    /**
     * Whether someone holds the first stretch of [key] the stream cache is missing: the player, loading it.
     * Asked once per song fetched ahead, without waiting: the fetching ahead leaves such a song to the player,
     * whose reads would otherwise go past a locked cache to the network a second time.
     */
    fun beingWritten(key: String): Boolean = runCatching {
        val length = ContentMetadata.getContentLength(streamCache.getContentMetadata(key))
        val from = if (length > 0) streamCache.getCachedLength(key, 0, length).coerceAtLeast(0) else 0L
        if (length > 0 && from >= length) return@runCatching false
        val span = streamCache.startReadWriteNonBlocking(key, from, if (length > 0) length - from else androidx.media3.common.C.LENGTH_UNSET.toLong()) ?: return@runCatching true
        if (!span.isCached) streamCache.releaseHoleSpan(span)
        false
    }.getOrDefault(false)

    /**
     * What the stream cache keeps of [key], in words, for the log and the perf build's report: whether it has
     * an entry, the length its metadata gives, the bytes cached and in which spans, whether that counts as
     * whole and whether someone writes it now.
     */
    fun cacheWords(key: String): String = runCatching {
        val length = ContentMetadata.getContentLength(streamCache.getContentMetadata(key))
        val spans = streamCache.getCachedSpans(key).toList()
        if (spans.isEmpty() && length == C.LENGTH_UNSET.toLong()) return@runCatching "$key: no entry"
        val shown = spans.take(8).joinToString(", ") { "${it.position}+${it.length}" } + if (spans.size > 8) ", and ${spans.size - 8} more" else ""
        val said = if (length == C.LENGTH_UNSET.toLong()) "unset" else length.toString()
        "$key: metadata length $said, ${spans.sumOf { it.length }} bytes cached in ${spans.size} spans ($shown), " +
            (if (isWhole(streamCache, key)) "whole" else "not whole") + ", " +
            (if (beingWritten(key)) "being written" else "nobody writing it")
    }.getOrElse { "$key: could not be read: $it" }

    /**
     * [key]'s stream cache entry goes (the Rust player makes a song that played nothing again from scratch,
     * and what the cache kept of it may be why): what it kept is answered first, in words. A download stays.
     */
    fun forgetStream(key: String): String {
        val kept = cacheWords(key)
        runCatching { streamCache.removeResource(key) }.onFailure { return "$kept; it would not go: $it" }
        return kept
    }

    private fun streamCalls(ticket: Ticket) = okhttp3.Call.Factory { http.streamFactory.newCall(it).also(ticket::track) }

    /**
     * The same sources as [cached], over a network whose every OkHttp call [ticket] can cancel: made per
     * request the Rust player may call off, a few builders and nothing else.
     */
    private fun cancellable(ticket: Ticket, key: String): DataSource.Factory {
        val net = audioSource(streamCalls(ticket))
        if (key.isEmpty()) return net
        val stream = CacheDataSource.Factory().setCache(streamWritten).setUpstreamDataSourceFactory(net)
            .setFlags(CacheDataSource.FLAG_IGNORE_CACHE_ON_ERROR)
        return cached(key, stream)
    }

    /**
     * A song's bytes from [from] on, at [url] under the cache key [key] as the core resolved them (the Rust
     * player opens its songs so): a download, then the stream cache, then the network. An empty [key] is a
     * URL kept nowhere (a stream's segment, radio): the network alone. The source and how many bytes are
     * left (C.LENGTH_UNSET unknown).
     */
    fun openResolved(url: String, key: String, from: Long): Pair<DataSource, Long> = openResolved(url, key, from, -1, null)

    /**
     * [openResolved] up to byte [end] (exclusive; -1 for the rest), as a request the Rust side may call off
     * by its ticket [t] ([Tickets]).
     */
    internal fun openResolved(url: String, key: String, from: Long, end: Long, t: Ticket?): Pair<DataSource, Long> {
        applyStreamLimit()
        val kept = key.isNotEmpty()
        val source = (if (t == null) (if (kept) cached(key, streamCached) else audioNetwork) else cancellable(t, key)).createDataSource()
        try {
            t?.opening()
            if (t?.cancelled == true) throw java.io.InterruptedIOException("called off")
            val spec = DataSpec.Builder().setUri(Uri.parse(url)).setKey(key).setPosition(from)
            if (end > from) spec.setLength(end - from)
            val left = source.open(spec.build())
            if (kept && end > from) rememberLength(key, source.responseHeaders)
            return source to left
        } catch (e: IOException) {
            // Let go at once: the stream cache's lock on the song goes with it.
            runCatching { source.close() }
            if (t?.cancelled == true) throw e
            val said = (if (from > 0) pastEnd(e) else null) ?: throw e
            // A 416 that does not say the length (a proxy drops Content-Range): the first byte asked for
            // alone, whose ranged answer does. Past the end, the server holds the finished transcode and
            // serves ranges.
            val whole = if (said >= 0) said else wholeLength(url).takeIf { it in 1..from } ?: -1
            if (kept) forgetEstimate(key, from, whole)
            throw PastEnd(whole)
        } finally {
            t?.opened()
        }
    }

    /** [url]'s whole length as the server says it in a ranged answer for its first byte; -1 when it does not. */
    private fun wholeLength(url: String): Long = runCatching {
        val source = audioNetwork.createDataSource()
        try {
            source.open(DataSpec.Builder().setUri(Uri.parse(url)).setPosition(0).setLength(1).build())
            saidLength(source.responseHeaders)
        } finally {
            source.close()
        }
    }.getOrDefault(-1L)

    /** The whole length a ranged answer's Content-Range says ("bytes 0-9/5000"); -1 when it says none. */
    private fun saidLength(headers: Map<String, List<String>>): Long {
        val range = headers.entries.firstOrNull { it.key.equals("Content-Range", ignoreCase = true) }?.value?.firstOrNull()
        return range?.substringAfterLast('/')?.trim()?.toLongOrNull() ?: -1L
    }

    /**
     * Keeps the length a part's answer ([headers]) says as [key]'s, when the stream cache has none: media3
     * learns a song's length only from a request without an end, and a song asked for in parts (YouTube's)
     * would never count as whole ([isWhole]), so AutoMix and the lyrics' timing would never measure it.
     */
    private fun rememberLength(key: String, headers: Map<String, List<String>>) = runCatching {
        if (ContentMetadata.getContentLength(streamCache.getContentMetadata(key)) != C.LENGTH_UNSET.toLong()) return@runCatching
        val whole = saidLength(headers).takeIf { it > 0 } ?: return@runCatching
        streamCache.applyContentMetadataMutations(key, ContentMetadataMutations().also { ContentMetadataMutations.setContentLength(it, whole) })
        streamAdded(streamCache, key)
    }

    /**
     * The stream cache's length for [key] made the real one, [whole] (-1 not known), once a range from
     * [from] on turned out to start past the end. A transcode's first answer promises an estimated
     * length, the cache keeps it, and a song kept with it never counts as whole and sends readers past
     * its real end again; an unknown real length is dropped rather than kept wrong.
     */
    private fun forgetEstimate(key: String, from: Long, whole: Long) = runCatching {
        val had = ContentMetadata.getContentLength(streamCache.getContentMetadata(key))
        if (had == C.LENGTH_UNSET.toLong() || had == whole) return@runCatching
        val change = ContentMetadataMutations()
        when {
            whole >= 0 -> ContentMetadataMutations.setContentLength(change, whole)
            had > from -> change.remove(ContentMetadata.KEY_CONTENT_LENGTH)
            else -> return@runCatching
        }
        streamCache.applyContentMetadataMutations(key, change)
        // Its last piece may have come before its real length was known.
        streamAdded(streamCache, key)
        dev.nori.music.NoriLog.i("stream cache: $key ends at ${if (whole >= 0) whole else "an unknown byte"}, not the $had first promised")
    }

    /**
     * A radio station's stream at [url], straight from the network (a live stream is never cached), with
     * the station's announcements asked for: the source, and the bytes of music between two announcements
     * as the station answers (`icy-metaint`; 0 when it sends none).
     */
    internal fun openLive(url: String, ticket: Ticket): Pair<DataSource, Int> {
        val source = OkHttpDataSource.Factory(streamCalls(ticket)).createDataSource()
        try {
            ticket.opening()
            if (ticket.cancelled) throw java.io.InterruptedIOException("called off")
            source.open(DataSpec.Builder().setUri(Uri.parse(url)).setHttpRequestHeaders(mapOf("Icy-MetaData" to "1")).build())
            val every = source.responseHeaders.entries.firstOrNull { it.key.equals("icy-metaint", ignoreCase = true) }?.value?.firstOrNull()?.trim()?.toIntOrNull()
            return source to (every ?: 0)
        } catch (e: Exception) {
            runCatching { source.close() }
            throw e
        } finally {
            ticket.opened()
        }
    }

    /** The key [resolve] would give a song that is not downloaded, without building its URL; null for a source not in the profile. */
    fun streamKey(id: ItemKey): String? = settings.effective.value.let { client.streamKey(id, http.metered, it.wifi.ffi(), it.mobile.ffi()) }

    private fun SavedQuality.ffi() = StreamQuality(bitRate.coerceAtLeast(0).toUInt(), format)

    /** The download cache's key for [id]: its row's name for its file, the same from a member's profile and its group. Null before a profile is open. */
    fun downloadKey(id: ItemKey): String? = dev.nori.music.downloads.DownloadsJni.name(dev.nori.music.downloads.DownloadsJni.h, id.source, id.id)?.let { dev.nori.music.ffi.net.downloadKey(it) }

    /** Null for a source not in the profile. */
    fun downloadRequest(id: ItemKey): Pair<String, ByteArray>? {
        val quality = settings.effective.value.download.ffi()
        val url = client.downloadTarget(id, quality)?.url ?: return null
        return url to "${quality.bitRate}:${quality.format}".encodeToByteArray()
    }

    /**
     * The limit follows the setting without a restart; checked whenever a track is opened, so the
     * player picks a change up at the next song at the latest. A settings change applies it at once
     * through [setStreamLimitMb].
     */
    private fun applyStreamLimit() {
        val want = settings.effective.value.cacheMb * 1024L * 1024L
        if (streamEvictor.maxBytes != want) setStreamLimitMb(settings.effective.value.cacheMb)
    }

    /** Sets the streamed-music limit now; call off the main thread, it touches the disk. */
    fun setStreamLimitMb(mb: Int) {
        streamEvictor.maxBytes = mb * 1024L * 1024L
        streamEvictor.trim(streamCache)
    }

    fun streamBytes(): Long = runCatching { streamCache.cacheSpace }.getOrDefault(0L)
    fun downloadBytes(): Long = caches().sumOf { runCatching { it.cacheSpace }.getOrDefault(0L) } + (publicStore?.bytes() ?: 0L)

    /** What the downloads saved under [names] (the core's `ProfileDownloads::files`) hold in the download cache. */
    fun downloadBytes(names: Collection<String>): Long {
        val keys = names.map { dev.nori.music.ffi.net.downloadKey(it) }
        return caches().sumOf { cache -> keys.sumOf { runCatching { cache.getCachedBytes(it, 0, Long.MAX_VALUE) }.getOrDefault(0L) } } +
            (publicStore?.bytes(keys) ?: 0L)
    }

    /**
     * Forgets every streamed copy of [id], whatever quality it was fetched at. A finished download is
     * the permanent copy; the streamed one is the same bytes twice. Call off the main thread.
     */
    fun dropStreamCopies(id: ItemKey) {
        runCatching { streamEvictor.seed(streamCache) }
        // The key grammar is the core's, and so is the list of keys: it names this song's copies.
        for (key in streamEvictor.copies(id)) runCatching { streamCache.removeResource(key) }
    }

    /** Empties the streamed-music cache; downloads, covers and the index stay. Call off the main thread. */
    fun clearStream() {
        for (key in runCatching { streamCache.keys }.getOrDefault(emptySet())) runCatching { streamCache.removeResource(key) }
        streamEvictor.forget()
    }

    /**
     * A song asked for from past its end: the server's first answer promised an estimated length (a
     * transcode) beyond the real one. [whole] is the real length when the server said it, -1 when not.
     */
    class PastEnd(val whole: Long) : IOException("past the end of the song")

    companion object {
        /**
         * Whether [e] says a range started past the resource's end: the whole length the server gave
         * (`Content-Range: bytes * /N`), -1 when it gave none; null when [e] is some other failure (a
         * network that dropped is asked again, never taken for an end).
         */
        fun pastEnd(e: Throwable): Long? {
            var c: Throwable? = e
            while (c != null) {
                if (c is HttpDataSource.InvalidResponseCodeException) {
                    if (c.responseCode != 416) return null
                    val range = c.headerFields.entries.firstOrNull { it.key.equals("Content-Range", ignoreCase = true) }?.value?.firstOrNull()
                    return range?.let(::unsatisfiedRange) ?: -1L
                }
                if (c is DataSourceException && c.reason == PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE) return -1L
                c = c.cause
            }
            return null
        }

        /** The HTTP status the server answered [e] with, 0 when it did not answer (the network, a timeout). */
        fun httpStatus(e: Throwable): Int =
            generateSequence(e) { it.cause }.filterIsInstance<HttpDataSource.InvalidResponseCodeException>().firstOrNull()?.responseCode ?: 0

        /** The whole length in an unsatisfiable range's `Content-Range` (`bytes * /1000`); null when it names none. */
        fun unsatisfiedRange(v: String): Long? =
            v.trim().removePrefix("bytes").trim().takeIf { it.startsWith("*/") }?.substring(2)?.trim()?.toLongOrNull()

        /**
         * How much may be missing at the end of a song for it to count as whole: tags after the audio. The
         * player stops reading an MP3 where its frames end, so the ID3v1 tag after them (128 bytes) is never
         * fetched, and a song streamed through the player was never whole in the cache.
         */
        const val TAIL = 16 * 1024L

        /** Whether [cache] holds [key] from its first byte to its end, but perhaps a [TAIL]. */
        fun isWhole(cache: Cache, key: String): Boolean {
            val length = ContentMetadata.getContentLength(cache.getContentMetadata(key))
            return length > 0 && cache.getCachedLength(key, 0, length) >= length - TAIL
        }
    }
}
