package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.ffi.model.SearchResult
import dev.nori.music.ffi.library.SearchGroup
import dev.nori.music.ffi.library.SearchKind
import dev.nori.music.ffi.library.SearchLayout
import dev.nori.music.ffi.SearchSession
import dev.nori.music.ffi.library.SearchShown
import dev.nori.music.ffi.library.SearchView
import dev.nori.music.net.said
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** What the search screen shows: the core's view of the search (`search.rs`), and the recent searches. */
data class SearchUi(
    val query: String = "",
    val answer: SearchShown = SearchShown.Blank,
    val libraryOnly: Boolean = false,
    /** The kind chips after All, and the one lit (null: All). */
    val kinds: List<SearchKind> = emptyList(),
    val kind: SearchKind? = null,
    /** The results page the core laid out over the answer shown. */
    val layout: SearchLayout = SearchLayout(null, emptyList()),
    /** The kinds the server has another page of, and the one on its way (the core's `more_to_load`). */
    val moreToLoad: List<SearchKind> = emptyList(),
    val loadingMore: SearchKind? = null,
    /** What each plugin found, below the answer whatever its state; none of them empty. */
    val groups: List<SearchGroup> = emptyList(),
    /** The view shown: the core numbers them in the order it made them. */
    val turn: ULong = 0u,
    val history: List<String> = emptyList(),
) {
    // Not the view's text: the field is set only as typed ([SearchViewModel.setQuery]), and a view answering
    // an earlier keystroke would put that keystroke's text back over newer typing. Nor a view made before the
    // one shown: an answer that crossed a tap on its way here would put the kind picked back to All.
    internal fun with(v: SearchView) = if (query.trim() != v.query || v.turn < turn) this else copy(turn = v.turn, answer = v.answer, libraryOnly = v.libraryOnly, kinds = v.kinds, kind = v.kind, layout = v.layout, moreToLoad = v.moreToLoad, loadingMore = v.loadingMore, groups = v.groups)
}

/** The results the answer puts on screen: none before there are any (the recent searches show), none at all when the server found nothing. */
val SearchShown.results: SearchResult?
    get() = when (this) {
        SearchShown.Blank -> null
        is SearchShown.Asking -> index
        is SearchShown.Failed -> index
        is SearchShown.Found -> result
        SearchShown.NothingFound -> NO_RESULTS
    }

internal val NO_RESULTS = SearchResult(artists = emptyList(), albums = emptyList(), songs = emptyList(), playlists = emptyList())

/**
 * Live search in two layers. Every keystroke is answered at once from the offline index; once typing
 * pauses the server is asked too, because only the server (octo-fiesta) knows about tracks that are not
 * in the library yet. A newer keystroke cancels the request in flight, socket included. Which answer is
 * still worth showing, and what the screen then says, is the core's [SearchSession].
 */
/** What an empty search offers to browse. */
data class Browse(val genres: List<dev.nori.music.ffi.library.GenreTile> = emptyList(), val decades: List<dev.nori.music.ffi.library.Decade> = emptyList())

@OptIn(FlowPreview::class)
class SearchViewModel(app: Application, private val handle: androidx.lifecycle.SavedStateHandle) : NoriViewModel(app) {
    private val session = SearchSession()
    /** What is in the field, as typed; the session is told off the main thread. */
    private val text = MutableStateFlow(handle.get<String>(TYPED).orEmpty())
    private val query = MutableStateFlow("")
    private val _ui = MutableStateFlow(SearchUi(query = text.value))
    val ui: StateFlow<SearchUi> = _ui
    private val localLimit by lazy { dev.nori.music.ffi.library.librarySizes().localSearch }

    /** What an empty search offers to browse, from the offline index: its biggest genres and its decades. */
    val browse: StateFlow<Browse> = kotlinx.coroutines.flow.flow {
        emit(Browse(runCatching { nori.library.genreTiles(dev.nori.music.ffi.library.searchGenresShown().toInt()) }.getOrDefault(emptyList()), runCatching { nori.library.decades() }.getOrDefault(emptyList())))
    }.stateIn(viewModelScope, kotlinx.coroutines.flow.SharingStarted.WhileSubscribed(5_000), Browse())

    init {
        viewModelScope.launch {
            try {
                val history = nori.library.searchHistory()
                _ui.update { it.copy(history = history) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("search history could not be read", e)
            }
        }
        // The search open when Android ended the process, its kind picked once the core knows the words.
        var kind = handle.get<String>(KIND)?.let { k -> SearchKind.entries.firstOrNull { it.name == k } }
        viewModelScope.launch {
            text.collectLatest { t ->
                val v = logged("search typed") { withContext(Dispatchers.Default) { session.typed(t) } } ?: return@collectLatest
                _ui.update { it.with(v) }
                query.value = v.query
                kind?.let { pick(it) }
                kind = null
            }
        }
        viewModelScope.launch {
            query.collectLatest { q ->
                if (q.isBlank()) return@collectLatest
                val v = runCatching { withContext(Dispatchers.IO) { session.local(nori.core, q, localLimit) } }.getOrNull() ?: return@collectLatest
                _ui.update { it.with(v) }
            }
        }
        // A plugin turned off takes its group along.
        viewModelScope.launch {
            nori.plugins.cards.collect {
                val v = logged("search plugins") { withContext(Dispatchers.IO) { session.pluginsChanged(nori.client) } } ?: return@collect
                _ui.update { it.with(v) }
            }
        }
        viewModelScope.launch {
            query.combine(nori.library.playlistsVersion) { q, _ -> q }
                .debounce { if (it.isBlank()) 0L else dev.nori.music.ffi.library.liveSearchDelayMs() }.collectLatest { q ->
                if (q.isBlank()) return@collectLatest
                try {
                    nori.library.searchInto(session, q).collect { v -> _ui.update { it.with(v) } }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    dev.nori.music.NoriLog.w("search", e)
                    logged("search failure") { session.failed(q, e.said) }?.let { v -> _ui.update { it.with(v) } }
                }
            }
        }
    }

    /** The field follows the finger at once; what the search makes of it follows from the core. */
    fun setQuery(text: String) {
        _ui.update { it.copy(query = text) }
        this.text.value = text
        handle[TYPED] = text
    }

    /** Called when the user acts on a result: that is a query worth remembering. */
    fun remember() = viewModelScope.launch {
        val q = query.value
        // Too short to be a query (the core says): nothing remembered, nothing to show.
        val history = try {
            withContext(Dispatchers.IO) { nori.core.searchRememberRecent(q) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("search could not be remembered", e)
            return@launch
        } ?: return@launch
        _ui.update { it.copy(history = history) }
    }

    fun pick(kind: SearchKind?) {
        handle[KIND] = kind?.name
        viewModelScope.launch {
            val view = logged("search selection") { withContext(Dispatchers.Default) { session.pick(kind) } } ?: return@launch
            _ui.update { it.with(view) }
        }
    }

    /** The kind picked nears the end of its list: the server's next page of it, if it has one. */
    fun more() {
        val kind = _ui.value.kind?.takeIf { it in _ui.value.moreToLoad && _ui.value.loadingMore == null } ?: return
        viewModelScope.launch {
            try {
                nori.library.searchMoreInto(session, kind).collect { v -> _ui.update { it.with(v) } }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("search next page", e)
            }
        }
    }

    fun clearHistory() = viewModelScope.launch {
        try {
            nori.library.forgetSearches()
            _ui.update { it.copy(history = emptyList()) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("search history could not be cleared", e)
        }
    }

    fun forgetSearch(query: String) = viewModelScope.launch {
        try {
            nori.library.forgetSearch(query)
            _ui.update { it.copy(history = it.history - query) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("search could not be removed from history", e)
        }
    }

    private companion object {
        const val TYPED = "search.typed"
        const val KIND = "search.kind"
    }
}
