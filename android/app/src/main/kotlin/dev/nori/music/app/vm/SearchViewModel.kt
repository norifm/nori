package dev.nori.music.app.vm

import android.app.Application
import androidx.lifecycle.viewModelScope
import dev.nori.music.ffi.model.SearchResult
import dev.nori.music.ffi.library.SearchKind
import dev.nori.music.ffi.library.SearchLayout
import dev.nori.music.ffi.library.SearchScope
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
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** What the search screen shows: the core's view of the search (`search.rs`), and the recent searches. */
data class SearchUi(
    val query: String = "",
    /** Where the answer stands, narrowed to the scope. */
    val answer: SearchShown = SearchShown.Blank,
    val scope: SearchScope = SearchScope.EVERYTHING,
    val scopesOffered: Boolean = false,
    /** The kind chips after All, and the one lit (null: All). */
    val kinds: List<SearchKind> = emptyList(),
    val kind: SearchKind? = null,
    /** The results page the core laid out over the answer shown. */
    val layout: SearchLayout = SearchLayout(null, emptyList()),
    val history: List<String> = emptyList(),
) {
    // Not the view's text: the field is set only as typed ([SearchViewModel.setQuery]), and a view answering
    // an earlier keystroke would put that keystroke's text back over newer typing.
    internal fun with(v: SearchView) = copy(answer = v.answer, scope = v.scope, scopesOffered = v.scopesOffered, kinds = v.kinds, kind = v.kind, layout = v.layout)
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

private val NO_RESULTS = SearchResult(artists = emptyList(), albums = emptyList(), songs = emptyList(), playlists = emptyList())

/**
 * Live search in two layers. Every keystroke is answered at once from the offline index; once typing
 * pauses the server is asked too, because only the server (octo-fiesta) knows about tracks that are not
 * in the library yet. A newer keystroke cancels the request in flight, socket included. Which answer is
 * still worth showing, and what the screen then says, is the core's [SearchSession].
 */
/** What an empty search offers to browse. */
data class Browse(val genres: List<dev.nori.music.ffi.library.GenreTile> = emptyList(), val decades: List<dev.nori.music.ffi.library.Decade> = emptyList())

@OptIn(FlowPreview::class)
class SearchViewModel(app: Application) : NoriViewModel(app) {
    private val session = SearchSession()
    /** What is in the field, as typed; the session is told off the main thread. */
    private val text = MutableStateFlow("")
    private val query = MutableStateFlow("")
    private val _ui = MutableStateFlow(SearchUi())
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
        viewModelScope.launch {
            text.collectLatest { t ->
                val v = logged("search typed") { withContext(Dispatchers.Default) { session.typed(t) } } ?: return@collectLatest
                _ui.update { it.with(v) }
                query.value = v.query
            }
        }
        viewModelScope.launch {
            query.collectLatest { q ->
                if (q.isBlank()) return@collectLatest
                val v = runCatching { withContext(Dispatchers.IO) { session.local(nori.core, q, localLimit) } }.getOrNull() ?: return@collectLatest
                _ui.update { it.with(v) }
            }
        }
        viewModelScope.launch {
            query.debounce { if (it.isBlank()) 0L else dev.nori.music.ffi.library.liveSearchDelayMs() }.collectLatest { q ->
                if (q.isBlank()) return@collectLatest
                val v = try {
                    // The core asks and takes the answer itself: it never comes out here to be handed back.
                    nori.library.searchInto(session, q)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    dev.nori.music.NoriLog.w("search", e)
                    logged("search failure") { session.failed(q, e.said) }
                }
                if (v != null) _ui.update { it.with(v) }
            }
        }
    }

    /** The field follows the finger at once; what the search makes of it follows from the core. */
    fun setQuery(text: String) {
        _ui.update { it.copy(query = text) }
        this.text.value = text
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

    /** A scope chip tapped: the answer narrowed to it, or to everything again. */
    fun narrow(s: SearchScope) { val v = session.narrow(s); _ui.update { it.with(v) } }

    /** A kind chip picked (null: All). */
    fun pick(kind: SearchKind?) { val v = session.pick(kind); _ui.update { it.with(v) } }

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
}
