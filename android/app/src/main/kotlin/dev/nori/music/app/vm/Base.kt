package dev.nori.music.app.vm

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope as endedWithViewModel
import dev.nori.music.caught
import dev.nori.music.Nori
import dev.nori.music.ffi.library.Pages
import dev.nori.music.NoriLog
import dev.nori.music.app.KeptUi
import dev.nori.music.app.ui.say
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.stateIn

/** How long a page rests between two tries, as when a network came back that leads nowhere. */
private const val RETRY_REST_MS = 5_000L

/** What a screen is showing while its data is on the way. */
sealed interface Load<out T> {
    data object Loading : Load<Nothing>
    data class Ready<T>(val data: T) : Load<T>
    /** It could not be read; [retry] reads it again, where the page can. */
    data class Failed(val message: String, val retry: (() -> Unit)? = null) : Load<Nothing>
}

/**
 * A list that pages grow at the end. Each page is added to one shared
 * array and published as a new view of it, whose [size] fixes what it shows, so a page costs its own
 * length. Views already handed out never change: only the newest view appends in place, and anything
 * else (a page answered twice, a stale view growing) starts a new array.
 *
 * Equal only to itself: a new page is always a change, and comparing two long lists element by element
 * on every page is the cost this exists to avoid.
 */
class Grown<T> private constructor(private val backing: ArrayList<T>, override val size: Int) : AbstractList<T>(), RandomAccess {
    override fun get(index: Int): T {
        if (index < 0 || index >= size) throw IndexOutOfBoundsException("$index of $size")
        return backing[index]
    }

    /** This list with [page] in place of everything from [offset] on. */
    fun from(offset: Int, page: List<T>): Grown<T> {
        val keep = minOf(offset, size)
        if (keep == size && size == backing.size) {
            backing.addAll(page)
            return Grown(backing, backing.size)
        }
        val fresh = ArrayList<T>(keep + page.size)
        fresh.addAll(backing.subList(0, keep))
        fresh.addAll(page)
        return Grown(fresh, fresh.size)
    }

    /** This list with [page] after it. */
    operator fun plus(page: List<T>): Grown<T> = from(size, page)

    override fun equals(other: Any?): Boolean = this === other
    override fun hashCode(): Int = System.identityHashCode(this)

    companion object {
        fun <T> empty(): Grown<T> = Grown(ArrayList(), 0)
    }
}

/**
 * ViewModels hold every decision; composables only draw their state and call
 * their functions. Replacing the UI means replacing the ui package, nothing else.
 */
abstract class NoriViewModel(app: Application) : AndroidViewModel(app) {
    protected val nori: Nori = Nori.get(app)

    /** The view model's own scope, ended with it, where what a launch throws is logged ([caught]). */
    protected val viewModelScope: CoroutineScope = CoroutineScope(endedWithViewModel.coroutineContext + caught)

    /**
     * Collected only while a screen is looking, and for five seconds after, so a rotation does not refetch. One
     * that failed is read again when asked ([Load.Failed.retry]), and once more as the device gets a network.
     */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    protected fun <T> Flow<T>.asLoad(): StateFlow<Load<T>> {
        val source = this
        val tries = MutableStateFlow(0)
        var again = false
        val retry = { again = true; tries.value++; Unit }
        return tries.flatMapLatest {
            source.map<T, Load<T>> { Load.Ready(it) }
                // Only over a failure: a page read again as it comes back into sight keeps what it shows.
                .onStart { if (again) emit(Load.Loading); again = false }
                .catch {
                    NoriLog.w("page load failed", it)
                    emit(Load.Failed(say.pageFailure(it), retry))
                    networkReturned()
                    retry()
                }
        }.stateIn(viewModelScope, KeptUi.pages(SharingStarted.WhileSubscribed(5_000)), Load.Loading)
    }

    /** [again] once the network is back, as long as [failed] has a failure and [shown], what the page draws, is
     * on screen: a page left waits for its next visit, and tries again then. */
    protected fun retryWhenBack(failed: Flow<Load.Failed?>, shown: MutableStateFlow<*>, again: () -> Unit) {
        var left = false
        viewModelScope.launch {
            combine(failed.map { it != null }, shown.subscriptionCount.map { it > 0 }.distinctUntilChanged(), ::Pair).collectLatest { (failing, seen) ->
                if (!failing || !seen) { left = failing; return@collectLatest }
                if (!left) networkReturned()
                left = false
                again()
            }
        }
    }

    /** When [networkReturned] last said so (elapsed realtime). */
    private var returnedAt = -RETRY_REST_MS

    /** Waits until the device gets another network than the one it has now, or is let on it again. Asked again
     * at once, as when that network led nowhere, it rests first. */
    protected suspend fun networkReturned() {
        // Waited for first: the network may come while it rests.
        awaitNetwork()
        kotlinx.coroutines.delay(returnedAt + RETRY_REST_MS - android.os.SystemClock.elapsedRealtime())
        returnedAt = android.os.SystemClock.elapsedRealtime()
    }

    private suspend fun awaitNetwork() {
        val had = getApplication<Application>().getSystemService(android.net.ConnectivityManager::class.java)?.activeNetwork
        kotlinx.coroutines.flow.callbackFlow {
            val follower = object : dev.nori.music.net.NetworkWatch.Follower<android.net.Network, android.net.NetworkCapabilities> {
                override fun available(network: android.net.Network) { if (network != had) trySend(Unit) }
                override fun unblocked(network: android.net.Network) { trySend(Unit) }
            }
            // The app follows it while in front: one more listener, no registration of its own.
            nori.http.watch.follow(follower)
            awaitClose { nori.http.watch.leave(follower) }
        }.first()
    }

    /** [read] anew each time the profile in use opens: a group once its members are open, again after one is added or removed. */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    protected fun <T> eachOpening(read: () -> Flow<T>): Flow<T> = nori.opens.map { it.second }.distinctUntilChanged().flatMapLatest { read() }

    /** The library may stay subscribed during a brief outage, even as the owner edits its files. */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    protected fun <T> Flow<T>.asLibraryLoad(): StateFlow<Load<T>> =
        nori.library.readableVersion.flatMapLatest { this@asLibraryLoad }.asLoad()

    /** Start paged lists over when the profile reopens or its owner returns. A hidden
     * tab waits until it is shown, so a reconnect cannot fetch every list at once. */
    protected fun resetPagesWhenReopened(items: MutableStateFlow<*>, reset: () -> Unit) {
        viewModelScope.launch {
            nori.opens.map { it.second }.distinctUntilChanged().drop(1).collect { reset() }
        }
        viewModelScope.launch {
            nori.library.readableVersion.drop(1).collectLatest {
                items.subscriptionCount.first { it > 0 }
                reset()
            }
        }
    }

    /** A profile with Favorites can show Filter without reading tags. Start with the first
     * subscriber and reuse the menu across openings until the profile or its index changes. */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    protected fun filterFacets(albums: Boolean, scope: dev.nori.music.ffi.library.LibraryFilter?) =
        combine(nori.opens, nori.reportedRules) { (_, core), _ -> core to nori.rules.indexed }.distinctUntilChanged()
            .flatMapLatest { (_, indexed) ->
                if (!indexed) flowOf(null)
                else nori.library.indexVersion.map { runCatching { nori.library.filterChoices(albums, scope) }.getOrNull() }
            }.stateIn(viewModelScope, SharingStarted.Lazily, null)

    /** The profile's client for a suspend call made from the main thread: opened, if it is not yet, on an IO thread. */
    protected suspend fun client(): dev.nori.music.ffi.Client = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { nori.client }

    fun cover(id: String?, size: Int): String? = nori.library.coverUrl(id, size)

    /** Cover [id]'s addresses that stand in while the one for a view of [size] comes (the core's `cover_stand_ins`). */
    fun coverStandIns(id: String?, size: Int): List<String?> = dev.nori.music.ffi.coverStandIns(size.toUInt()).map { cover(id, it.toInt()) }
}

/**
 * A list read a page at a time in [scope], as the core's paging decides (`paged::Pages`): one page on its
 * way at a time, none asked for after the last, and a page that could not be read asked for again with
 * the next [next] (a scroll back to the end).
 */
class Pager(private val scope: CoroutineScope, private val onFailure: (Exception) -> Unit = {}) {
    /** Reads on after a list that had ended; a page on its way stays so. */
    fun reopen() { if (reading?.isActive != true) pages.reset() }

    private val pages = Pages()
    private var reading: Job? = null

    /** Reads the next page with [read], which says whether more come after it. */
    fun next(read: suspend () -> Boolean) {
        val page = pages.ask() ?: return
        reading = scope.launch {
            try {
                pages.answered(page, read())
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                NoriLog.w("page read", e)
                pages.failed(page)
                onFailure(e)
            }
        }
    }

    /** From the first page again; a page on its way is dropped. */
    fun reset() {
        reading?.cancel()
        pages.reset()
    }

    /** Nothing more to read; a page on its way is dropped. */
    fun end() {
        reading?.cancel()
        pages.end()
    }
}
