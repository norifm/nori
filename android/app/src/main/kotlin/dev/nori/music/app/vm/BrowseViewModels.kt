package dev.nori.music.app.vm

import dev.nori.music.data.key
import android.app.Application
import dev.nori.music.ffi.library.AlbumSort
import dev.nori.music.ffi.library.ArtistSort
import dev.nori.music.ffi.library.GenreSort
import dev.nori.music.ffi.library.LibraryFacets
import dev.nori.music.ffi.library.LibraryFilter
import dev.nori.music.ffi.library.LibraryShelf
import dev.nori.music.ffi.library.librarySortDirection
import dev.nori.music.ffi.Page
import dev.nori.music.ffi.Read
import kotlinx.coroutines.flow.Flow
import dev.nori.music.ffi.library.PlaylistSort
import dev.nori.music.ffi.library.albumSortKept
import dev.nori.music.ffi.library.albumSortSaved
import dev.nori.music.ffi.library.albumsExhausted
import dev.nori.music.ffi.library.artistRows
import dev.nori.music.ffi.library.artistSortDirection
import dev.nori.music.ffi.library.artistSortKept
import dev.nori.music.ffi.library.artistSortSaved
import dev.nori.music.ffi.library.artistSorts
import dev.nori.music.ffi.library.genreSortDirection
import dev.nori.music.ffi.library.genreSortKept
import dev.nori.music.ffi.library.genreSortSaved
import dev.nori.music.ffi.library.genreSorts
import dev.nori.music.ffi.library.sortGenres
import dev.nori.music.ffi.library.libraryFilterEmpty
import dev.nori.music.ffi.library.librarySortKept
import dev.nori.music.ffi.library.librarySortSaved
import dev.nori.music.ffi.library.librarySorts
import dev.nori.music.ffi.library.playlistSortDirection
import dev.nori.music.ffi.library.playlistSortKept
import dev.nori.music.ffi.library.PlaylistSongOrder
import dev.nori.music.ffi.library.PlaylistSongSort
import dev.nori.music.ffi.library.playlistSongOrderKept
import dev.nori.music.ffi.library.playlistSongOrderPicked
import dev.nori.music.ffi.library.playlistSongOrderSaved
import dev.nori.music.ffi.library.playlistSortSaved
import dev.nori.music.ffi.library.playlistSorts
import dev.nori.music.ffi.library.songSortKept
import dev.nori.music.ffi.library.songSortSaved
import dev.nori.music.ffi.library.FolderSort
import dev.nori.music.ffi.library.folderSongOrder
import dev.nori.music.ffi.library.SortDirection
import dev.nori.music.ffi.library.SortPick
import dev.nori.music.ffi.library.SortedList
import dev.nori.music.ffi.library.albumSortDirection
import dev.nori.music.ffi.library.albumSorts
import dev.nori.music.ffi.library.songSortDirection
import dev.nori.music.ffi.library.sortPicked
import dev.nori.music.ffi.library.sortReversedKept
import dev.nori.music.ffi.library.sortReversedSaved
import dev.nori.music.ffi.model.Album
import dev.nori.music.ffi.library.AlbumDetail
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.library.ArtistDetail
import dev.nori.music.ffi.model.ArtistInfo
import dev.nori.music.ffi.model.Genre
import dev.nori.music.ffi.model.Playlist
import dev.nori.music.ffi.library.PlaylistDetail
import dev.nori.music.ffi.model.RadioStation
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.model.Directory
import dev.nori.music.ffi.library.TextIndex
import dev.nori.music.ffi.library.Starred
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.mapLatest
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.withIndex
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.collectLatest
import dev.nori.music.ffi.settings.HomeRow
import dev.nori.music.ffi.HomeFilter
import dev.nori.music.ffi.model.FeedShelf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.withContext
import dev.nori.music.ffi.library.HomeShelf
import dev.nori.music.ffi.library.browsePaging
import dev.nori.music.ffi.library.homeRefreshDrops
import dev.nori.music.ffi.library.homeShelves
import dev.nori.music.ffi.library.homeRowsShown

/**
 * One row of the home page. Not every shelf is a shelf of albums: the playlists are playlists and the
 * songs someone plays most are songs, and both were asked for by name. Each kind knows whether it has
 * anything to show, so an empty shelf can be left out without the page having to ask what it holds.
 */
sealed interface Shelf {
    val row: HomeRow
    val isEmpty: Boolean

    data class Albums(override val row: HomeRow, val albums: List<Album>) : Shelf {
        override val isEmpty get() = albums.isEmpty()
    }

    data class Playlists(override val row: HomeRow, val playlists: List<Playlist>) : Shelf {
        override val isEmpty get() = playlists.isEmpty()
    }

    data class Songs(override val row: HomeRow, val songs: List<Song>) : Shelf {
        /** What a queue played from this shelf carries. */
        val origin = dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, row.name)
        override val isEmpty get() = songs.isEmpty()
    }
}

/**
 * The home page: the library's shelves ([rows]) and the sources' own shelves with the plugins' ([feed]),
 * in the order [places] gives (the core's `home_woven`); [reading] while none has anything to show and one
 * is still on its way (a first start).
 */
data class HomeUi(
    val rows: List<Shelf> = emptyList(),
    val feed: List<dev.nori.music.ffi.model.FeedShelf> = emptyList(),
    val places: List<dev.nori.music.ffi.HomePlace> = emptyList(),
    val reading: Boolean = false,
    /** How each of [rows] is drawn (the core's `home_shapes`). */
    val shapes: List<dev.nori.music.ffi.library.HomeShape> = emptyList(),
    val filters: List<HomeFilter> = emptyList(),
    val selected: HomeFilter? = null,
    val filterError: String? = null,
    /** Offline mode: the shelves are the downloads alone, and the page says so with a way out. */
    val offline: Boolean = false,
)

/** What [shelf] holds, as the core weighs Home's shelves. */
private fun itemsOf(shelf: Shelf): dev.nori.music.ffi.ShelfItems = when (shelf) {
    is Shelf.Albums -> dev.nori.music.ffi.ShelfItems.Albums(shelf.albums)
    is Shelf.Playlists -> dev.nori.music.ffi.ShelfItems.Playlists(shelf.playlists)
    is Shelf.Songs -> dev.nori.music.ffi.ShelfItems.Songs(shelf.songs)
}

/** What Home is built from: the rows kept, of [profile] as [core] opened it, under [rules]. */
private data class HomeKey(
    val rows: List<HomeRow>,
    val profile: String,
    val core: dev.nori.music.ffi.Core,
    val rules: dev.nori.music.ffi.library.ProfileRules,
    val feedVersion: ULong,
    val offline: Boolean,
    /** What the plugins' titles are worded in: the app's language, and the phone's. */
    val language: dev.nori.music.ffi.settings.Language,
    val systemLocale: String,
)

/** How much of Home its first screen shows: mix tiles, shelves under them, and prints of each shelf. */
private const val FIRST_TILES = 3
private const val FIRST_SHELVES = 3
private const val FIRST_PRINTS = 3
/** The longest a pull on Home shows it is reading: the server may take its time, and the page goes on without it. */
private const val REFRESH_MOST_MS = 10_000L

@OptIn(ExperimentalCoroutinesApi::class)
class HomeViewModel(app: Application) : NoriViewModel(app) {
    // The app was opened: a good moment to replay whatever was starred, rated or played while offline.
    init { viewModelScope.launch { runCatching { nori.library.flushPending() } } }

    /** What the core decides of the offer (`offer::Offered`); [offer] is what it shows. */
    private val offered by lazy { dev.nori.music.ffi.library.HomeOffer() }
    private val _offer = MutableStateFlow<dev.nori.music.ffi.library.QueueOffer?>(null)
    /** The queue another device or app left on the server, offered at the top of the page; null for none. */
    val offer: StateFlow<dev.nori.music.ffi.library.QueueOffer?> = _offer

    init {
        // Music started, or the player came to show the offered song (another device's it controls, found
        // after the page asked): the page lets the offer go.
        viewModelScope.launch { nori.player.state.collect { s -> if (_offer.value != null && logged("home offer") { offered.still(s.current?.key, s.playing) } == false) _offer.value = null } }
    }

    /** Asked each time the page comes into sight; a jam guest's Home is the host's, and the core offers nothing. */
    fun lookForOffer() {
        val asked = nori.player.state.value
        viewModelScope.launch {
            _offer.value = logged("home offer") {
                withContext(Dispatchers.IO) {
                    val found = nori.library.queueOffer(asked.playing, asked.current?.key)
                    val now = nori.player.state.value
                    found.takeIf { offered.found(found, now.current?.key, now.playing) }
                }
            }
        }
    }

    /** Plays the offered queue where it was left. */
    fun takeOffer() = closeOffer()?.let { o -> nori.player.play(o.songs, o.index.toInt(), startMs = o.positionMs.toLong()) }

    fun dismissOffer() { closeOffer() }

    private fun closeOffer(): dev.nori.music.ffi.library.QueueOffer? = logged("home offer") {
        offered.end()?.also {
            _offer.value = null
            nori.library.queueOfferDone(it)
        }
    }

    /**
     * Bumped by [refresh]. Every shelf hangs off it rather than the page hanging off it as a whole, so
     * a re-query replaces each shelf's contents where they are instead of emptying the page first and
     * filling it again - the difference between a refresh and the page being built a second time.
     */
    private val refreshed = MutableStateFlow(0)
    /** A refresh, or a sync that changed the offline index (a library of files first scanned). */
    private val refreshes = combine(refreshed, nori.library.indexVersion) { a, b -> a to b }
    private val _refreshing = MutableStateFlow(false)
    /** True while a manual refresh is running, so the page can show that it is and then stop. */
    val refreshing: StateFlow<Boolean> = _refreshing

    private val _closedToGuests = MutableStateFlow(false)
    /**
     * The jam host's server refused a shelf to this guest (an octo-fiesta from before it shared the
     * library with guests): the page says so instead of standing empty.
     */
    val closedToGuests: StateFlow<Boolean> = _closedToGuests

    private fun failed(e: Throwable) {
        val code = (e as? dev.nori.music.ffi.model.CoreException.Api)?.code ?: (e as? dev.nori.music.ffi.net.NetException.Api)?.code
        if (code == 50 && !nori.rules.account) _closedToGuests.value = true
    }

    /**
     * What each shelf is and where it comes from is the core's (browse.rs); this only makes the requests.
     * Each starts from [kept], the shelf as the page opened with it, and moves only when an answer differs.
     */
    private fun source(r: HomeRow, shelf: HomeShelf, kept: Shelf): kotlinx.coroutines.flow.Flow<Shelf> = when (shelf) {
        is HomeShelf.Albums -> {
            // Re-read on every star change, and the core lays this session's marks over what it reads.
            val again = if (shelf.followsStars) combine(refreshes, nori.library.starsVersion) { _, v -> v } else refreshes
            again.shelves(kept) { nori.library.shelfAlbums(shelf).map { Shelf.Albums(r, it) } }
        }
        // In the core's order for Home: the sealed first, then the last played.
        is HomeShelf.Playlists -> combine(refreshes, nori.library.playlistsVersion) { _, v -> v }
            .shelves(kept) { nori.library.playlists().map { Shelf.Playlists(r, nori.library.homePlaylists(it, shelf.take)) } }
        // Worth reading again after a refresh, which is the one thing that changes what the index holds.
        is HomeShelf.Songs -> refreshes.flatMapLatest {
            flow<Shelf> { emit(Shelf.Songs(r, runCatching { nori.library.browseSongs(shelf.sort, shelf.descending, false, null, 0, shelf.limit.toInt()) }.onFailure(::failed).getOrDefault(emptyList()))) }
        }.onStart { emit(kept) }
    }

    /**
     * [kept], then what [read] shows, read again each time this emits. A read that fails leaves the shelf as it
     * is, and the next one is made all the same; one with nothing to show yet is read, and has nothing.
     */
    private fun Flow<Any>.shelves(kept: Shelf, read: () -> Flow<Shelf>): Flow<Shelf> {
        var shown = !kept.isEmpty
        return flatMapLatest {
            read().map { shown = true; it }.catch {
                failed(it)
                if (!shown) emit(kept)
            }
        }.onStart { emit(kept) }
    }

    /** Row [r]'s shelf ([shelf]) holding [items], what the core keeps for it; empty for none kept yet. */
    private fun shelfOf(r: HomeRow, shelf: HomeShelf, items: dev.nori.music.ffi.ShelfItems?): Shelf = when (items) {
        is dev.nori.music.ffi.ShelfItems.Albums -> Shelf.Albums(r, items.v)
        is dev.nori.music.ffi.ShelfItems.Playlists -> Shelf.Playlists(r, items.v)
        is dev.nori.music.ffi.ShelfItems.Songs -> Shelf.Songs(r, items.v)
        null -> when (shelf) {
            is HomeShelf.Albums -> Shelf.Albums(r, emptyList())
            is HomeShelf.Songs -> Shelf.Songs(r, emptyList())
            is HomeShelf.Playlists -> Shelf.Playlists(r, emptyList())
        }
    }

    private val choice = MutableStateFlow<HomeUi?>(null)
    private var filterRead: kotlinx.coroutines.Job? = null

    fun select(filter: HomeFilter?) {
        filterRead?.cancel()
        choice.value = filter?.let { HomeUi(selected = it, reading = true) }
        if (filter == null) return
        filterRead = viewModelScope.launch {
            try {
                val feed = nori.library.filteredHome(filter)
                val places = withContext(Dispatchers.Default) { dev.nori.music.ffi.homePlaces(emptyList(), feed) }
                choice.value = HomeUi(feed = feed, places = places, selected = filter)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                choice.value = HomeUi(selected = filter, filterError = dev.nori.music.app.ui.say.pageFailure(e))
            }
        }
    }

    /** The shelf the listener opened, even when its index also exists in the regular feed. */
    fun filteredShelf(route: String): FeedShelf? {
        val place = route.removePrefix("feed-").substringBefore('-').toIntOrNull() ?: return null
        return choice.value?.feed?.getOrNull(place)
    }

    private data class HomeFeed(val shelves: List<FeedShelf>, val answered: Boolean = true, val filters: List<HomeFilter> = emptyList(), val error: String? = null)

    private var homeKey: HomeKey? = null

    /**
     * The page opens whole, from what the device keeps (the core's `home_kept`: no request): the shelves, the
     * mixes' covers and the queue offered. Only then are the server's answers asked for, each moving only
     * what it changes. Only the rows the user kept are requested at all; a hidden shelf costs no request.
     */
    val ui: StateFlow<Load<HomeUi>> = combine(nori.settings.prefs, nori.opens, nori.reportedRules, nori.plugins.homeVersion, nori.plugins.systemLocale) { p, (key, core), _, feedVersion, locale ->
        // Built anew as the profile opens (a group once its members are open), as its rules change and as a
        // member is added or removed (the group opens again with another core); a refused login leaves the page be.
        HomeKey(p.homeRows, dev.nori.music.ffi.settings.serverDb(key), core, nori.rules.copy(signedOut = emptyList(), needsAccount = emptyList()), feedVersion, p.offlineMode, p.language, locale).takeIf { key == p.activeServerId }
    }.filterNotNull().distinctUntilChanged().flatMapLatest { key ->
        if (key != homeKey) select(null)
        homeKey = key
        val (rows, _, _, rules) = key
        val shown = homeRowsShown(rows, rules.account)
        val shelves = homeShelves(shown)
        val shapes = dev.nori.music.ffi.library.homeShapes(shown)
        if (key.offline) return@flatMapLatest offline(shown, shelves, shapes)
        val regular = flow {
            val kept = runCatching { nori.library.homeKept(shown, rules.mixes) }.onFailure { dev.nori.music.NoriLog.w("home: nothing kept read: ${it.message}") }.getOrNull()
            val tiles = kept?.let(::opened).orEmpty()
            _firstTints.value = (tiles.take(FIRST_TILES).map { it.covers.firstOrNull() } + offerCover(kept?.offer)).filterNotNull()
            // The sources' own Homes (their feeds), asked again on a refresh; the library's rows where some
            // source is a library (the core's `library_home`).
            val library = withContext(Dispatchers.IO) { nori.client.libraryHome() }
            val keptFeed = kept?.feed.orEmpty()
            var fed = keptFeed
            // The feed with whether the sources answered: kept with something in it, or asked since (none changed:
            // what they keep; failed: what was shown). It is over only with the slowest plugin, which a library
            // with no source of its own feed doesn't wait for.
            val feed = refreshes.flatMapLatest {
                flow {
                    emitAll(nori.library.homeFeedShowing())
                    emit(nori.library.homeFeedKept().orEmpty())
                }.onEach { fed = it }.map { HomeFeed(it) }.catch {
                    failed(it)
                    emit(HomeFeed(fed, error = if (!library && fed.isEmpty()) dev.nori.music.app.ui.say.pageFailure(it) else null))
                }
            }.onStart { emit(HomeFeed(keptFeed, keptFeed.isNotEmpty() || !rules.feed)) }
                .map { if (rules.feed) it.copy(filters = nori.library.homeFilters()) else it }
            if (!library) {
                return@flow emitAll(feed.map { (f, answered, filters, error) ->
                    val places = if (f === keptFeed && kept != null) kept.places
                        else withContext(Dispatchers.Default) { dev.nori.music.ffi.homePlaces(emptyList(), f) }
                    HomeUi(feed = f, filters = filters, places = places, reading = f.isEmpty() && !answered, filterError = error)
                })
            }
            val keptShelves = shown.zip(shelves).mapIndexed { i, (r, shelf) -> shelfOf(r, shelf, kept?.shelves?.getOrNull(i)) }
            // The first screen's covers decoded from the device before the page is handed out, so it draws
            // them in its first frame rather than fading them in after.
            if (kept != null) dev.nori.music.data.CoverLoader.get(getApplication()).keepFromDevice(firstCovers(tiles, keptShelves, kept.offer), dev.nori.music.data.Covers.rules.card.toInt())
            // Each shelf with whether it is known: kept on the device with something in it, or answered since (its
            // first value is the kept one).
            val known = keptShelves.map { !it.isEmpty }
            val live = combine(shown.zip(shelves).mapIndexed { i, (r, shelf) -> source(r, shelf, keptShelves[i]).withIndex().map { (n, s) -> s to (n > 0 || known[i]) } }) { it.toList() }
                .onStart { emit(keptShelves.zip(known)) }
            emitAll(combine(live, feed) { s, fed -> s to fed }.map { (s, fed) ->
                val (f, answered, filters) = fed
                val rows = s.map { it.first }
                HomeUi(
                    rows, f,
                    withContext(Dispatchers.Default) { dev.nori.music.ffi.homePlaces(rows.map(::itemsOf), f) },
                    reading = s.all { it.first.isEmpty } && f.isEmpty() && (!answered || !s.all { it.second }),
                    shapes = shapes, filters = filters,
                )
            })
        }
        if (!rules.feed) return@flatMapLatest regular
        combine(regular, choice) { home, filtered ->
            if (filtered == null) home
            else if (filtered.selected in home.filters) filtered.copy(filters = home.filters)
            else {
                select(null)
                home
            }
        }
    }.distinctUntilChanged().asLibraryLoad()

    /**
     * Offline mode's Home: the downloads and cached songs in each row's order (the core's `home_kept` reads only
     * them then), read again as downloads finish or go, as songs are cached, as a star or a kept playlist moves, and on a pull. Nothing here
     * asks the server: no mixes, feed, filters or queue offer.
     */
    private fun offline(shown: List<HomeRow>, shelves: List<HomeShelf>, shapes: List<dev.nori.music.ffi.library.HomeShape>): kotlinx.coroutines.flow.Flow<HomeUi> {
        _offer.value = null
        // No mix tiles and no offer, so no colours for the first frame to wait for.
        _firstTints.value = emptyList()
        return combine(refreshes, nori.downloads.state, nori.cachedVersion, nori.library.starsVersion, nori.library.playlistsVersion) { _, _, _, _, _ -> }
            .mapLatest {
                val kept = runCatching { nori.library.homeKept(shown, false) }.onFailure { dev.nori.music.NoriLog.w("home: the songs on this device not read: ${it.message}") }.getOrNull()
                val rows = shown.zip(shelves).mapIndexed { i, (r, shelf) -> shelfOf(r, shelf, kept?.shelves?.getOrNull(i)) }
                HomeUi(rows, places = kept?.places.orEmpty(), shapes = shapes, offline = true)
            }
    }

    /** What the page opened with besides its shelves, as kept: the queue offered, and the mixes' tiles, returned. */
    private fun opened(kept: dev.nori.music.ffi.HomeKept): List<MixCard> {
        val now = nori.player.state.value
        _offer.value = kept.offer.takeIf { offered.found(it, now.current?.key, now.playing) }
        return if (kept.mixes.isEmpty()) emptyList() else keepCards(nori.settings.value.activeServerId, nori.settings.effective.value.tasteModel, kept.mixes)
    }

    /**
     * The covers the page's first screen draws, at the addresses its views ask for: the first mixes' tiles,
     * the first shelves' first prints and the queue offered.
     */
    private fun firstCovers(tiles: List<MixCard>, shelves: List<Shelf>, offer: dev.nori.music.ffi.library.QueueOffer?): List<String> {
        val prints = shelves.filterNot { it.isEmpty }.take(FIRST_SHELVES).flatMap { s ->
            when (s) {
                is Shelf.Albums -> s.albums.take(FIRST_PRINTS).map { it.coverArt }
                is Shelf.Playlists -> s.playlists.take(FIRST_PRINTS).map { it.coverArt }
                is Shelf.Songs -> s.songs.take(FIRST_PRINTS).map { it.coverArt }
            }
        }
        val card = dev.nori.music.data.Covers.rules.card.toInt()
        return tiles.take(FIRST_TILES).flatMap { it.covers } + prints.mapNotNull { cover(it, card) } + listOfNotNull(offerCover(offer))
    }

    /** The queue offered's song's cover, at the address its card asks for. */
    private fun offerCover(offer: dev.nori.music.ffi.library.QueueOffer?): String? =
        offer?.songs?.getOrNull(offer.index.toInt())?.coverArt?.let { cover(it, dev.nori.music.data.Covers.rules.card.toInt()) }

    private val _firstTints = MutableStateFlow<List<String>?>(null)

    /**
     * The covers whose colours the page's first screen wears (the first mixes' tiles, the queue offered's
     * card), known as soon as what is kept is read: the page works them out before its first frame, from the
     * device, while the covers decode. Null until then.
     */
    val firstTints: StateFlow<List<String>?> = _firstTints

    /**
     * The pull at the top of the page. The stored answers behind the shelves are old first, so asking again
     * really does reach the server rather than being told the two-minute-old copy is still fresh, and
     * then the offline index is walked if the library changed: it can take minutes, which the spinner does not
     * wait for. A refresh that fails is still over: the page has whatever it had before.
     */
    fun refresh() {
        choice.value?.selected?.let { return select(it) }
        // Offline mode's shelves are read from the downloads again; nothing goes to the server.
        if (homeKey?.offline == true) return refreshed.update { it + 1 }
        if (_refreshing.value) return
        _refreshing.value = true
        viewModelScope.launch {
            try {
                // A plugin that could not start may still have the provisional no-feed rules.
                logged("home provider rules") { withContext(Dispatchers.IO) { nori.client.rulesSettled() } }
                logged("home refresh") { nori.library.dropCached(*homeRefreshDrops().toTypedArray()) }
                refreshed.update { it + 1 }
                // Over once the newest answered, or could not.
                logged("home refresh") { kotlinx.coroutines.withTimeoutOrNull(REFRESH_MOST_MS) { nori.library.playlists().catch { }.collect { } } }
            } finally {
                _refreshing.value = false
            }
        }
        nori.syncAsked()
    }
}

/** What a home row's full view holds: entries of one kind, as many as are read so far. */
sealed interface RowEntries {
    data class Albums(val albums: List<Album>) : RowEntries
    data class Playlists(val playlists: List<Playlist>) : RowEntries
    data class Artists(val artists: List<Artist>) : RowEntries
    /** A feed's shelf of several kinds. */
    data class Cards(val cards: List<CardItem>) : RowEntries
    /** [cards]: the rest of a feed's shelf, under its songs. */
    data class Songs(val songs: List<Song>, val origin: dev.nori.music.ffi.model.PageOrigin, val cards: List<CardItem> = emptyList()) : RowEntries
}

/**
 * The bigger view of one home row. A library row is read a page at a time as the core's `home_row_page`
 * lays it out; a source's or a plugin's feed shelf (`feed-<place>`) shows the items it already has. This only
 * makes the requests.
 */
class HomeRowViewModel(app: Application) : NoriViewModel(app) {
    private val _entries = MutableStateFlow<Load<RowEntries>>(Load.Loading)
    val entries: StateFlow<Load<RowEntries>> = _entries

    private val _title = MutableStateFlow<String?>(null)
    /** A feed shelf's own title; a library row is worded by the page. */
    val title: StateFlow<String?> = _title

    private var key: String? = null
    private var row: HomeRow? = null
    private var albums = Grown.empty<Album>()
    private var songs = Grown.empty<Song>()
    private val pages = Pager(viewModelScope) { e ->
        if (_entries.value !is Load.Ready) Load.Failed(dev.nori.music.app.ui.say.pageFailure(e), ::again).let { _failed.value = it; _entries.value = it }
    }
    private val _failed = MutableStateFlow<Load.Failed?>(null)

    init { retryWhenBack(_failed, _entries, ::again) }

    private fun again() { _failed.value = null; _entries.value = Load.Loading; loadMore() }

    /** Whether row [key] can be shown: a filtered shelf is handed over ([filtered]) or open already. */
    fun opens(key: String, filtered: FeedShelf?) = filtered != null || !key.endsWith("-filtered") || key == this.key

    fun open(key: String, filtered: FeedShelf? = null) {
        // The same row again: a first page that failed is asked for again.
        if (key == this.key) return loadMore()
        this.key = key
        // Another row: nothing of the last one stays.
        pages.reset()
        albums = Grown.empty()
        songs = Grown.empty()
        _failed.value = null
        _entries.value = Load.Loading
        _title.value = null
        row = if (key.startsWith("feed-")) null else HomeRow.valueOf(key)
        if (filtered != null && key.endsWith("-filtered")) showFeed(filtered) else loadMore()
    }

    /** A feed shelf, whole, from where it is on the feed ([key] `feed-<place>`). */
    private suspend fun readFeed(key: String) {
        if (key.endsWith("-filtered")) throw NoSuchElementException("Missing filtered shelf")
        val shelf = nori.library.homeFeedKept()?.getOrNull(key.split('-')[1].toInt()) ?: throw NoSuchElementException("Missing home shelf")
        showFeed(shelf)
    }

    private fun showFeed(shelf: FeedShelf) {
        _title.value = shelf.title
        val cards = shelf.cards()
        _entries.value = Load.Ready(when {
            shelf.songs.isNotEmpty() -> RowEntries.Songs(shelf.songs, dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, shelf.title), cards)
            // Artists alone stand three across.
            cards.size == shelf.artists.size -> RowEntries.Artists(shelf.artists)
            else -> RowEntries.Cards(cards)
        })
    }

    /**
     * Offline mode's page of [row] from [offset], from the downloads in the shelf's order (the core's
     * `home_row_downloaded`), shown; whether more follow.
     */
    private suspend fun downloadedPage(row: HomeRow, offset: Int): Boolean {
        val got = when (val items = nori.library.homeRowDownloaded(row, offset) ?: return false) {
            is dev.nori.music.ffi.ShelfItems.Albums -> {
                albums = albums.from(offset, items.v)
                _entries.value = Load.Ready(RowEntries.Albums(albums))
                items.v.size
            }
            is dev.nori.music.ffi.ShelfItems.Songs -> {
                songs = songs.from(offset, items.v)
                _entries.value = Load.Ready(RowEntries.Songs(songs, dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, row.name)))
                items.v.size
            }
            is dev.nori.music.ffi.ShelfItems.Playlists -> {
                _entries.value = Load.Ready(RowEntries.Playlists(items.v))
                return false
            }
        }
        val page = dev.nori.music.ffi.library.homeRowPage(row, offset.toUInt()) ?: return false
        return dev.nori.music.ffi.library.homeRowMore(page, got.toUInt())
    }

    fun loadMore() {
        val key = key ?: return
        if (row == null && _entries.value is Load.Ready) return
        val row = row ?: return pages.next { readFeed(key); false }
        pages.next {
            val offset = when (val e = (_entries.value as? Load.Ready)?.data) {
                is RowEntries.Albums -> e.albums.size
                is RowEntries.Songs -> e.songs.size
                is RowEntries.Playlists -> e.playlists.size
                is RowEntries.Artists -> e.artists.size
                is RowEntries.Cards -> e.cards.size
                null -> 0
            }
            if (nori.settings.value.offlineMode) return@next downloadedPage(row, offset)
            when (val shelf = dev.nori.music.ffi.library.homeRowPage(row, offset.toUInt())) {
                null -> false
                // The stored page, then the server's when that one is stale.
                is HomeShelf.Albums -> {
                    var got = emptyList<Album>()
                    nori.library.shelfAlbums(shelf, offset).collect { page ->
                        got = page
                        albums = albums.from(offset, page)
                        _entries.value = Load.Ready(RowEntries.Albums(albums))
                    }
                    dev.nori.music.ffi.library.homeRowMore(shelf, got.size.toUInt())
                }
                is HomeShelf.Songs -> {
                    val got = nori.library.browseSongs(shelf.sort, shelf.descending, false, null, offset, shelf.limit.toInt())
                    songs = songs.from(offset, got)
                    _entries.value = Load.Ready(RowEntries.Songs(songs, dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, row.name)))
                    dev.nori.music.ffi.library.homeRowMore(shelf, got.size.toUInt())
                }
                // Read whole: the stored list, then the server's when that one is stale (a playlist made since).
                is HomeShelf.Playlists -> {
                    nori.library.playlists().collect { _entries.value = Load.Ready(RowEntries.Playlists(nori.library.homePlaylists(it, shelf.take))) }
                    false
                }
            }
        }
    }
}

internal fun emptyLibraryFilter() = LibraryFilter(null, 0u, 0u, null, null, null, null, "")

/** Keys of the current list only. A second answer at the same offset replaces the cached tail. */
internal class DistinctPages<T, K>(private val key: (T) -> K) {
    private var indexed: Grown<T>? = null
    private var keys = HashSet<K>()

    /** A whole-list read (including favorites) keeps its own rows exactly as returned. */
    fun replace(rows: List<T>): Grown<T> {
        indexed = null
        keys = HashSet()
        return Grown.empty<T>().from(0, rows)
    }

    fun from(before: Grown<T>, offset: Int, page: List<T>): Grown<T> {
        val keep = minOf(offset, before.size)
        // A relist or cancellation during artist grouping can leave a different list on screen.
        if (before !== indexed || keep == 0 || keys.size != before.size) {
            keys = HashSet()
            for (i in 0 until keep) keys.add(key(before[i]))
        } else {
            for (i in keep until before.size) keys.remove(key(before[i]))
        }
        return before.from(keep, page.filter { keys.add(key(it)) }).also { indexed = it }
    }
}

/**
 * The album grid: one sort order at a time, pages appended as the list nears its end; with [favorites],
 * the starred albums in that order, all at once. In artist rows, also those albums a row per artist ([rows]).
 */
@OptIn(ExperimentalCoroutinesApi::class)
/**
 * The Library's albums grid; on a genre's or a decade's page ([scopeOf] its arguments), the same grid with the
 * page's genre or years locked in its filter. Its order is the Library's.
 */
class AlbumsViewModel(app: Application, private val handle: androidx.lifecycle.SavedStateHandle) : NoriViewModel(app) {
    private val scope = scopeOf(handle)
    private val pageSize by lazy { browsePaging().albums.toInt() }
    // The order it was left in, and how that is kept, are the core's (`album_sort_saved`, `album_sort_kept`).
    private val _sort = MutableStateFlow(albumSortSaved(nori.settings.value.listPrefs))
    val sort: StateFlow<AlbumSort> = _sort
    private val _reversed = MutableStateFlow(sortReversedSaved(nori.settings.value.listPrefs, SortedList.ALBUMS))
    /** The order runs against its own way (picked again); listed from the index, as the server cannot. */
    val reversed: StateFlow<Boolean> = _reversed
    private val _favorites = MutableStateFlow(handle[FAVORITES] ?: false)
    val favorites: StateFlow<Boolean> = _favorites
    private val _filter = MutableStateFlow(filterFrom(handle[FILTER]))
    val filter: StateFlow<LibraryFilter> = _filter
    private val _facets = MutableStateFlow<LibraryFacets?>(null)
    val facets: StateFlow<LibraryFacets?> = _facets
    private val albumPages = DistinctPages<Album, dev.nori.music.ffi.model.ItemKey> { it.key }
    private val _albums = MutableStateFlow(Grown.empty<Album>())
    val albums: StateFlow<List<Album>> = _albums
    private val _none = MutableStateFlow(false)
    /** The first page came back empty: there are no albums, rather than none read yet. */
    val none: StateFlow<Boolean> = _none
    private val _rows = MutableStateFlow<List<List<Album>>>(emptyList())
    val rows: StateFlow<List<List<Album>>> = _rows
    // Where each of [rows] starts in [albums].
    private var rowStarts: List<Int> = emptyList()
    private val _failed = MutableStateFlow<Load.Failed?>(null)
    /** The list could not be read, and nothing of it shows. */
    val failed: StateFlow<Load.Failed?> = _failed
    private val pages = Pager(viewModelScope) { if (_albums.value.isEmpty()) _failed.value = Load.Failed(dev.nori.music.app.ui.say.pageFailure(it), ::loadMore) }
    /** What the list's Find holds: with an offline index the core looks through every album for it, read or not. */
    val find: StateFlow<String> = handle.getStateFlow(FIND, "")
    private val _foundFor = MutableStateFlow(find.value)
    /** What [albums] were found for, once the answer is in; blank while they are the whole list. */
    val foundFor: StateFlow<String> = _foundFor

    init {
        loadMore()
        resetPagesWhenReopened(_albums, ::reset)
        retryWhenBack(_failed, _albums, ::loadMore)
        // A sync changed the library the list is read from: what is listed is read again in its place.
        viewModelScope.launch { nori.library.indexVersion.drop(1).collectLatest { relist() } }
        // A heart can change which albums a plugin's library lists (YouTube Music's saved releases): the
        // first page is read again in place, the list kept as it is while it comes.
        viewModelScope.launch { nori.library.starsVersion.drop(1).collectLatest { readFirstAgain() } }
        viewModelScope.launch {
            whileIndexed { nori.library.indexVersion.map { runCatching { facets(albums = true) }.getOrNull() } }.collect { _facets.value = it }
        }
    }

    private suspend fun facets(albums: Boolean) = scope?.let { nori.library.libraryFacetsIn(albums, it) } ?: nori.library.libraryFacets(albums)

    /** Order [s] tapped: another order in its own way, the same one turned around where it can turn (the core's `sort_picked`). */
    fun pick(s: AlbumSort) {
        val sorts = albumSorts()
        val reversible = nori.rules.indexed && albumSortDirection(s) != SortDirection.SHUFFLED
        val picked = sortPicked(SortPick(sorts.indexOf(_sort.value).toUInt(), _reversed.value), sorts.indexOf(s).toUInt(), reversible)
        if (s == _sort.value && picked.reversed == _reversed.value) return
        _sort.value = s
        _reversed.value = picked.reversed
        val kept = albumSortKept(s)
        val turned = sortReversedKept(SortedList.ALBUMS, picked.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
        reset()
    }

    fun setFavorites(on: Boolean) { _favorites.value = on; handle[FAVORITES] = on; reset() }

    fun setFilter(next: LibraryFilter) {
        if (next == _filter.value) return
        _filter.value = next
        handle[FILTER] = filterKept(next)
        reset()
    }

    fun clearFilter() = setFilter(emptyLibraryFilter())

    /** The albums listed stay until those found for [text] are read, once the typing rests. Without an index, Find keeps of what is read. */
    fun setFind(text: String) {
        val asked = nori.rules.indexed && (text.isNotBlank() || find.value.isNotBlank() || _foundFor.value.isNotBlank())
        handle[FIND] = text
        if (!asked) return
        pages.reset()
        anew = true
        loadMore(FIND_RESTS_MS)
    }

    /** The next page takes the place of what is listed, rather than following it. */
    private var anew = false

    private suspend fun relist() {
        _albums.subscriptionCount.first { it > 0 }
        if (!nori.rules.indexed || (_albums.value.isEmpty() && !_none.value)) return
        val listed = _albums.value.size.coerceAtLeast(pageSize)
        val sort = _sort.value
        val filter = asked()
        val (reversed, favorites) = _reversed.value to _favorites.value
        val page = when {
            !libraryFilterEmpty(filter) || filter.find.isNotBlank() -> nori.library.albumsFiltered(sort, reversed, favorites, filter, 0, listed)
            favorites || sort !in INDEXED_ORDERS -> return
            else -> nori.library.albumsIndexed(sort, reversed, 0, listed)
        }
        // Another order or filter was picked meanwhile, whose own read is on its way.
        if (sort != _sort.value || reversed != _reversed.value || favorites != _favorites.value || filter != asked()) return
        // As long as was asked for: the list goes on after it, though it had ended before (a first scan).
        if (page.size == listed) pages.reopen()
        if (page == _albums.value.toList()) return
        if (sort == AlbumSort.ARTIST_ROWS) regroup(page, 0)
        _albums.value = albumPages.replace(page)
        _none.value = page.isEmpty()
    }

    /** A page's grid is the Library's filtered one: its genre or years always in its filter, and what Find holds. */
    private fun asked(): LibraryFilter {
        val filter = scope?.let { dev.nori.music.ffi.library.scoped(it, _filter.value) } ?: _filter.value
        return if (nori.rules.indexed) filter.copy(find = find.value.takeIf { it.isNotBlank() }.orEmpty()) else filter
    }

    private fun reset() {
        pages.reset()
        anew = false
        _failed.value = null
        _albums.value = albumPages.replace(emptyList())
        _none.value = false
        _rows.value = emptyList()
        rowStarts = emptyList()
        loadMore()
    }

    fun loadMore() = loadMore(0)

    private fun loadMore(afterMs: Long) {
        _failed.value = null
        val sort = _sort.value
        val reversed = _reversed.value
        val fav = _favorites.value
        val filter = asked()
        val filtered = !libraryFilterEmpty(filter) || filter.find.isNotBlank()
        if (fav && !filtered) return pages.next { loadFavorites(sort, reversed); _foundFor.value = ""; anew = false; false }
        pages.next {
            if (afterMs > 0) kotlinx.coroutines.delay(afterMs)
            val offset = if (anew) 0 else _albums.value.size
            val read = when {
                filtered -> flow { emit(nori.library.albumsFiltered(sort, reversed, fav, filter, offset, pageSize)) }
                reversed -> flow { emit(nori.library.albumsIndexed(sort, true, offset, pageSize)) }
                else -> nori.library.albums(sort, pageSize, offset)
            }
            var more = true
            read.collect { page ->
                // An album the server moved between two pages comes once: its key names one row.
                val all = albumPages.from(_albums.value, offset, page)
                if (sort == AlbumSort.ARTIST_ROWS) regroup(all, offset)
                anew = false
                _albums.value = all
                _foundFor.value = filter.find
                more = !albumsExhausted(page.size.toUInt())
                _none.value = offset == 0 && page.isEmpty()
            }
            more
        }
    }

    /**
     * The first page anew, in place of what is shown when it differs: only while the list is one page
     * (a plugin answers its whole library there), so later pages keep their places.
     */
    private suspend fun readFirstAgain() {
        // A heart on another tab need not read a hidden album list. If the owner
        // returned in the meantime, the pager is already getting its first page.
        if (_albums.subscriptionCount.value == 0) {
            _albums.subscriptionCount.first { it > 0 }
            if (_albums.value.isEmpty() && !_none.value) return
        }
        val sort = _sort.value
        val filter = _filter.value
        if (!libraryFilterEmpty(filter)) return
        if (_favorites.value) return loadFavorites(sort, _reversed.value)
        if (_reversed.value || _albums.value.size >= pageSize) return
        nori.library.albums(sort, pageSize, 0).collect { page ->
            if (page == _albums.value.toList()) return@collect
            if (sort == AlbumSort.ARTIST_ROWS) regroup(page, 0)
            _albums.value = albumPages.replace(page)
            _none.value = page.isEmpty()
        }
    }

    /** Every favorite at once, in [sort]'s order (the core's `favorite_albums_in_order`): the stored answer, then the server's. */
    private suspend fun loadFavorites(sort: AlbumSort, reversed: Boolean) {
        nori.library.favoriteAlbums(sort, reversed).collect { all ->
            if (sort == AlbumSort.ARTIST_ROWS) regroup(all, 0)
            _albums.value = albumPages.replace(all)
            _none.value = all.isEmpty()
        }
    }

    /** [rows] for [all], whose albums from [offset] on are new: the row they may continue is grouped again with them. */
    private suspend fun regroup(all: List<Album>, offset: Int) {
        val from = rowStarts.lastOrNull { it < offset } ?: 0
        val kept = rowStarts.count { it < from }
        val tail = all.subList(from, all.size).toList()
        val added = withContext(Dispatchers.Default) { artistRows(tail) }.map { it.toInt() }
        rowStarts = rowStarts.take(kept) + added.map { from + it }
        _rows.value = _rows.value.take(kept) + added.mapIndexed { i, s -> tail.subList(s, added.getOrElse(i + 1) { tail.size }) }
    }

    private companion object {
        const val FIND = "albums.find"
        /** How long typing in Find rests before the core is asked: each letter's answer would be out of date with the next. */
        const val FIND_RESTS_MS = 150L
        /** The orders the offline index lists itself (the core's `listed_by_index`). */
        val INDEXED_ORDERS = setOf(AlbumSort.BY_NAME, AlbumSort.BY_ARTIST, AlbumSort.ARTIST_ROWS, AlbumSort.BY_YEAR)
    }
}

/** The Library's artists, in its orders; on a genre's or a decade's page ([scopeOf]), those of its songs and albums. */
class ArtistsViewModel(app: Application, handle: androidx.lifecycle.SavedStateHandle) : NoriViewModel(app) {
    private val scope = scopeOf(handle)
    private val _sort = MutableStateFlow(artistSortSaved(nori.settings.value.listPrefs))
    val sort: StateFlow<ArtistSort> = _sort
    private val _reversed = MutableStateFlow(sortReversedSaved(nori.settings.value.listPrefs, SortedList.ARTISTS))
    val reversed: StateFlow<Boolean> = _reversed

    fun pick(s: ArtistSort) {
        val sorts = artistSorts()
        val now = sorts.indexOf(_sort.value).coerceAtLeast(0).toUInt()
        val at = sorts.indexOf(s).coerceAtLeast(0).toUInt()
        val picked = sortPicked(SortPick(now, _reversed.value), at, artistSortDirection(s) != SortDirection.SHUFFLED)
        _sort.value = s
        _reversed.value = picked.reversed
        val kept = artistSortKept(s)
        val turned = sortReversedKept(SortedList.ARTISTS, picked.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    val artists: StateFlow<Load<List<Artist>>> = combine(
        // A heart can change which artists a plugin's library lists (YouTube Music's subscriptions).
        eachOpening {
            val scope = scope
            if (scope != null) flow { emit(nori.library.artistsIn(scope)) }
            else nori.library.starsVersion.flatMapLatest { nori.library.artists() }
        },
        _sort,
        _reversed,
    ) { list, s, rev -> nori.core.artistsInOrder(list, s, rev) }.flowOn(Dispatchers.IO).asLibraryLoad()
}

class PlaylistsViewModel(app: Application) : NoriViewModel(app) {
    private val _sort = MutableStateFlow(playlistSortSaved(nori.settings.value.listPrefs))
    val sort: StateFlow<PlaylistSort> = _sort
    private val _reversed = MutableStateFlow(sortReversedSaved(nori.settings.value.listPrefs, SortedList.PLAYLISTS))
    val reversed: StateFlow<Boolean> = _reversed

    fun pick(s: PlaylistSort) {
        val sorts = playlistSorts()
        val now = sorts.indexOf(_sort.value).coerceAtLeast(0).toUInt()
        val at = sorts.indexOf(s).coerceAtLeast(0).toUInt()
        val picked = sortPicked(SortPick(now, _reversed.value), at, playlistSortDirection(s) != SortDirection.SHUFFLED)
        _sort.value = s
        _reversed.value = picked.reversed
        val kept = playlistSortKept(s)
        val turned = sortReversedKept(SortedList.PLAYLISTS, picked.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    val playlists: StateFlow<Load<dev.nori.music.ffi.library.SplitPlaylists>> = combine(
        combine(nori.library.playlistsVersion, nori.opens) { v, _ -> v }.flatMapLatest { nori.library.playlists() },
        _sort,
        _reversed,
    ) { list, s, rev ->
        // Sort and split by the core off the main thread: asking it there would open the profile on it.
        nori.core.splitPlaylists(nori.core.playlistsInOrder(list, s, rev))
    }.flowOn(Dispatchers.IO).asLibraryLoad()

}

class StarredViewModel(app: Application) : NoriViewModel(app) {
    // Re-queried on every star change: the one-shot read would otherwise keep a removed favourite
    // until the screen is reopened. The stored answer paints first, so there is no loading flash.
    // This session's marks are laid over it by the core as it is read, so an unstarred item leaves the
    // list at once rather than when the server's new answer arrives.
    @OptIn(ExperimentalCoroutinesApi::class)
    val starred: StateFlow<Load<Starred>> = eachOpening { nori.library.starsVersion.flatMapLatest { nori.library.starred() } }.asLibraryLoad()
}

/**
 * The Library's All page: a shelf for each section the profile offers, the head of that section in the
 * page's one order (the client's `library_overview`). The core says which pages the shelves take
 * (`library_overview_reads`); each is read stored first, then from the server, and the shelves are made
 * again as each arrives.
 */
class LibraryAllViewModel(app: Application) : NoriViewModel(app) {
    val sorts = librarySorts()
    private val picked = MutableStateFlow(nori.settings.value.listPrefs.let { prefs ->
        val sort = librarySortSaved(prefs)
        // A shuffle has no way to turn around, whatever was kept from the order before.
        SortPick(sorts.indexOf(sort).coerceAtLeast(0).toUInt(), sortReversedSaved(prefs, SortedList.LIBRARY) && librarySortDirection(sort) != SortDirection.SHUFFLED)
    })
    val order: StateFlow<SortPick> = picked

    /**
     * Random's shuffle: one per opening of the page (this view model lives as long as the Library tab does),
     * so a star, a refresh or a page arriving leaves the shelves in place.
     */
    private val seed = kotlin.random.Random.nextLong().toULong()

    fun pick(index: Int) {
        val sort = sorts[index]
        val next = sortPicked(picked.value, index.toUInt(), librarySortDirection(sort) != SortDirection.SHUFFLED)
        picked.value = next
        val kept = librarySortKept(sort)
        val turned = sortReversedKept(SortedList.LIBRARY, next.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
    }

    data class Shelves(val order: SortPick, val shelves: List<LibraryShelf>)

    /**
     * [read]'s pages, read again when what it lists changes: the favorites on a star, the playlists when one
     * is made or changed. Null where it cannot be read, so the other shelves still show.
     */
    @OptIn(ExperimentalCoroutinesApi::class)
    private fun pagesOf(read: Read): Flow<Page?> = when (read) {
        Read.StarredItems, is Read.OverviewFavorites, is Read.OverviewArtists -> nori.library.starsVersion
        Read.PlaylistList -> nori.library.playlistsVersion
        else -> flowOf(0)
    }.flatMapLatest {
        nori.library.pages(read).catch<Page?> {
            dev.nori.music.NoriLog.w("all page: $read not read", it)
            emit(null)
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    val shelves: StateFlow<Load<Shelves>> = combine(nori.opens, nori.reportedRules, order) { (_, core), _, choice -> Triple(core, nori.rules.copy(signedOut = emptyList(), needsAccount = emptyList()), choice) }
        // Anew as the profile opens and as its rules change (which sections it offers, whether it keeps an index).
        .distinctUntilChanged()
        .flatMapLatest { (core, _, choice) ->
            val sort = sorts[choice.order.toInt()]
            // Which pages, of the profile as it is now: the albums read follows the order.
            val reads = core.libraryOverviewReads(sort, choice.reversed, seed)
            val pages = if (reads.isEmpty()) flowOf(emptyList<Page>()) else combine(reads.map { pagesOf(it) }) { it.filterNotNull() }
            // The client's, not the core's: it fills the playlists' mosaics from the songs the device keeps.
            val client = nori.client
            // The shelves the index fills are made again as a sync changes it.
            combine(pages, nori.library.indexVersion) { read, _ -> Shelves(choice, client.libraryOverview(read, sort, choice.reversed, seed)) }
        }
        // Made by the core off the main thread: asking it there would open the profile on it.
        .flowOn(Dispatchers.IO).asLibraryLoad()
}

class GenresViewModel(app: Application) : NoriViewModel(app) {
    private val _sort = MutableStateFlow(genreSortSaved(nori.settings.value.listPrefs))
    val sort: StateFlow<GenreSort> = _sort
    private val _reversed = MutableStateFlow(sortReversedSaved(nori.settings.value.listPrefs, SortedList.GENRES))
    val reversed: StateFlow<Boolean> = _reversed

    fun pick(s: GenreSort) {
        val sorts = genreSorts()
        val now = sorts.indexOf(_sort.value).coerceAtLeast(0).toUInt()
        val at = sorts.indexOf(s).coerceAtLeast(0).toUInt()
        val picked = sortPicked(SortPick(now, _reversed.value), at, genreSortDirection(s) != SortDirection.SHUFFLED)
        _sort.value = s
        _reversed.value = picked.reversed
        val kept = genreSortKept(s)
        val turned = sortReversedKept(SortedList.GENRES, picked.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
    }

    val genres: StateFlow<Load<List<Genre>>> = combine(
        eachOpening { nori.library.genres() },
        _sort,
        _reversed,
    ) { list, s, rev -> sortGenres(list, s, rev) }.flowOn(Dispatchers.Default).asLibraryLoad()
}

/** The Library page's own: what the downloads weigh, for its row of places. */
class RadioViewModel(app: Application) : NoriViewModel(app) {
    private val refresh = MutableStateFlow(0)
    @OptIn(ExperimentalCoroutinesApi::class)
    val stations: StateFlow<Load<List<RadioStation>>> = refresh.flatMapLatest { nori.library.radio() }.asLoad()
    /** The station playing with what it announces, or null: its row says so. */
    val playing: StateFlow<dev.nori.music.ffi.model.Song?> = nori.player.state.map { s -> s.current?.takeIf { s.radio } }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)
    fun play(s: RadioStation) = nori.player.playRadio(s)
    fun coverUrl(id: String?) = nori.library.coverUrl(id, dev.nori.music.data.Covers.rules.row.toInt())
    /** The stations changed on the server, or did not: they are read again. */
    fun reread() { refresh.value++ }
}

// ---- detail screens; ids arrive through [open] because the UI layer owns navigation ----

@OptIn(ExperimentalCoroutinesApi::class)
abstract class DetailViewModel<T>(app: Application) : NoriViewModel(app) {
    /** The item shown: its id, and the profile's source it comes from (null: the profile's own). */
    protected val id = MutableStateFlow<Pair<String, String?>?>(null)
    fun open(id: String, source: String?) { this.id.value = id to source }
    protected abstract fun load(id: String, source: String?): kotlinx.coroutines.flow.Flow<T>
    val ui: StateFlow<Load<T>> by lazy { id.flatMapLatest { if (it == null) flow { } else load(it.first, it.second) }.asLoad() }
}

data class AlbumPlayingRow(val stream: Song, val row: dev.nori.music.ffi.model.ItemKey)

open class AlbumViewModel(app: Application) : DetailViewModel<AlbumDetail>(app) {
    // A refreshed album can list the downloaded file while the queue still holds the provider stream.
    private val playing = nori.player.state.distinctUntilChanged { old, new ->
        old.origin == new.origin && old.current == new.current
    }
    val changedRow = combine(ui, playing) { load, state ->
        val detail = (load as? Load.Ready)?.data ?: return@combine null
        val current = state.current ?: return@combine null
        val songs = detail.songs
        if (current.albumId == null || songs.any { it.id == current.id && it.source == current.source }) return@combine null
        val fromAlbum = nori.session.playlistFrom(detail.queue)
        if (!fromAlbum && songs.none { it.albumId == current.albumId && it.source == current.source }) return@combine null
        val index = dev.nori.music.ffi.library.albumPlayingRow(songs, current, fromAlbum) ?: return@combine null
        AlbumPlayingRow(current, songs[index.toInt()].key)
    }.flowOn(Dispatchers.Default).distinctUntilChanged()

    /**
     * Read again when a provider's song (octo-fiesta) starts sounding and when it stops: playing it made
     * the server download it into the library, and its row's cloud goes only once the server is asked
     * again (the core never takes a stored page with a provider's song for fresh). Only while the page
     * is watched, and only on those moves, not on every player event.
     */
    @OptIn(ExperimentalCoroutinesApi::class)
    override fun load(id: String, source: String?) = remoteSounding().flatMapLatest { nori.library.album(id, source) }

    private fun remoteSounding() = nori.player.state.map { s -> s.current?.takeIf { s.playing && it.isExternal }?.id }.distinctUntilChanged()
}

/** An album's downloaded songs; once none are left, the album's own page, so removing them leaves it open. */
class DownloadedAlbumViewModel(app: Application) : AlbumViewModel(app) {
    @OptIn(ExperimentalCoroutinesApi::class)
    override fun load(id: String, source: String?) = nori.downloads.state
        .map { withContext(Dispatchers.IO) { nori.downloads.downloadedAlbum(id, source) } }
        .distinctUntilChanged()
        .flatMapLatest { saved -> saved?.let { flowOf(it) } ?: super.load(id, source) }
}

data class ArtistUi(val detail: ArtistDetail, val info: ArtistInfo?, val top: List<Song>)

open class ArtistViewModel(app: Application) : DetailViewModel<ArtistUi>(app) {
    /**
     * The page with its about part and top songs, each asked for beside it, not after it, and once: a newer answer
     * of the page (the server's over the offline index's, a group's sources joined) leaves both as they are.
     */
    override fun load(id: String, source: String?): Flow<ArtistUi> = channelFlow {
        val page = MutableStateFlow<ArtistDetail?>(null)
        val info = MutableStateFlow<ArtistInfo?>(null)
        val top = MutableStateFlow<List<Song>>(emptyList())
        launch { nori.library.artistInfo(id, source).catch { }.collect { info.value = it } }
        launch { combine(page.filterNotNull(), info, top) { d, i, t -> ArtistUi(d, i, t) }.collect { send(it) } }
        var asked: Read? = null
        var reading: kotlinx.coroutines.Job? = null
        nori.library.artist(id, source).collect { d ->
            page.value = d
            // None where the page lists the artist's songs already (a provider's top songs).
            val read = dev.nori.music.ffi.artistTopSongs(d.artist, d.songs.isNotEmpty())
            if (read == asked) return@collect
            asked = read
            reading?.cancel()
            if (read == null) top.value = emptyList()
            else reading = launch { nori.library.topSongs(read).catch { }.collect { top.value = it } }
        }
    }
}

/** An artist's downloaded albums and songs; once none are left, the artist's own page if it has an id. */
class DownloadedArtistViewModel(app: Application) : ArtistViewModel(app) {
    private var artistName: String = ""
    fun openDownloaded(id: String, name: String, source: String?) {
        artistName = name
        open(id, source)
    }
    @OptIn(ExperimentalCoroutinesApi::class)
    override fun load(id: String, source: String?) = nori.downloads.state
        .map { withContext(Dispatchers.IO) { nori.core.downloadedArtist(id, artistName, source) } }
        .distinctUntilChanged()
        .flatMapLatest { saved ->
            saved?.let { flowOf(ArtistUi(it, null, emptyList())) }
                ?: if (id.isNotEmpty()) super.load(id, source) else flow { }
        }
}

@OptIn(ExperimentalCoroutinesApi::class)
/**
 * A playlist as its page shows it: its songs in the order picked for it. Made off the UI thread, which a long
 * playlist's sorting would hold up for each page of songs read.
 */
class PlaylistShown(val detail: PlaylistDetail, val order: PlaylistSongOrder) {
    /** Whether its rows can be moved and taken out: a downloaded playlist's are only some of the playlist's. */
    val rowsEditable: Boolean = !detail.downloaded
    /** In the playlist's own order: its songs can be moved. */
    val own: Boolean = dev.nori.music.ffi.library.playlistSongOrderOwn(order)
    // In its own order the songs are where they are: they need not go over to the core to be told so.
    private val ordered =
        if (own) dev.nori.music.ffi.library.playlistSongsUnsorted(detail.songs.size.toUInt(), detail.songs.any { it.starredAt != null })
        else dev.nori.music.ffi.library.playlistSongsOrdered(detail.songs, order)
    /** The orders offered; none for a song or two. */
    val sorts: List<PlaylistSongSort> = ordered.sorts
    val songs: List<Song> = if (own) detail.songs else ordered.places.map { detail.songs[it.toInt()] }
    /** Each row's key, the same in every order, so a new order moves the rows to their places. */
    val keys: List<String> = dev.nori.music.app.ui.rowKeysOf(detail.songs).let { keys -> if (own) keys else ordered.places.map { keys[it.toInt()] } }

    /** The row of the playlist's own list shown at [at]: what an edit names. */
    fun place(at: Int): Int = if (own) at else ordered.places[at].toInt()
}

open class PlaylistViewModel(app: Application) : NoriViewModel(app) {
    /** The playlist shown: its id, and where it is kept. */
    protected val shown = MutableStateFlow<Pair<String, dev.nori.music.ffi.PlaylistAt>?>(null)
    fun open(id: String, at: dev.nori.music.ffi.PlaylistAt) { shown.value = id to at }

    // When the server confirms the preview unchanged, keep the same sorted rows.
    @OptIn(ExperimentalCoroutinesApi::class)
    protected open fun loadPlaylist(id: String, at: dev.nori.music.ffi.PlaylistAt) =
        nori.library.playlistsVersion.flatMapLatest { nori.library.playlist(id, at) }.distinctUntilChanged()

    /** Read again after a playlist changed here (renamed, a song moved or taken out). */
    @OptIn(ExperimentalCoroutinesApi::class)
    val ui: StateFlow<Load<PlaylistShown>> by lazy {
        shown.flatMapLatest { s -> if (s == null) flow { } else loadPlaylist(s.first, s.second) }
            .flatMapLatest { detail -> order(detail.playlist).map { PlaylistShown(detail, it) } }
            .flowOn(Dispatchers.Default)
            .asLoad()
    }

    /** The playlist whose songs' order is read and kept, and that order (each playlist keeps its own). */
    private var ordered: Pair<dev.nori.music.ffi.model.Playlist, MutableStateFlow<PlaylistSongOrder>>? = null

    /** The order [playlist]'s songs were left in (the core's `playlist_song_order_saved`), read once per playlist. */
    @Synchronized
    private fun order(playlist: dev.nori.music.ffi.model.Playlist): StateFlow<PlaylistSongOrder> {
        ordered?.let { (p, order) -> if (p.id == playlist.id && p.source == playlist.source && p.mixed == playlist.mixed) return order }
        return MutableStateFlow(playlistSongOrderSaved(nori.settings.value.listPrefs, playlist)).also { ordered = playlist to it }
    }

    /** A tap on [sort]: the order shown turns around, another starts its own way, and the playlist keeps it. */
    @Synchronized
    fun pickOrder(sort: PlaylistSongSort) {
        val (playlist, order) = ordered ?: return
        val next = playlistSongOrderPicked(order.value, sort)
        order.value = next
        val kept = playlistSongOrderKept(playlist, next)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value)) }
    }
}

/** A playlist's downloaded songs; once none are left, the playlist's own page. */
class DownloadedPlaylistViewModel(app: Application) : PlaylistViewModel(app) {
    @OptIn(ExperimentalCoroutinesApi::class)
    override fun loadPlaylist(id: String, at: dev.nori.music.ffi.PlaylistAt) = nori.downloads.state
        .map {
            val (source, mixed) = when (at) {
                is dev.nori.music.ffi.PlaylistAt.Source -> at.source to false
                dev.nori.music.ffi.PlaylistAt.Device -> null to true
            }
            withContext(Dispatchers.IO) { nori.core.downloadedPlaylist(id, source, mixed) }
        }
        .distinctUntilChanged()
        .flatMapLatest { saved -> saved?.let { flowOf(it) } ?: super.loadPlaylist(id, at) }
}

/** What a Library list's Filter and Favorites are saved under, past the end of the process. */
private const val FILTER = "list.filter"
private const val FAVORITES = "list.favorites"

/** [f] as Android saves it; its Find has a place of its own. */
internal fun filterKept(f: LibraryFilter): ArrayList<String?> =
    arrayListOf(f.genre, f.yearFrom.toString(), f.yearTo.toString(), f.grouping, f.mood, f.compilation?.toString(), f.releaseType)

/** The filter [filterKept] kept as [kept]; none for none, or for another version's. */
internal fun filterFrom(kept: List<String?>?): LibraryFilter {
    if (kept?.size != 7) return emptyLibraryFilter()
    return LibraryFilter(kept[0], kept[1]?.toUIntOrNull() ?: 0u, kept[2]?.toUIntOrNull() ?: 0u, kept[3], kept[4], kept[5]?.toBooleanStrictOrNull(), kept[6], "")
}

/** The arguments a Library list's view model is made with on a genre's page (`genre_scope`). */
const val SCOPE_GENRE = "scope.genre"
/** The arguments a Library list's view model is made with on a decade's page, its first year (`decade_scope`). */
const val SCOPE_DECADE = "scope.decade"

/** The genre or the decade a Library list's view model is locked to, from the arguments it was made with; null in the Library. */
fun scopeOf(handle: androidx.lifecycle.SavedStateHandle): LibraryFilter? =
    handle.get<String>(SCOPE_GENRE)?.let { dev.nori.music.ffi.library.genreScope(it) }
        ?: handle.get<Int>(SCOPE_DECADE)?.let { dev.nori.music.ffi.library.decadeScope(it.toUInt()) }

/**
 * A genre's or a decade's page as read: its songs, for Play and the songs alone without an index, and what its
 * lists hold (null without an index). Null songs are still on their way: the page shows without them.
 */
class ScopePage(val songs: List<Song>?, val summary: dev.nori.music.ffi.library.ScopeSummary?)

/** A genre's or a decade's page: its head and which of the Library's lists it shows, one choice for every such page. */
abstract class ScopePageViewModel(app: Application) : DetailViewModel<ScopePage>(app) {
    private val _view = MutableStateFlow(dev.nori.music.ffi.library.songsViewSaved(nori.settings.value.listPrefs))
    /** The view pages of songs were left in; a page shows it where it offers it (`songs_view_shown`). */
    val view: StateFlow<dev.nori.music.ffi.library.SongsView> = _view

    /** The songs last read: they stay while the index is read again. */
    private var last: List<Song>? = null

    /** The page locked to [scope], [songs] all of it: what its lists hold first, where a large genre's songs take a while. */
    @OptIn(ExperimentalCoroutinesApi::class)
    protected fun pageOf(scope: LibraryFilter, songs: suspend () -> List<Song>) = nori.library.indexVersion.flatMapLatest {
        flow {
            val summary = nori.library.scopeSummary(scope)
            if (summary != null) emit(ScopePage(last, summary))
            emit(ScopePage(songs().also { last = it }, summary))
        }
    }

    fun pickView(view: dev.nori.music.ffi.library.SongsView) {
        _view.value = view
        val kept = dev.nori.music.ffi.library.songsViewKept(view)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value)) }
    }
}

class GenreViewModel(app: Application) : ScopePageViewModel(app) {
    override fun load(id: String, source: String?) = pageOf(dev.nori.music.ffi.library.genreScope(id)) { nori.library.songsByGenre(id) }
}

class DecadeViewModel(app: Application) : ScopePageViewModel(app) {
    override fun load(id: String, source: String?) = pageOf(dev.nori.music.ffi.library.decadeScope(id.toUInt())) { nori.library.decadeSongs(id.toInt()) }
}

/** The orders of the "all songs" list; what each sorts on is the core's (`song_sorts`), its name Say's. */
enum class SongSort { TITLE, ARTIST, ALBUM, YEAR, ADDED, RECENT, PLAYS, LONGEST }

/** Every song of the offline index, a page at a time; the server's, where the profile keeps no index (the core's `songs_listed`). */
/** The Library's songs list; on a genre's or a decade's page ([scopeOf]), the same list locked to its genre or years. */
class SongsViewModel(app: Application, private val handle: androidx.lifecycle.SavedStateHandle) : NoriViewModel(app) {
    private val scope = scopeOf(handle)
    private val _sort = MutableStateFlow(SongSort.valueOf(songSortSaved(nori.settings.value.listPrefs)))
    val sort: StateFlow<SongSort> = _sort
    private val _reversed = MutableStateFlow(sortReversedSaved(nori.settings.value.listPrefs, SortedList.SONGS))
    /** The order runs against its own way (picked again). */
    val reversed: StateFlow<Boolean> = _reversed
    private val _starred = MutableStateFlow(handle[FAVORITES] ?: false)
    val starredOnly: StateFlow<Boolean> = _starred
    private val _filter = MutableStateFlow(filterFrom(handle[FILTER]))
    val filter: StateFlow<LibraryFilter> = _filter
    private val _facets = MutableStateFlow<LibraryFacets?>(null)
    val facets: StateFlow<LibraryFacets?> = _facets
    /** What the list's Find holds: the core looks through the whole list for it, read or not. */
    val find: StateFlow<String> = handle.getStateFlow(FIND, "")
    private val _foundFor = MutableStateFlow(find.value)
    /** What [songs] were found for: [find], once its answer is in. */
    val foundFor: StateFlow<String> = _foundFor
    private val _songs = MutableStateFlow(Grown.empty<Song>())
    val songs: StateFlow<List<Song>> = _songs
    /** The next page takes the place of what is listed, rather than following it. */
    private var anew = false
    private val _read = MutableStateFlow(false)
    /** The first page is in: [songs] empty is a list with none, not one still on its way. */
    val read: StateFlow<Boolean> = _read
    private val _failed = MutableStateFlow<Load.Failed?>(null)
    /** The list could not be read, and nothing of it shows. */
    val failed: StateFlow<Load.Failed?> = _failed
    private val pages = Pager(viewModelScope) { if (!_read.value) _failed.value = Load.Failed(dev.nori.music.app.ui.say.pageFailure(it)) { loadMore() } }
    /** The list was read to its end. */
    private var ended = false
    /** How many songs a list read again over itself is read to at least, so its place in it stays. */
    private var upTo = 0

    init {
        loadMore()
        resetPagesWhenReopened(_songs, ::reset)
        retryWhenBack(_failed, _songs) { loadMore() }
        // Opened while the first sync ran, it ended at the songs there were: read again as more come, as far as
        // it was. One not read to its end goes on into them by itself.
        viewModelScope.launch {
            nori.library.indexVersion.drop(1).collectLatest {
                _songs.subscriptionCount.first { it > 0 }
                if (!_read.value || !ended) return@collectLatest
                pages.reset()
                anew = true
                upTo = _songs.value.size
                loadMore()
            }
        }
        viewModelScope.launch {
            whileIndexed {
                nori.library.indexVersion.map { runCatching { scope?.let { nori.library.libraryFacetsIn(false, it) } ?: nori.library.libraryFacets(albums = false) }.getOrNull() }
            }.collect { _facets.value = it }
        }
    }

    /** Order [s] tapped: another order in its own way, the same one turned around (the core's `sort_picked`). */
    fun pick(s: SongSort) {
        val picked = sortPicked(SortPick(_sort.value.ordinal.toUInt(), _reversed.value), s.ordinal.toUInt(), songSortDirection(s.name) != SortDirection.SHUFFLED)
        _sort.value = s
        _reversed.value = picked.reversed
        val kept = songSortKept(s.name)
        val turned = sortReversedKept(SortedList.SONGS, picked.reversed)
        nori.settings.update { it.copy(listPrefs = it.listPrefs + (kept.key to kept.value) + (turned.key to turned.value)) }
        reset()
    }
    fun setStarredOnly(on: Boolean) { _starred.value = on; handle[FAVORITES] = on; reset() }
    fun setFilter(next: LibraryFilter) {
        if (next == _filter.value) return
        _filter.value = next
        handle[FILTER] = filterKept(next)
        reset()
    }
    fun clearFilter() = setFilter(emptyLibraryFilter())
    /** The songs listed stay until those found for [text] are read, once the typing rests. */
    fun setFind(text: String) {
        val asked = text.isNotBlank() || find.value.isNotBlank()
        handle[FIND] = text
        if (!asked) return
        pages.reset()
        anew = true
        upTo = 0
        loadMore(FIND_RESTS_MS)
    }
    private fun reset() { pages.reset(); anew = false; upTo = 0; _songs.value = Grown.empty(); _read.value = false; loadMore() }

    /** What narrows the list now: the filter, the page's scope and Find's words. */
    fun narrowed(): LibraryFilter =
        (scope?.let { dev.nori.music.ffi.library.scoped(it, _filter.value) } ?: _filter.value).copy(find = find.value.takeIf { it.isNotBlank() }.orEmpty())

    fun loadMore(afterMs: Long = 0) {
        _failed.value = null
        val s = _sort.value
        val turned = _reversed.value
        val st = _starred.value
        val filter = narrowed()
        val words = filter.find
        pages.next {
            if (afterMs > 0) kotlinx.coroutines.delay(afterMs)
            val from = if (anew) 0 else _songs.value.size
            var next = nori.library.songsListedFiltered(s.name, turned, st, filter, from.toUInt())
            var got = next.songs
            while (from == 0 && got.size < upTo && !next.exhausted) {
                next = nori.library.songsListedFiltered(s.name, turned, st, filter, got.size.toUInt())
                got = got + next.songs
            }
            anew = false
            upTo = 0
            ended = next.exhausted
            _songs.value = _songs.value.from(from, got)
            _foundFor.value = words
            _read.value = true
            !next.exhausted
        }
    }

    private companion object {
        const val FIND = "find"
        /** How long typing in Find rests before the core is asked: each letter's answer would be out of date with the next. */
        const val FIND_RESTS_MS = 150L
    }
}

class DecadesViewModel(app: Application) : NoriViewModel(app) {
    @OptIn(ExperimentalCoroutinesApi::class)
    val decades: StateFlow<Load<List<dev.nori.music.ffi.library.Decade>>> = nori.library.indexVersion.mapLatest { nori.library.decades() }.distinctUntilChanged().asLoad()
}

class FoldersViewModel(app: Application) : NoriViewModel(app) {
    val reversed = MutableStateFlow(false)
    val roots: StateFlow<Load<List<Artist>>> = eachOpening { nori.library.folders() }
        .combine(reversed) { roots, reverse -> nori.core.artistsInOrder(roots, ArtistSort.BY_NAME, reverse) }
        .flowOn(Dispatchers.Default).asLoad()
}

data class FolderUi(val directory: Directory, val folders: List<Artist>, val rows: List<UInt>?)

class FolderViewModel(app: Application, handle: androidx.lifecycle.SavedStateHandle) : DetailViewModel<FolderUi>(app) {
    val find: MutableStateFlow<String> = handle.getMutableStateFlow("folder.find", "")
    private val _order = MutableStateFlow(SortPick(0u, false))
    val order: StateFlow<SortPick> = _order

    fun pick(index: Int) {
        _order.update { sortPicked(it, index.toUInt(), true) }
    }

    override fun load(id: String, source: String?) = nori.library.folder(id, source).combine(order) { folder, pick ->
        val sort = FolderSort.entries[pick.order.toInt()]
        when {
            folder.songs.size < 2 -> folder.copy(folders = nori.core.artistsInOrder(folder.folders, ArtistSort.BY_NAME, pick.reversed))
            sort == FolderSort.ORIGINAL && !pick.reversed -> folder
            else -> {
                val rows = folderSongOrder(folder.songs, sort, pick.reversed)
                folder.copy(songs = rows.map { folder.songs[it.toInt()] })
            }
        }
    }.map { directory ->
        val folders = TextIndex(directory.folders.map { listOf(it.name) })
        val songs = TextIndex(directory.songs.map { listOf(it.title, it.artist, it.album) })
        Triple(directory, folders, songs)
    }.combine(find) { (directory, folders, songs), query ->
        if (query.isBlank()) FolderUi(directory, directory.folders, null)
        else FolderUi(directory, folders.view(query).rows.map { directory.folders[it.toInt()] }, songs.view(query).rows)
    }.flowOn(Dispatchers.Default)
}

