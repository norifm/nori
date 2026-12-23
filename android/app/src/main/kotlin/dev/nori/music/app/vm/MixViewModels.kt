package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.Nori
import dev.nori.music.ffi.library.MixLookup
import dev.nori.music.ffi.library.MixSheet
import dev.nori.music.ffi.library.MixTile
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.library.mixTiles
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.firstOrNull
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.transform
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** The id of the favourites tile and page; every other id names one of the core's mixes (`mix_catalogue`). */
private const val FAVOURITES_MIX = "favourites"

/** A "For you" tile: what it is called and up to four covers of what is in it. */
data class MixCard(val id: String, val title: String, val covers: List<String>, val favourites: Boolean)

/** A mix page: exactly the songs that play, in the order they play. */
data class MixPage(
    val id: String, val title: String, val songs: List<Song>, val covers: List<String>,
    /** False for favourites (they follow the hearts) and for top songs (there is only one draw of those). */
    val refreshable: Boolean, val favourites: Boolean,
) {
    /** What a queue started from this page carries: the mix, whichever draw of it. */
    val origin = dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.MIX, id)

    /**
     * The page's own queue (the core's `PageQueue`), made where the page is. Outside the constructor, so
     * two draws of the same songs are still equal.
     */
    val queue: dev.nori.music.ffi.library.PageQueue = dev.nori.music.ffi.library.PageQueue(origin)
}

/** The core names the covers; the list rendition of each, so they are cache hits. */
private val tileSize: Int get() = dev.nori.music.data.Covers.rules.row.toInt()
private fun NoriViewModel.card(t: MixTile) = MixCard(t.id, dev.nori.music.app.ui.say.mixName(t.name), t.covers.mapNotNull { cover(it, tileSize) }, t.favourites)
/** The row's [tiles] for [server] as Home opened with them (`home_kept`), so the tiles' first frame has their covers; the cards. */
internal fun NoriViewModel.keepCards(server: String, taste: Boolean, tiles: List<MixTile>): List<MixCard> =
    tiles.map { card(it) }.also { MixStore.lastCards = Triple(server, taste, it) }
private fun NoriViewModel.page(s: MixSheet) = MixPage(s.id, dev.nori.music.app.ui.say.mixName(s.name), s.songs, s.covers.mapNotNull { cover(it, tileSize) }, s.refreshable, s.favourites)

/**
 * Today's (or this week's) draw of each mix lives in the core (see mixes/board.rs), shared by the Home
 * tiles and the mix pages, and so does drawing it - the calendar day, and the server's random songs when
 * a draw comes out empty (library.rs). This only says when to read again.
 */
internal object MixStore {
    /** Bumped whenever a draw changed, so the tiles and pages read the core again. */
    val version = MutableStateFlow(0)
    private val lock = Mutex()

    /** The last row shown and for which server and taste setting, so a Home page opened again has its covers from the first frame. */
    @Volatile var lastCards: Triple<String, Boolean, List<MixCard>>? = null

    /** Draws mix [id] unless this period's draw is already there; [again] asks for a different one. */
    suspend fun ensure(nori: Nori, id: String, again: Boolean = false) = lock.withLock {
        if (nori.library.mixEnsure(id, again)) version.update { it + 1 }
    }

    /** Mix [id]'s songs, as its page has them: favourites once the starred songs are handed over, a mix once drawn for today. */
    suspend fun songs(nori: Nori, id: String): List<Song> = withContext(Dispatchers.IO) {
        if (id == FAVOURITES_MIX) runCatching { nori.library.handFavourites().firstOrNull() }
        else ensure(nori, id)
        (nori.core.mixPage(id) as? MixLookup.Ready)?.sheet?.songs.orEmpty()
    }

    /** Draws whichever mixes are missing or from the last period; a few milliseconds each, off the main thread. */
    suspend fun warm(nori: Nori) = lock.withLock {
        if (nori.library.mixWarm()) version.update { it + 1 }
    }
}

/**
 * The starred songs handed to the mixes, re-asked on every star change, with this session's marks: an
 * unstarred song leaves the list under the finger instead of after the server's answer. The core reads
 * and hands them itself, so they never come out here to be sent back. Emits once the core has them.
 */
@OptIn(ExperimentalCoroutinesApi::class)
private fun Nori.favouritesHanded(failed: (suspend kotlinx.coroutines.flow.FlowCollector<Unit>.(Throwable) -> Unit)? = null): Flow<Unit> =
    library.starsVersion.flatMapLatest { library.handFavourites().let { hand -> if (failed == null) hand else hand.catch(failed) } }

/** The "For you" row: favourites first, then the mixes the core draws from the index and the listening history. */
class MixesViewModel(app: Application) : NoriViewModel(app) {
    private fun warm() = viewModelScope.launch { logged("mixes warm") { MixStore.warm(nori) } }

    private fun initial(taste: Boolean): List<MixCard> =
        MixStore.lastCards?.takeIf { it.first == nori.settings.value.activeServerId && it.second == taste }?.third
            ?: mixTiles(taste).map { card(it) }

    // Starts with the tiles it can name right away, so the row is there from the first frame and only
    // the covers arrive later (the tile cross-fades to them).
    // Each core has a row of its own: handed its favourites and drawn as the profile opens (a group once its
    // members are open, and again after one is added or removed).
    val cards: StateFlow<List<MixCard>> = combine(
        eachOpening {
            // One that could not be read leaves the favourites handed before, and the next star reads again.
            nori.favouritesHanded { dev.nori.music.NoriLog.w("mix favourites", it); emit(Unit) }.onStart { emit(Unit) }
        },
        // The mixes are the taste model's: switched off, it draws nothing and offers only favourites.
        combine(nori.opens.map { it.second }.distinctUntilChanged(), nori.settings.effective.map { it.tasteModel }.distinctUntilChanged()) { _, taste -> taste }
            .onEach { if (it) warm() },
        MixStore.version,
    ) { _, taste, _ ->
        val server = nori.settings.value.activeServerId
        // The row as it was when the core can't draw it now.
        logged("mix cards") { withContext(Dispatchers.IO) { nori.core.mixCards(taste) } }?.map { card(it) }
            ?.also { MixStore.lastCards = Triple(server, taste, it) } ?: initial(taste)
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), initial(nori.settings.effective.value.tasteModel))
}

/** One mix page. Its list does not change while it is open unless asked to (favourites follow the hearts). */
@OptIn(ExperimentalCoroutinesApi::class)
class MixViewModel(app: Application) : NoriViewModel(app) {
    private val id = MutableStateFlow<String?>(null)

    fun open(id: String) {
        if (this.id.value == id) return
        this.id.value = id
        if (id != FAVOURITES_MIX) viewModelScope.launch { logged("mix $id") { MixStore.ensure(nori, id) } }
    }

    /** Another draw of the same mix. */
    fun refresh() { id.value?.let { viewModelScope.launch { logged("mix $it again") { MixStore.ensure(nori, it, again = true) } } } }

    val ui: StateFlow<Load<MixPage>> = id.filterNotNull().flatMapLatest { id ->
        val changes: Flow<Any> = if (id == FAVOURITES_MIX) nori.favouritesHanded() else MixStore.version
        changes.map { withContext(Dispatchers.IO) { nori.core.mixPage(id) } }
            .transform { found ->
                when (found) {
                    MixLookup.Unknown -> throw IllegalArgumentException(dev.nori.music.app.ui.say.mixUnknown)
                    is MixLookup.Ready -> emit(page(found.sheet))
                    MixLookup.NotDrawn -> {}
                }
            }.distinctUntilChanged()
            // Making the page and comparing it with the last (every song of a long favourites list) is
            // off the main thread, which may be drawing the page's slide in the meantime.
            .flowOn(Dispatchers.Default)
    }.asLoad()
}
