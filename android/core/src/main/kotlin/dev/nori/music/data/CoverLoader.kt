package dev.nori.music.data

import android.app.Activity
import android.app.ActivityManager
import android.app.Application
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.os.Bundle
import androidx.collection.LruCache
import dev.nori.music.SafeHandler
import dev.nori.music.look.CoverLook
import dev.nori.music.look.CoverPixels
import java.io.File

/** Count from app startup. A worker can attach the loader between any two activity callbacks. */
internal class CoverVisibility {
    private var started = 0
    private var show: ((Boolean) -> Unit)? = null

    @Synchronized fun attach(show: (Boolean) -> Unit) {
        this.show = show
        show(started > 0)
    }

    @Synchronized fun start() {
        if (started++ == 0) show?.invoke(true)
    }

    @Synchronized fun stop() {
        if (--started == 0) show?.invoke(false)
    }
}

/** Decoded covers, counted in bytes. Widgets and requests already in flight can add more after the last activity stops. */
internal abstract class CoverMemory<V : Any>(private val visibleBytes: Int, hiddenShare: Double) : LruCache<Long, V>(visibleBytes) {
    private val hiddenBytes = (visibleBytes * hiddenShare).toInt().coerceAtLeast(1)

    fun show(shown: Boolean) = resize(if (shown) visibleBytes else hiddenBytes)

    // A UI_HIDDEN callback can follow the activity stop. Don't halve the hidden budget again.
    fun runningLow() = trimToSize(visibleBytes / 2)
}

/**
 * The app's covers. The core fetches them (through the app's own transport, so they ride the API's
 * connection), keeps the server's files on disk and decodes each straight into a Bitmap at the size its
 * view draws it at (crates/covers, through [CoverPixels]); this only keeps the Bitmaps and hands them to
 * the screens on the main thread.
 *
 * The Bitmaps are kept here, not in the core, because a Bitmap is a Java object: an LRU by bytes, per
 * cover address, sized as the core says (`cover_rules`' share of the app's memory class). Each address
 * keeps its largest picture: a row's thumbnail is drawn from the grid's larger one rather than decoded
 * again, and a view that needs more than is kept is shown what is kept while the larger one comes.
 *
 * Covers are hardware Bitmaps from Android 9 (decoded in software on a loader thread and copied to the
 * GPU there, so no frame pays the upload), except over a PowerVR GPU (`nori_covers::hardware_bitmaps`),
 * and a JPEG is RGB_565: half the memory, twice the covers.
 */
class CoverLoader private constructor(context: Context) {
    /** A picture kept for an address; [whole] when it is the file's own size, so no view can want it bigger. */
    class Kept(val url: String, val bitmap: Bitmap, val whole: Boolean) {
        /** Whether it is enough for a view [width] x [height] pixels. */
        fun fits(width: Int, height: Int): Boolean = whole || bitmap.width >= width && bitmap.height >= height
    }

    private val app = context.applicationContext
    private val main = SafeHandler()

    /** Cheap to open: the core reads its directory on the loader's first thread, not here. */
    private val loader = CoverPixels.open(dev.nori.music.Nori.get(app).coverNet.uniffiCloneHandle(), File(app.cacheDir, DIR).path, File(app.filesDir, KEPT_DIR).path, Covers.rules.diskBytes.toLong(), CoverPixels.hardware, true)

    /** The loader for the player's cast; open for as long as the app runs. */
    internal val handle: Long get() = loader

    /** By [key], so a cover asked for through the server's other address is the one already kept. */
    private val memory = object : CoverMemory<Kept>(memoryBytes(app), Covers.rules.hiddenShare) {
        override fun sizeOf(key: Long, value: Kept): Int = value.bitmap.allocationByteCount
    }

    private fun show(shown: Boolean) {
        CoverPixels.show(loader, shown)
        memory.show(shown)
    }

    init {
        // What Coil did with its memory cache: everything goes when the app is in the background and
        // the system is short, half of it when the app is running low. The loader's threads and their
        // buffers go too: a cover asked for later starts a thread again.
        app.registerComponentCallbacks(object : ComponentCallbacks2 {
            override fun onTrimMemory(level: Int) {
                @Suppress("DEPRECATION")
                if (level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND) memory.evictAll()
                else if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW) memory.runningLow()
                @Suppress("DEPRECATION")
                if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW) CoverPixels.rest(loader)
            }

            override fun onConfigurationChanged(newConfig: Configuration) {}

            @Deprecated("Deprecated in Java")
            override fun onLowMemory() {
                memory.evictAll()
                CoverPixels.rest(loader)
            }
        })
    }

    /** The screen is gone, not only hidden: the covers it drew go with it, and come from the disk again. */
    fun letGo() {
        memory.evictAll()
        CoverPixels.rest(loader)
    }

    /** What is kept for [url], at whatever size; nothing while it has no key. */
    fun kept(url: String): Kept? = key(url).takeIf { it != NO_KEY }?.let(memory::get)

    /**
     * Of [urls] (a cover's own address first, then its stand-ins'), the one whose picture kept here stands
     * in while the cover's own comes, as the core picks (`CoverPixels.standIn`); null for none.
     */
    fun standIn(urls: List<String?>): Kept? {
        val kept = urls.map { u -> u?.let(::kept) }
        val at = CoverPixels.standIn(LongArray(kept.size) { i -> kept[i]?.bitmap?.let { it.width.toLong() * it.height } ?: 0L })
        return kept.getOrNull(at)
    }

    /** What the cover at [url] is kept under: the same through either of its server's addresses and any token; [NO_KEY] when the core could not say. */
    fun key(url: String): Long = CoverPixels.key(loader, url)

    /** Bytes of the Bitmaps kept in memory, and how many there are: for the perf report's memory line. */
    fun keptBytes(): Long = memory.size().toLong()
    fun keptCount(): Int = memory.snapshot().size

    /** The addresses of the covers kept in memory: covers the app has shown, for the benchmark to load again. */
    fun keptAddresses(): List<String> = memory.snapshot().values.map { it.url }

    /**
     * Asks for the cover at [url] for a view [width] x [height] pixels (0 x 0: at the file's own size, at
     * most 2048 a side).
     * [done] is called on the main thread with the Bitmap, or null when there is none (no such cover, a
     * format the core does not decode, the network), unless the request is cancelled first. Main thread.
     */
    fun load(url: String, width: Int, height: Int, done: (Bitmap?) -> Unit): Request {
        // A widget waits for one answer. An older download can stand in if the network is down.
        var fallback: Bitmap? = null
        return request(url, width, height) { bitmap, status ->
            if (status == CoverPixels.STAND_IN) fallback = bitmap else done(bitmap ?: fallback)
        }
    }

    /**
     * [load], told why there is no picture: [done] gets the Bitmap and [CoverPixels.OK], or null and what
     * stopped it ([CoverPixels.UNKNOWN], [CoverPixels.CLOSED], [CoverPixels.NETWORK] plus the failure's
     * kind, [CoverPixels.HTTP] plus the status, ...). Before it, the first of [standIns] kept on disk
     * or an older download when offline may come with [CoverPixels.STAND_IN].
     */
    fun request(url: String, width: Int, height: Int, standIns: List<String> = emptyList(), done: (Bitmap?, Int) -> Unit): Request =
        Request(url, width, height, false, standIns, done).also { it.start() }

    /**
     * Decodes [urls] into memory from what the device keeps (memory, disk), each to fit [side] pixels square,
     * and returns once each has its answer: a page drawing them next finds them here and draws them at once
     * (a view wanting more is shown these while its own comes). A cover not kept is left for its view to
     * fetch; nothing waits on the network. Main thread.
     */
    suspend fun keepFromDevice(urls: Collection<String>, side: Int) {
        val left = urls.filterTo(LinkedHashSet()) { kept(it)?.fits(side, side) != true && !Covers.isProvider(it) }
        if (left.isEmpty()) return
        kotlinx.coroutines.suspendCancellableCoroutine { c ->
            var waiting = left.size
            val asked = left.map { url -> Request(url, side, side, true) { _, _ -> if (--waiting == 0 && c.isActive) c.resumeWith(Result.success(Unit)) }.also { it.start() } }
            c.invokeOnCancellation { main.post { asked.forEach { it.cancel() } } }
        }
    }

    /**
     * Warms covers that are about to be drawn: fetched and decoded at their own size, into memory, so they
     * are simply there when their views appear. A server's cover is a small rendition; one of the device's
     * own files is whatever the file holds, so with [side] it is decoded to that, as its view asks. Main thread.
     */
    fun prefetch(url: String, side: Int = 0) {
        val at = if (Covers.isLocal(url)) side else 0
        val here = kept(url)
        if (Covers.isProvider(url) || here?.whole == true || at > 0 && here?.fits(at, at) == true || !prefetching.add(url)) return
        load(url, at, at) { prefetching.remove(url) }
    }

    /**
     * The covers [prefetch] has asked for and not had yet. A grid scrolled a row at a time asks again
     * for the next screenful while it is still decoding, and each repeat would cross into the core and
     * back for a cover already on its way. Main thread only, as is every call back.
     */
    private val prefetching = HashSet<String>()

    /** Fetches the cover at [url] onto the disk, not decoded, behind every cover a view is waiting for. */
    fun warm(url: String) = CoverPixels.warm(loader, url)

    /** Keeps [covers], the covers of a profile's downloads, and lets go of the rest it kept. Blocks; off the main thread. */
    fun keepOnly(covers: dev.nori.music.ffi.DownloadCovers) = CoverPixels.keepOnly(loader, covers.owner, covers.urls.joinToString("\n"))

    /** A cover's own page and its page on AMOLED black, each null when it was not asked for. */
    class Pages(val plain: CoverLook.Colours?, val black: CoverLook.Colours?)

    /**
     * The pages for the cover at [url], its own ([plain]) and on AMOLED [black], worked out by the core from the
     * cover's own pixels, decoded once to fit [side]: no Bitmap in between but the wash it draws into.
     * Null when there is no cover. Reads the disk and, unless [kept] (the file on disk only: null for one not
     * kept), may wait for the network: off the main thread.
     */
    fun colours(url: String, side: Int, plain: Boolean, black: Boolean, kept: Boolean = false): Pages? {
        val out = if (plain) IntArray(CoverLook.LEN) else null
        val wash = if (plain) Bitmap.createBitmap(CoverLook.WASH, CoverLook.WASH, Bitmap.Config.ARGB_8888) else null
        val onBlack = if (black) IntArray(CoverLook.LEN) else null
        val got = CoverPixels.colours(loader, url, side, kept, out, wash, onBlack)
        if (got == 0) return null
        return Pages(
            plain = if (got and CoverPixels.PLAIN != 0 && out != null) CoverLook.Colours(out, if (got and CoverPixels.WASH != 0) wash else null) else null,
            black = if (got and CoverPixels.BLACK != 0 && onBlack != null) CoverLook.Colours(onBlack, null) else null,
        )
    }

    /** Views that gave up on their cover for want of the network, each asked again once it comes back. Main thread. */
    private val backs = LinkedHashSet<Back>()
    private var callback: android.net.ConnectivityManager.NetworkCallback? = null
    /** The network the views were last asked again on: registering reports it at once, which is no news. */
    private var askedOn: android.net.Network? = null

    private class Back(val run: () -> Unit)

    /**
     * Runs [run] on the main thread the next time the phone's network comes up, for a view that settled
     * on its placeholder for want of the network. Returns what takes it back. The network is watched only
     * while a view waits; a callback only, nothing polls. Main thread.
     */
    fun whenBack(run: () -> Unit): () -> Unit {
        val b = Back(run)
        backs += b
        if (callback == null) {
            val connectivity = app.getSystemService(android.net.ConnectivityManager::class.java)
            // Registering calls onAvailable at once for a network already up; views that failed with the
            // network up are then asked again once, which a server's hiccup deserves anyway.
            val cb = object : android.net.ConnectivityManager.NetworkCallback() {
                // On the main thread (the handler below).
                override fun onAvailable(network: android.net.Network) {
                    if (callback !== this || network == askedOn) return
                    askedOn = network
                    val due = backs.toList()
                    backs.clear()
                    unwatch()
                    due.forEach { it.run() }
                }
            }
            runCatching { connectivity?.registerDefaultNetworkCallback(cb, main) }.onSuccess { callback = cb }
        }
        return {
            backs.remove(b)
            if (backs.isEmpty()) unwatch()
        }
    }

    private fun unwatch() {
        val cb = callback ?: return
        callback = null
        runCatching { app.getSystemService(android.net.ConnectivityManager::class.java)?.unregisterNetworkCallback(cb) }
    }

    /** Deletes the covers on the disk; they are fetched again as they are shown. Off the main thread. */
    fun clearDisk() = CoverPixels.clear(loader)

    /** Keeps [bitmap] for [url] unless a larger picture of it is kept already. */
    private fun keep(url: String, bitmap: Bitmap, whole: Boolean) {
        val key = key(url)
        if (key == NO_KEY) return
        val old = memory.get(key)
        if (old == null || whole && !old.whole || bitmap.width * bitmap.height > old.bitmap.width * old.bitmap.height) memory.put(key, Kept(url, bitmap, whole))
    }

    /**
     * One view's request. The core calls it back on a loader thread; it posts itself to the main thread,
     * where it keeps the picture and hands it on. [cancel] (main thread) lets the core's side go at once;
     * a call back already posted is then dropped when it arrives.
     */
    inner class Request internal constructor(
        private val url: String,
        private val width: Int,
        private val height: Int,
        private val kept: Boolean,
        private val standIns: List<String> = emptyList(),
        private val then: (Bitmap?, Int) -> Unit,
    ) : CoverPixels.Waiter, Runnable {
        private val ticket = java.util.concurrent.atomic.AtomicLong(0L)
        private val over = java.util.concurrent.atomic.AtomicBoolean(false)
        @Volatile private var got: Bitmap? = null
        @Volatile private var status = CoverPixels.OK

        internal fun start() {
            val t = CoverPixels.request(loader, url, standIns.takeIf { it.isNotEmpty() }?.toTypedArray(), width, height, kept, this)
            if (t == 0L) { over.set(true); then(null, CoverPixels.UNREADABLE); return }
            ticket.set(t)
            if (over.get()) CoverPixels.cancel(ticket.getAndSet(0L))
        }

        /** On a loader thread. A stand-in is handed on by itself; the cover's own comes after it. */
        override fun done(bitmap: Bitmap?, status: Int) {
            if (status == CoverPixels.STAND_IN) {
                if (bitmap != null) main.post { if (!over.get()) then(bitmap, CoverPixels.STAND_IN) }
                return
            }
            got = bitmap
            this.status = status
            main.post(this)
        }

        /** Back on the main thread with the call back. */
        override fun run() {
            if (!over.compareAndSet(false, true)) return
            CoverPixels.cancel(ticket.getAndSet(0L))
            val b = got
            got = null
            // Smaller than asked for, or asked for at its own size: that is the whole picture.
            if (b != null) keep(url, b, width == 0 || b.width < width || b.height < height)
            then(b, status)
        }

        /** The view has gone: its cover is not wanted, and it is not handed on. */
        fun cancel() {
            if (!over.compareAndSet(false, true)) return
            CoverPixels.cancel(ticket.getAndSet(0L))
        }
    }

    companion object {
        /** The disk cache's directory in the app's cache dir. */
        const val DIR = "art"

        /** Where the covers of downloads are kept, in the app's files dir: Android never clears it to make room. */
        const val KEPT_DIR = "download-covers"

        /** [key] of an address the core could not key (`CoverPixels.key` failed): nothing is kept under it. */
        const val NO_KEY = 0L

        private val visibility = CoverVisibility()

        /** Playback can keep the process important even with no visible activities. */
        fun trackActivities(app: Application) {
            app.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
                override fun onActivityStarted(activity: Activity) = visibility.start()
                override fun onActivityStopped(activity: Activity) = visibility.stop()
                override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}
                override fun onActivityResumed(activity: Activity) {}
                override fun onActivityPaused(activity: Activity) {}
                override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}
                override fun onActivityDestroyed(activity: Activity) {}
            })
        }

        @Volatile private var one: CoverLoader? = null

        fun get(context: Context): CoverLoader = one ?: synchronized(this) {
            one ?: CoverLoader(context).also {
                visibility.attach(it::show)
                one = it
            }
        }

        /** The core's share (`cover_rules`) of the memory class the app runs in, in bytes. */
        private fun memoryBytes(context: Context): Int {
            val am = context.getSystemService(ActivityManager::class.java)
            val large = context.applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_LARGE_HEAP != 0
            val mb = if (large) am.largeMemoryClass else am.memoryClass
            return (mb * 1024.0 * 1024.0 * Covers.rules.memoryShare).toInt()
        }
    }
}
