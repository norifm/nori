package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.ffi.model.HistoryEntry
import dev.nori.music.ffi.library.HistoryAfter
import dev.nori.music.ffi.library.SmartPage
import dev.nori.music.ffi.library.ServerHistory
import dev.nori.music.ffi.library.StatsPage
import dev.nori.music.ffi.library.StatsPeriod
import dev.nori.music.ffi.library.StatsSource
import dev.nori.music.ffi.library.SmartEdit
import dev.nori.music.ffi.model.SmartPlaylist
import dev.nori.music.ffi.library.smartEditPrepare
import dev.nori.music.app.ui.say
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import dev.nori.music.net.said
import kotlinx.coroutines.withContext

// The editor's form is the core's `SmartEdit`: what a new one holds, how a rule changes and how it is
// written and read back are all smart/draft.rs.

class SmartViewModel(app: Application) : NoriViewModel(app) {
    private val _saved = MutableStateFlow<List<SmartPlaylist>>(emptyList())
    val saved: StateFlow<List<SmartPlaylist>> = _saved
    val defaults: List<SmartPlaylist> = nori.library.smartDefaults()
    private val _songs = MutableStateFlow<Load<SmartPage>>(Load.Loading)
    /** The playlist's songs and their caption, both the core's. */
    val songs: StateFlow<Load<SmartPage>> = _songs

    // The list, a playlist's page and the editor have one each: a change made in one is read by all.
    init { viewModelScope.launch { nori.library.smartVersion.collect { runCatching { nori.library.smartPlaylists() }.onSuccess { _saved.value = it } } } }

    private val _failures = kotlinx.coroutines.flow.MutableSharedFlow<String>(extraBufferCapacity = 4)
    /** What could not be saved or deleted, in words. */
    val failures: kotlinx.coroutines.flow.SharedFlow<String> = _failures

    fun find(id: String): SmartPlaylist? = (_saved.value + defaults).firstOrNull { it.id == id }

    fun open(json: String) = viewModelScope.launch {
        _songs.value = Load.Loading
        _songs.value = try {
            Load.Ready(nori.library.smartPage(json))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("smart playlist could not be evaluated", e)
            Load.Failed(say.smartFailure(e))
        }
    }

    /** Null when saved; otherwise what is wrong with the definition. */
    fun save(draft: SmartEdit, onSaved: (String) -> Unit): String? {
        val ready = smartEditPrepare(draft)
        ready.error?.let { return say.smartProblem(it) }
        viewModelScope.launch {
            runCatching { nori.library.smartSave(ready.id, ready.name.ifEmpty { say.smartPlaylist }, ready.json) }
                .onSuccess(onSaved)
                .onFailure { dev.nori.music.NoriLog.w("smart playlist could not be saved", it); _failures.tryEmit(it.said ?: say.saidFailed) }
        }
        return null
    }

    fun delete(id: String) = viewModelScope.launch {
        runCatching { nori.library.smartDelete(id) }.onFailure { dev.nori.music.NoriLog.w("smart playlist could not be deleted", it); _failures.tryEmit(it.said ?: say.saidFailed) }
    }

}

class HistoryViewModel(app: Application) : NoriViewModel(app) {
    private val _entries = MutableStateFlow<Load<Grown<HistoryEntry>>>(Load.Loading)
    val entries: StateFlow<Load<List<HistoryEntry>>> = _entries
    private val _failures = kotlinx.coroutines.flow.MutableSharedFlow<String>(extraBufferCapacity = 1)
    /** Why the history could not be cleared, to be said. */
    val failures: kotlinx.coroutines.flow.SharedFlow<String> = _failures
    private val _stats = MutableStateFlow<Load<StatsPage>>(Load.Loading)
    /** The stats with their words and tiles, all the core's. */
    val stats: StateFlow<Load<StatsPage>> = _stats
    private val pages = Pager(viewModelScope) { e ->
        if (_entries.value !is Load.Ready) _entries.value = Load.Failed(say.pageFailure(e))
    }
    /** Where the next page starts; null: at the first. */
    private var after: HistoryAfter? = null

    init { loadMore() }

    fun loadMore() = pages.next {
        val next = withContext(Dispatchers.IO) { nori.core.historyPage(after) }
        after = next.next
        val current = (_entries.value as? Load.Ready)?.data ?: Grown.empty()
        _entries.value = Load.Ready(current.plus(next.entries))
        after != null
    }

    private val _server = MutableStateFlow<ServerHistory?>(null)
    /** How the server account's history stood when its new plays were asked for; null before. */
    val server: StateFlow<ServerHistory?> = _server

    /** The server's new plays are asked for once, when they are first shown. */
    suspend fun loadStats(period: StatsPeriod, source: StatsSource) {
        _stats.value = Load.Loading
        val asks = source == StatsSource.SERVER_ACCOUNT && _server.value == null
        val first = statsRead(period, source, false)
        // An undated snapshot already came from the provider. Only dated plays need a sync.
        if (asks && first is Load.Ready && first.data.dated) {
            if (first.data.stats.plays > 0u) _stats.value = first
            _stats.value = statsRead(period, source, true)
        } else {
            _stats.value = first
        }
    }

    private suspend fun statsRead(period: StatsPeriod, source: StatsSource, sync: Boolean): Load<StatsPage> = try {
        val tzOffset = java.util.TimeZone.getDefault().getOffset(System.currentTimeMillis())
        val page = withContext(Dispatchers.IO) { client().listeningStats(period, source, tzOffset, sync) }
        page.server?.let { _server.value = it }
        Load.Ready(page)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Load.Failed(say.pageFailure(e))
    }

    fun clear() = viewModelScope.launch {
        runCatching { nori.library.clearHistory() }
            .onSuccess { pages.end(); _entries.value = Load.Ready(Grown.empty()) }
            .onFailure { dev.nori.music.NoriLog.w("history could not be cleared", it); _failures.tryEmit(it.said ?: say.saidFailed) }
    }
}
