package dev.nori.music.app.vm

import android.app.Application
import androidx.lifecycle.viewModelScope
import dev.nori.music.ffi.model.HistoryEntry
import dev.nori.music.ffi.library.HistoryAfter
import dev.nori.music.ffi.library.ServerHistory
import dev.nori.music.ffi.library.StatsPage
import dev.nori.music.ffi.library.StatsPeriod
import dev.nori.music.ffi.library.StatsSource
import dev.nori.music.ffi.SmartChange
import dev.nori.music.ffi.SmartRecord
import dev.nori.music.ffi.library.RuleTemplate
import dev.nori.music.ffi.library.RulesDraft
import dev.nori.music.ffi.library.rulesDraftJson
import dev.nori.music.ffi.library.rulesDraftNew
import dev.nori.music.ffi.library.rulesDraftOpen
import dev.nori.music.ffi.library.rulesTemplates
import dev.nori.music.ffi.model.CoreException
import dev.nori.music.app.ui.say
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.withContext

/** A smart playlist's rules and settings as the editor holds them. */
class SmartForm(val name: String, val public: Boolean, val draft: RulesDraft)

// The editor's form is the core's `RulesDraft`: what a new one holds, how a rule changes and how it is
// written and read back are all smart/rules/draft.rs. The rules are Navidrome's, kept on the server.
class SmartViewModel(app: Application) : NoriViewModel(app) {
    /** The starting points for a new playlist. */
    val templates: List<RuleTemplate> = rulesTemplates()
    private val _playlists = MutableStateFlow<List<dev.nori.music.ffi.model.Playlist>>(emptyList())
    /** The playlists a rule can ask about. */
    val playlists: StateFlow<List<dev.nori.music.ffi.model.Playlist>> = _playlists
    private val _record = MutableStateFlow<Load<SmartRecord>>(Load.Loading)
    /** The playlist being opened, as Navidrome has it. */
    val record: StateFlow<Load<SmartRecord>> = _record

    init {
        viewModelScope.launch { _playlists.value = runCatching { nori.library.playlists().first() }.getOrDefault(emptyList()) }
    }

    fun open(id: String) = viewModelScope.launch {
        _record.value = Load.Loading
        _record.value = try {
            Load.Ready(nori.library.smartOpen(id))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("smart playlist could not be opened", e)
            Load.Failed(say.smartFailure(e))
        }
    }

    /** What the form opens with: [record]'s rules, or a new draft. */
    fun formOf(record: SmartRecord?): SmartForm =
        if (record == null) SmartForm("", false, rulesDraftNew()) else SmartForm(record.name, record.public, rulesDraftOpen(record.rulesJson))

    /**
     * Saves [form]: a new playlist when [id] is blank, else what changed of [opened]. Null when saved;
     * otherwise what is wrong with the rules or why the server did not take them.
     */
    fun save(id: String, opened: SmartForm, form: SmartForm, onSaved: () -> Unit, onFailed: (String) -> Unit): String? {
        val rulesJson = try { rulesDraftJson(form.draft) } catch (e: CoreException.Smart) { return say.smartProblem(e.problem) }
        val name = form.name.trim().ifEmpty { say.smartPlaylist }
        viewModelScope.launch {
            try {
                if (id.isEmpty()) nori.library.smartCreate(name, form.public, rulesJson)
                else nori.library.smartUpdate(
                    id,
                    SmartChange(
                        name = name.takeIf { it != opened.name },
                        comment = null,
                        public = form.public.takeIf { it != opened.public },
                        rulesJson = rulesJson.takeIf { form.draft != opened.draft },
                    ),
                )
                onSaved()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("smart playlist could not be saved", e)
                onFailed(say.smartFailure(e))
            }
        }
        return null
    }

    fun delete(id: String, onDeleted: () -> Unit, onFailed: (String) -> Unit) = viewModelScope.launch {
        try {
            nori.library.smartDelete(id)
            onDeleted()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("smart playlist could not be deleted", e)
            onFailed(say.smartFailure(e))
        }
    }
}

class HistoryViewModel(app: Application) : NoriViewModel(app) {
    private val _entries = MutableStateFlow(Grown.empty<HistoryEntry>())
    val entries: StateFlow<List<HistoryEntry>> = _entries
    private val _stats = MutableStateFlow<StatsPage?>(null)
    /** The stats with their words and tiles, all the core's. */
    val stats: StateFlow<StatsPage?> = _stats
    private val pages = Pager(viewModelScope)
    /** Where the next page starts; null: at the first. */
    private var after: HistoryAfter? = null

    init { loadMore() }

    fun loadMore() = pages.next {
        val next = withContext(Dispatchers.IO) { nori.core.historyPage(after) }
        after = next.next
        _entries.value = _entries.value.plus(next.entries)
        after != null
    }

    private val _server = MutableStateFlow<ServerHistory?>(null)
    /** How the server account's history stood when its new plays were asked for; null before. */
    val server: StateFlow<ServerHistory?> = _server

    /** The server's new plays are asked for once, when they are first shown. */
    fun loadStats(period: StatsPeriod, source: StatsSource) = viewModelScope.launch {
        if (source == StatsSource.SERVER_ACCOUNT && _server.value == null) _server.value = logged("server history") { client().serverHistorySync() }
        val tzOffset = java.util.TimeZone.getDefault().getOffset(System.currentTimeMillis())
        _stats.value = runCatching { withContext(Dispatchers.IO) { nori.core.statsPage(period, source, tzOffset) } }.getOrNull()
    }

    fun clear() = viewModelScope.launch {
        runCatching { nori.library.clearHistory() }
            .onSuccess { pages.end(); _entries.value = Grown.empty() }
            .onFailure { dev.nori.music.NoriLog.w("history could not be cleared", it) }
    }
}
