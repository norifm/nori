package dev.nori.music.app.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.ui.zIndex
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.pulltorefresh.pullToRefresh
import androidx.compose.material3.pulltorefresh.PullToRefreshState
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.material3.Icon
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import kotlinx.coroutines.launch
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.CardItem
import dev.nori.music.app.vm.cards
import dev.nori.music.app.vm.HomeViewModel
import dev.nori.music.ffi.settings.HomeRow
import dev.nori.music.ffi.ShelfItems
import dev.nori.music.ffi.library.HomeShape
import dev.nori.music.ffi.model.Album

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(actions: ActionsViewModel, settings: dev.nori.music.app.vm.SettingsViewModel, vm: HomeViewModel = viewModel()) {
    val nav = LocalNav.current
    val title: @Composable () -> Unit = {
        LargeTitle(say.listenNow, trailing = { ProfileButton(settings) { nav.settingsGroup("servers") } })
    }
    val waits by actions.libraryWaits.collectAsStateWithLifecycle()
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    val wait = waits
    if (wait != null && !prefs.offlineMode) {
        val frame = LocalFirstFrame.current
        androidx.compose.runtime.SideEffect { frame.claim(true) }
        LazyColumn(Modifier.pageToEdges().underStatusBar(), contentPadding = pagePadding(LocalChromeInset.current + Space.gutter, top = LocalStatusRoom.current)) {
            item(key = "title") { title() }
            item { LibraryWaiting(wait) }
        }
        return
    }
    val load by vm.ui.collectAsStateWithLifecycle()
    // The first frame waits for the page, and for the colours its first screen wears (FirstFrame).
    val first = LocalFirstFrame.current
    val context = androidx.compose.ui.platform.LocalContext.current
    val papers = LocalPapers.current
    val tints by vm.firstTints.collectAsStateWithLifecycle()
    var dressed by remember { mutableStateOf(false) }
    LaunchedEffect(tints) {
        val urls = tints ?: return@LaunchedEffect
        kotlinx.coroutines.coroutineScope { urls.forEach { launch { warmCoverPage(context, it, papers) } } }
        dressed = true
    }
    val whole = load !is dev.nori.music.app.vm.Load.Loading && (load !is dev.nori.music.app.vm.Load.Ready || dressed)
    androidx.compose.runtime.SideEffect { first.claim(whole) }
    // "For you" is the profile's where it has one (`ProfileRules.mixes`): a jam guest's Home is the host's shelves.
    val mixes = LocalRules.current.mixes
    val noLibrary = LocalRules.current.sections.isEmpty()
    val closed by vm.closedToGuests.collectAsStateWithLifecycle()
    val offer by vm.offer.collectAsStateWithLifecycle()
    // The last offer shown, drawn while its card leaves after the offer itself is gone.
    val shownOffer = remember { arrayOfNulls<dev.nori.music.ffi.library.QueueOffer>(1) }
    // Each time the page comes into sight: back from another app, or the phone unlocked.
    androidx.lifecycle.compose.LifecycleStartEffect(Unit) { vm.lookForOffer(); onStopOrDispose {} }
    val sketch: @Composable () -> Unit = {
        PageSketch(dev.nori.music.ffi.library.Reading.HOME, Modifier.pageToEdges().underStatusBar(), pagePadding(0.dp, LocalStatusRoom.current)) {
            title()
        }
    }
    LoadBox(load, sketch = sketch) { ui ->
        val refreshing by vm.refreshing.collectAsStateWithLifecycle()
        val pull = rememberPullToRefreshState()
        // A pull refreshes; not on a TV, where the remote's up scrolling the page back to its top read as one.
        androidx.compose.foundation.layout.Box(
            Modifier.pullToRefresh(refreshing, pull, enabled = !LocalTv.current, onRefresh = vm::refresh),
        ) {
        // The page follows the pull down, and stays down while the refresh runs, so the ring has a gap of its
        // own above the title rather than landing on whatever comes first.
        LazyColumn(Modifier.remoteRestores().pageToEdges().underStatusBar().graphicsLayer { translationY = pullGap(pull).toPx() }, contentPadding = pagePadding(LocalChromeInset.current + Space.gutter, top = LocalStatusRoom.current)) {
            // The title and the profile in use, as Apple's has the account: shuffling the library lives in
            // Library, and which rows this page has in Settings, Appearance.
            item(key = "title") { title() }
            // Offline mode is a choice that lasts, made in the devices sheet or Settings: the page says it is
            // on, as it holds only what is on this phone, and turns it off where it is seen.
            if (ui.offline) item(key = "offline") { OfflineStrip(itemMotion()) { settings.update { it.copy(offlineMode = false) } } }
            if (ui.filters.isNotEmpty()) item(key = "filters") {
                SectionStrip(
                    listOf(say.searchAll) + ui.filters.map { it.label }, ui.filters.indexOf(ui.selected) + 1,
                    Modifier.bleedsToEdges().padding(vertical = 5.dp),
                ) { vm.select(ui.filters.getOrNull(it - 1)) }
            }
            ui.filterError?.let { message ->
                item(key = "filter-error") { Text(message, Modifier.padding(Space.gutter), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
            // Keep the last offer through the fade. Resume still starts after the exit so starting
            // playback cannot stall it midway through a frame.
            if (offer != null) shownOffer[0] = offer
            shownOffer[0]?.let { o ->
                item(key = "offer") {
                    androidx.compose.runtime.key(o) {
                        var taking by remember { mutableStateOf(false) }
                        var swiped by remember { mutableStateOf(false) }
                        val shown = remember { androidx.compose.animation.core.MutableTransitionState(offer != null) }
                        shown.targetState = offer != null && !taking
                        if (taking && shown.isIdle && !shown.currentState) LaunchedEffect(o) { vm.takeOffer() }
                        // Let the whole card fade before the next shelf reaches it. A completed
                        // swipe has already cleared the space, so the shelf can move at once.
                        val delay = if (swiped) 0 else stage.fadeOutMs
                        val fold = androidx.compose.animation.shrinkVertically(
                            animationSpec = if (AppMotion.reduce) androidx.compose.animation.core.snap(delay)
                            else androidx.compose.animation.core.tween(stage.moveMs - delay, delay, AppMotion.Ease),
                            shrinkTowards = androidx.compose.ui.Alignment.Top,
                            clip = false,
                        )
                        androidx.compose.animation.AnimatedVisibility(
                            shown, enter = androidx.compose.animation.EnterTransition.None,
                            exit = if (swiped) fold else AppMotion.vanish() + fold,
                        ) {
                            androidx.compose.material3.SwipeToDismissBox(
                                state = androidx.compose.material3.rememberSwipeToDismissBoxState(),
                                backgroundContent = {},
                                gesturesEnabled = shown.targetState,
                                onDismiss = {
                                    swiped = true
                                    vm.dismissOffer()
                                },
                            ) {
                                QueueOfferCard(o, actions, { taking = true }, vm::dismissOffer)
                            }
                        }
                    }
                }
            }
            if (closed && ui.rows.all { it.isEmpty }) item(key = "closed") {
                Text(say.homeClosedToGuests, Modifier.padding(vertical = 12.dp), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // A profile with no library and nothing in its feed (a provider's, offline) is found through search.
            if (noLibrary && !ui.offline && ui.feed.isEmpty() && ui.selected == null) item(key = "search") {
                Text(say.searchIsTheWayIn, Modifier.padding(horizontal = Space.gutter, vertical = 12.dp), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // Favourites are always here; the mixes join them when the taste model is on (MixesViewModel).
            var firstSection = shownOffer[0] == null
            // A mix is drawn from the whole library and would stream: offline mode's Home has none.
            if (mixes && ui.selected == null && !ui.offline) {
                val first = firstSection
                firstSection = false
                item(key = "mixes") { Column(itemMotion()) { SectionTitle(say.forYou, first = first); MixTiles() } }
            }
            // A source's own shelves (`ProfileRules.feed`) and the plugins', titled as each titles them.
            // Kept apart by title, not place, so a newer feed moves each shelf to its own place.
            // The library's rows and the sources' own shelves in the order the core weaves them.
            val titled = mutableMapOf<String, Int>()
            // A first start: the shelves' places until the first of them is answered.
            if (ui.reading) sketchItem(dev.nori.music.ffi.library.Reading.HOME)
            fun claimFirst(): Boolean = firstSection.also { firstSection = false }
            ui.places.forEach { place ->
                when (place) {
                    is dev.nori.music.ffi.HomePlace.Feed -> {
                        val i = place.at.toInt()
                        val f = ui.feed.getOrNull(i) ?: return@forEach
                        val route = "feed-$i"
                        val key = "feed:${f.title}#${titled.merge(f.title, 1, Int::plus)}"
                        // Its songs as rows, the rest under them as cards, all under one title that opens the whole shelf.
                        val cards = f.cards()
                        val songs = f.songs.isNotEmpty()
                        if (songs) songColumns(f.title, f.songs, vm, actions, dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, f.title), route, "$key-songs", claimFirst())
                        if (cards.isNotEmpty()) cardShelf(f.title.takeUnless { songs }, cards, vm, route, "$key-cards", !songs && claimFirst())
                    }
                    is dev.nori.music.ffi.HomePlace.Row -> {
                        val s = ui.rows.getOrNull(place.at.toInt()) ?: return@forEach
                        if (s.isEmpty) return@forEach
                        // Songs as rows in columns and the albums played lately as tiles, where the core shapes them so.
                        val title = say.homeRow(s.row)
                        when (val items = s.items) {
                            is ShelfItems.Albums ->
                                if (s.shape == HomeShape.TILES) tileShelf(title, items.v, vm, s.row.name, claimFirst())
                                else shelf(title, items.v, vm, s.row.name, first = claimFirst())
                            is ShelfItems.Playlists -> playlistShelf(title, items.v, vm, s.row.name, first = claimFirst())
                            is ShelfItems.Songs ->
                                if (s.shape == HomeShape.SONGS) songColumns(title, items.v, vm, actions, s.origin, s.row.name, first = claimFirst())
                                else songShelf(title, items.v, vm, actions, s.origin, s.row.name, first = claimFirst())
                            null -> Unit
                        }
                    }
                }
            }
        }
        RefreshMark(pull, refreshing)
        }
    }
}

/** Offline mode on, under Home's title, and Turn off. */
@Composable
private fun OfflineStrip(modifier: Modifier = Modifier, onOff: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    // The words on the page's gutter; Turn off's own padding (a text button's 12 dp) brings its word to the far one.
    Row(modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter - 12.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        Icon(Iconoir.CloudXmark, null, Modifier.size(18.dp), tint = scheme.onSurfaceVariant)
        Text(
            say.offlineMode, Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodyMedium,
            color = scheme.onSurfaceVariant, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
        )
        TextAction(say.homeOfflineOff, onOff)
    }
}

/** How far the page has come down under a pull: the gap the ring sits in. */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
private fun pullGap(state: PullToRefreshState) = PULL_GAP * state.distanceFraction.coerceIn(0f, 1.3f)

private val PULL_GAP = 56.dp
private val RING = 18.dp

/**
 * What a pull at the top of the page looks like: a thin ring, no container and nothing behind it, in the
 * middle of the gap the page leaves as it comes down ([pullGap]). The Material indicator is a filled
 * circle on a raised plate, which on this page reads as a button that has landed in the wrong place.
 * While the finger is down the ring fills as far as the pull has come, which is a static value read in
 * the draw phase; only once the refresh is really running does it turn, and it is gone the moment that
 * is over. At rest it is drawn at zero opacity, so an idle page has nothing at its top and nothing
 * animating there either.
 */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun androidx.compose.foundation.layout.BoxScope.RefreshMark(state: PullToRefreshState, refreshing: Boolean) {
    val tint = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.5f)
    Box(
        Modifier.align(androidx.compose.ui.Alignment.TopCenter)
            .graphicsLayer {
                val d = state.distanceFraction
                alpha = if (refreshing) 1f else (d * 1.6f - 0.15f).coerceIn(0f, 1f)
                translationY = ((pullGap(state) - RING) / 2).coerceAtLeast(0.dp).toPx()
            },
    ) {
        if (refreshing) androidx.compose.material3.CircularProgressIndicator(Modifier.size(RING), color = tint, strokeWidth = 2.dp)
        else androidx.compose.material3.CircularProgressIndicator(
            progress = { state.distanceFraction.coerceIn(0f, 1f) },
            modifier = Modifier.size(RING), color = tint, strokeWidth = 2.dp,
            trackColor = androidx.compose.ui.graphics.Color.Transparent,
            gapSize = 0.dp,
        )
    }
}

private data class AlbumPrint(val album: Album, val cover: CoverImage)

/** Fade a complete new print over the old one. Fading both layers exposes the page halfway through. */
@Composable
private fun HomeAlbumSlot(
    album: Album,
    vm: dev.nori.music.app.vm.NoriViewModel,
    size: androidx.compose.ui.unit.Dp,
    content: @Composable (Album, String?, Boolean) -> Unit,
) {
    val url = vm.cover(album.coverArt, CoverSize.CARD)
    if (AppMotion.reduce) {
        content(album, url, true)
        return
    }
    // Own the normal cover request here. A replacement waits for a picture or a missing
    // result instead of fading through a loading plate. The initial print never waits.
    val px = with(androidx.compose.ui.platform.LocalDensity.current) { size.roundToPx() }
    val cover = rememberCover(url, px)
    val next = remember(album, cover) { AlbumPrint(album, cover) }
    var last by remember { mutableStateOf(next) }
    val target = if (cover.image == null && cover.state == CoverImage.LOADING) last else next
    androidx.compose.runtime.SideEffect { last = target }
    AnimatedContent(
        targetState = target,
        // A play count or a new timestamp alone doesn't change the print.
        contentKey = { (a, image) -> listOf(a.rowKey, image.url, a.name, a.subtitle, a.isExternal) },
        transitionSpec = {
            (fadeIn(tween(220, easing = LinearEasing)) togetherWith ExitTransition.KeepUntilTransitionsFinished).using(null)
        },
        label = "Home album",
    ) { shown ->
        val current = shown == target
        // An opaque background replaces the old lettering as well as the cover. Only the new
        // album takes input, appears in accessibility, or lends its cover to a page transition.
        Box(Modifier.background(MaterialTheme.colorScheme.background).then(if (current) Modifier else Modifier.clearAndSetSemantics {})) {
            androidx.compose.runtime.CompositionLocalProvider(LocalShelfCover provides shown.cover) {
                content(shown.album, shown.cover.url, current)
            }
        }
    }
}

/** A shelf of album prints under its [title], which opens the whole row ([more], else Home's row [route]). */
internal fun androidx.compose.foundation.lazy.LazyListScope.shelf(
    title: String,
    albums: List<Album>,
    vm: dev.nori.music.app.vm.NoriViewModel,
    route: String,
    key: String = route,
    first: Boolean = false,
    more: (() -> Unit)? = null,
) {
    item(key = key, contentType = "shelf") {
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = more ?: { nav.homeRow(route, (vm as? HomeViewModel)?.filteredShelf(route)) }, first = first)
            val home = vm is HomeViewModel
            val state = if (home) rememberLazyListState() else rememberShelfState(albums.firstOrNull()?.id)
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), state, contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (home) {
                    // Index keys keep the viewport and each print in place when a new album leads.
                    items(albums.size, contentType = { "album" }) { index ->
                        HomeAlbumSlot(albums[index], vm, PRINT) { a, url, current ->
                            AlbumCard(a, url, PRINT, { nav.album(a.id, a) },
                                enabled = current, opens = if (current) "album/${a.id}" else null)
                        }
                    }
                } else {
                    items(albums, key = { it.rowKey }, contentType = { "album" }) { a -> AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { nav.album(a.id, a) }, itemMotion()) }
                }
            }
        }
    }
}

/** A feed's shelf of [cards] side by side, whatever each is; with no [title], what goes on under the songs above it. */
private fun androidx.compose.foundation.lazy.LazyListScope.cardShelf(title: String?, cards: List<CardItem>, vm: HomeViewModel, route: String, key: String, first: Boolean) {
    item(key = key, contentType = "shelf") {
        val nav = LocalNav.current
        // Artists alone are small, as on every shelf of them; among prints they are as wide as those.
        val size = if (cards.first() is CardItem.OfArtist) ARTIST_PRINT else PRINT
        Column(itemMotion()) {
            if (title != null) SectionTitle(title, onMore = { nav.homeRow(route, vm.filteredShelf(route)) }, first = first) else Spacer(Modifier.height(Space.row))
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(cards.first().rowKey), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                items(cards, key = { it.rowKey }, contentType = { it::class }) { FeedCard(it, vm, size, itemMotion()) }
            }
        }
    }
}

/** What tells a feed's card from the others of its shelf, where an album and an artist may have one id. */
private val CardItem.rowKey: String get() = when (this) {
    is CardItem.OfAlbum -> "album ${album.rowKey}"
    is CardItem.OfPlaylist -> "playlist ${playlist.rowKey}"
    is CardItem.OfArtist -> "artist ${artist.rowKey}"
    is CardItem.OfMix, is CardItem.OfFolder -> error("a feed has none")
}

/** One card of a feed's shelf, [size] across or, with [fill], as wide as its place. */
@Composable
private fun FeedCard(card: CardItem, vm: dev.nori.music.app.vm.NoriViewModel, size: androidx.compose.ui.unit.Dp, modifier: Modifier = Modifier, fill: Boolean = false) {
    val nav = LocalNav.current
    when (card) {
        is CardItem.OfAlbum -> AlbumCard(card.album, vm.cover(card.album.coverArt, CoverSize.CARD), size, { nav.album(card.album.id, card.album) }, modifier, fill = fill)
        is CardItem.OfPlaylist -> {
            val p = card.playlist
            val menu = LocalCardMenu.current
            CoverCard(p.name, remember(p.songCount, p.comment) { playlistLine(p) }, vm.cover(p.coverArt, CoverSize.CARD), size, { nav.playlist(p.id, p) }, modifier, fill = fill, onLongClick = { menu(card) }, mark = p.source, opens = "playlist/${p.id}")
        }
        // Among prints its name has their one line, so a shelf keeps its height as it scrolls in.
        is CardItem.OfArtist ->
            if (fill) androidx.compose.foundation.layout.BoxWithConstraints(modifier) { ArtistPrint(card.artist, vm, maxWidth, nameLines = 1) }
            else ArtistPrint(card.artist, vm, size, modifier, nameLines = if (size == ARTIST_PRINT) 2 else 1)
        is CardItem.OfMix, is CardItem.OfFolder -> Unit
    }
}

/**
 * Playlists laid out as the albums are, so a shelf of them reads as the same kind of thing. [covers]: each
 * playlist's mosaic, in their order, drawn in place of its cover where there is one (the core's `LibraryShelf`).
 */
internal fun androidx.compose.foundation.lazy.LazyListScope.playlistShelf(
    title: String,
    playlists: List<dev.nori.music.ffi.model.Playlist>,
    vm: dev.nori.music.app.vm.NoriViewModel,
    route: String,
    key: String = route,
    first: Boolean = false,
    more: (() -> Unit)? = null,
    covers: List<List<String>> = emptyList(),
) {
    item(key = key, contentType = "shelf") {
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = more ?: { nav.homeRow(route, (vm as? HomeViewModel)?.filteredShelf(route)) }, first = first)
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(playlists.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                itemsIndexed(playlists, key = { _, p -> p.rowKey }, contentType = { _, _ -> "playlist" }) { i, p ->
                    val line = remember(p.songCount, p.comment) { playlistLine(p) }
                    val mosaic = mosaicUrls(covers.getOrNull(i), vm)
                    val cardMenu = LocalCardMenu.current
                    CoverCard(p.name, line, vm.cover(p.coverArt, CoverSize.CARD), PRINT, { nav.playlist(p.id, p) }, itemMotion(), onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }, mark = p.source, mosaic = mosaic, opens = "playlist/${p.id}")
                }
            }
        }
    }
}

/** A mosaic's covers ([ids], the core's) as addresses: the list rendition, as a mix's, so they are cache hits. */
@Composable
internal fun mosaicUrls(ids: List<String>?, vm: dev.nori.music.app.vm.NoriViewModel): List<String> =
    remember(ids) { ids.orEmpty().mapNotNull { vm.cover(it, CoverSize.ROW) } }

/**
 * A list's scroll state that stays at its start when items come in ahead of its [first] (an album just
 * played joins Recently played, artists join a search's songs): by key, the list would keep the old first
 * item in view. A list scrolled by hand keeps its place.
 */
@Composable
internal fun rememberShelfState(first: Any?): LazyListState {
    val state = rememberLazyListState()
    val shown = remember { arrayOf(first) }
    if (shown[0] != first) {
        if (state.firstVisibleItemIndex == 0 && state.firstVisibleItemScrollOffset == 0) state.requestScrollToItem(0)
        shown[0] = first
    }
    return state
}

/** A shelf of songs plays from where it is tapped, the rest of the shelf behind it, as a list would. */
private fun androidx.compose.foundation.lazy.LazyListScope.songShelf(
    title: String,
    songs: List<dev.nori.music.ffi.model.Song>,
    vm: HomeViewModel,
    actions: dev.nori.music.app.vm.ActionsViewModel,
    /** The shelf: the songs played from it are its queue. */
    from: dev.nori.music.ffi.model.PageOrigin,
    route: String,
    key: String = route,
    first: Boolean = false,
) {
    item(key = key, contentType = "shelf") {
        // A long press opens the song's menu, as it does on a row of a list.
        val menu = LocalSongMenu.current
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route, vm.filteredShelf(route)) }, first = first)
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(songs.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                itemsIndexed(songs, key = { _, s -> s.rowKey }, contentType = { _, _ -> "song" }) { i, s ->
                    CoverCard(s.title, s.artist, vm.cover(s.coverArt, CoverSize.CARD), PRINT, { actions.play(songs, i, from) }, itemMotion(), onLongClick = { menu(s) }, mark = s.source)
                }
            }
        }
    }
}

/** Songs as rows, three to a column, the columns scrolled sideways; the next one shows at the edge. */
internal fun androidx.compose.foundation.lazy.LazyListScope.songColumns(
    title: String,
    songs: List<dev.nori.music.ffi.model.Song>,
    vm: dev.nori.music.app.vm.NoriViewModel,
    actions: dev.nori.music.app.vm.ActionsViewModel,
    /** The shelf: the songs played from it are its queue. */
    from: dev.nori.music.ffi.model.PageOrigin,
    route: String,
    key: String = route,
    first: Boolean = false,
    more: (() -> Unit)? = null,
) {
    item(key = key, contentType = "song-columns") {
        val menu = LocalSongMenu.current
        val nav = LocalNav.current
        val width = (androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp.dp - Space.gutter * 2 - COLUMN_PEEK).coerceAtMost(COLUMN_MAX)
        Column(itemMotion()) {
            SectionTitle(title, onMore = more ?: { nav.homeRow(route, (vm as? HomeViewModel)?.filteredShelf(route)) }, first = first)
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(songs.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                itemsIndexed(songs.chunked(SONGS_PER_COLUMN), contentType = { _, _ -> "song-column" }) { c, column ->
                    Column(Modifier.width(width)) {
                        column.forEachIndexed { r, s ->
                            val i = c * SONGS_PER_COLUMN + r
                            // A long press opens the song's menu, as it does on a row of a list.
                            Row(
                                Modifier.fillMaxWidth().height(52.dp).combinedClickable(onClick = { actions.play(songs, i, from) }, onLongClick = { menu(s) }),
                                verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                            ) {
                                Cover(vm.cover(s.coverArt, CoverSize.CARD), 44.dp, radius = Radius.cover, mark = s.source)
                                Column(Modifier.weight(1f).padding(start = 12.dp)) {
                                    Text(say.title(s.title), maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium).atMost(1.25f))
                                    Text(s.artist, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp).atMost(1.25f), color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** Albums as two rows of small tiles to go back to: the cover on the tile's plate, its name and line beside it. */
private fun androidx.compose.foundation.lazy.LazyListScope.tileShelf(title: String, albums: List<Album>, vm: HomeViewModel, route: String, first: Boolean = false) {
    item(key = route, contentType = "tiles") {
        val nav = LocalNav.current
        val open = LocalCardMenu.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route, vm.filteredShelf(route)) }, first = first)
            androidx.compose.foundation.lazy.grid.LazyHorizontalGrid(
                androidx.compose.foundation.lazy.grid.GridCells.Fixed(2),
                Modifier.remoteRestores().bleedsToEdges().height(TILE * 2 + 8.dp),
                contentPadding = edgePadding(horizontal = Space.gutter),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(albums.size, contentType = { "album-tile" }) { index ->
                    HomeAlbumSlot(albums[index], vm, TILE - TILE_PAD * 2) { a, url, current ->
                        Row(
                            Modifier.width(220.dp).height(TILE).clip(TILE_SHAPE)
                                .background(MaterialTheme.colorScheme.surfaceContainer)
                                .border(hairlineBorder(), TILE_SHAPE)
                                .combinedClickable(enabled = current, onClick = { nav.album(a.id, a) }, onLongClick = { open(dev.nori.music.app.vm.CardItem.OfAlbum(a)) }),
                            verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                        ) {
                            // The tile's corners are its cover's and the inset round it.
                            Cover(url, TILE - TILE_PAD * 2, Modifier.padding(start = TILE_PAD).opensFrom(if (current) "album/${a.id}" else null, Radius.cover), radius = Radius.cover, mark = a.source)
                            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                                RemoteLine(a.name, a.isExternal && a.subtitle.isBlank(), color = androidx.compose.ui.graphics.Color.Unspecified, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 14.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium).atMost(1.3f))
                                RemoteLine(a.subtitle, a.isExternal, MaterialTheme.typography.bodySmall.copy(fontSize = 12.5.sp).atMost(1.3f))
                            }
                        }
                    }
                }
            }
        }
    }
}

private const val SONGS_PER_COLUMN = 3
/** How much of the next column of songs shows at the edge, and the widest a column grows. */
private val COLUMN_PEEK = 50.dp
private val COLUMN_MAX = 420.dp
private val TILE = 60.dp
private val TILE_PAD = 8.dp
private val TILE_SHAPE = androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover + TILE_PAD)

/** An album, playlist or song print on a shelf. */
internal val PRINT = 136.dp

/** A feed's playlist is not counted until opened: its own line (who is in it) instead. */
private fun playlistLine(p: dev.nori.music.ffi.model.Playlist) = p.songCount?.takeIf { it > 0u }?.let { say.songs(it.toInt()) } ?: p.comment.orEmpty()

/** Resume the queue another device left on the server. */
@Composable
private fun QueueOfferCard(offer: dev.nori.music.ffi.library.QueueOffer, actions: ActionsViewModel, onPlay: () -> Unit, onDismiss: () -> Unit) {
    val song = offer.songs.getOrNull(offer.index.toInt()) ?: return
    val url = actions.cover(song.coverArt, CoverSize.CARD)
    val scheme = MaterialTheme.colorScheme
    val ink = scheme.onSurface
    Box(
        Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter, top = 16.dp)
            .clip(TileShape).background(scheme.surfaceContainer)
            // On a TV the card's own tap would hide Resume and dismiss inside it from the remote; Resume does the same.
            .then(if (LocalTv.current) Modifier else Modifier.clickable(onClick = onPlay)),
    ) {
        val rtl = androidx.compose.ui.platform.LocalLayoutDirection.current == androidx.compose.ui.unit.LayoutDirection.Rtl
        val fade = remember(scheme.surfaceContainer, rtl) {
            val paper = scheme.surfaceContainer
            val clear = paper.copy(alpha = 0f)
            if (rtl) androidx.compose.ui.graphics.Brush.horizontalGradient(0f to paper, 0.45f to clear)
            else androidx.compose.ui.graphics.Brush.horizontalGradient(0.55f to clear, 1f to paper)
        }
        Box(Modifier.matchParentSize()) {
            Box(Modifier.width(CONTINUE_ART).fillMaxHeight()) {
                Cover(url, 0.dp, Modifier.matchParentSize(), radius = 0.dp, plate = false)
                Box(Modifier.matchParentSize().background(fade))
            }
        }
        Column(
            Modifier.fillMaxWidth().heightIn(min = CONTINUE_ART).padding(start = CONTINUE_ART + 6.dp, end = 10.dp, top = 6.dp),
            Arrangement.SpaceEvenly,
        ) {
            Text(
                say.continueLabel.uppercase(), Modifier.padding(end = 34.dp),
                style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp, letterSpacing = 0.7.sp).atMost(1.35f),
                color = ink.copy(alpha = 0.72f), maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
            Text(
                song.title,
                style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 19.sp, lineHeight = 23.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)).atMost(1.3f),
                color = ink, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
            Text(
                remember(song, offer, say) { say.offerPlace(song.artist, offer.index.toInt() + 1, offer.songs.size) },
                style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp).atMost(1.35f), color = ink.copy(alpha = 0.78f),
                maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
            Row(
                Modifier.height(34.dp).remoteRing(PillShape, ink).clip(PillShape).clickable(onClick = onPlay).padding(end = 10.dp),
                verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
            ) {
                Icon(Iconoir.PlaySolid, null, Modifier.size(16.dp), tint = ink)
                Text(say.resume, Modifier.padding(start = 5.dp), style = MaterialTheme.typography.labelLarge.copy(fontSize = 13.sp).atMost(1.35f), color = ink, maxLines = 1)
            }
        }
        Box(
            Modifier.align(androidx.compose.ui.Alignment.TopEnd).padding(if (LocalTv.current) 6.dp else 2.dp).size(36.dp).remoteRing(androidx.compose.foundation.shape.CircleShape, ink)
                .clip(androidx.compose.foundation.shape.CircleShape).clickable(onClick = onDismiss),
            androidx.compose.ui.Alignment.Center,
        ) {
            Icon(Iconoir.Xmark, say.close, Modifier.size(18.dp), tint = ink.copy(alpha = 0.6f))
        }
    }
}

private val CONTINUE_ART = 120.dp

/** The prints of a full view: [across], as many as fit on a wide screen, [onEnd] when the last row nears. */
@Composable
internal fun PrintGrid(onEnd: () -> Unit, across: Int = 2, content: androidx.compose.foundation.lazy.grid.LazyGridScope.() -> Unit) {
    val list = androidx.compose.foundation.lazy.grid.rememberLazyGridState()
    LaunchedEffect(list) {
        androidx.compose.runtime.snapshotFlow { list.layoutInfo.let { it.totalItemsCount - (it.visibleItemsInfo.lastOrNull()?.index ?: 0) <= 12 } }.collect { if (it) onEnd() }
    }
    androidx.compose.foundation.lazy.grid.LazyVerticalGrid(
        if (LocalWide.current) androidx.compose.foundation.lazy.grid.GridCells.Adaptive(GRID_MIN * 2 / across) else androidx.compose.foundation.lazy.grid.GridCells.Fixed(across),
        Modifier.remoteRestores().fadesUnderTitle(list),
        state = list,
        contentPadding = PaddingValues(start = Space.gutter, end = Space.gutter, top = Space.gutter, bottom = Space.gutter + LocalChromeInset.current),
        horizontalArrangement = Arrangement.spacedBy(GRID_GAP), verticalArrangement = Arrangement.spacedBy(GRID_GAP),
        content = content,
    )
}

/** A bigger view of one home row: its prints in a grid, paged as it scrolls; songs as rows. */
@Composable
fun HomeRowScreen(key: String, actions: ActionsViewModel, unknown: @Composable () -> Unit, vm: dev.nori.music.app.vm.HomeRowViewModel = viewModel()) {
    val nav = LocalNav.current
    val openedShelf = nav.filteredShelf
    // A mood's shelf is only there while the app is: brought back after Android ended it, there is none to show.
    if (!vm.opens(key, openedShelf)) return unknown()
    LaunchedEffect(key) { vm.open(key, openedShelf) }
    val entries by vm.entries.collectAsStateWithLifecycle()
    val feedTitle by vm.title.collectAsStateWithLifecycle()
    val title = remember(key, feedTitle, say) { HomeRow.entries.firstOrNull { it.name == key }?.let(say::homeRow) ?: feedTitle.orEmpty() }
    Column {
        LargeTitle(title)
        LoadBox(entries, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ALBUMS) }) { e ->
            when (e) {
                is dev.nori.music.app.vm.RowEntries.Albums -> PrintGrid(vm::loadMore) {
                    gridItems(e.albums, key = { it.rowKey }, contentType = { "album" }) { a ->
                        AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { nav.album(a.id, a) }, Modifier.fillMaxWidth(), fill = true)
                    }
                }
                is dev.nori.music.app.vm.RowEntries.Playlists -> PrintGrid(vm::loadMore) {
                    gridItems(e.playlists, key = { it.rowKey }, contentType = { "playlist" }) { p ->
                        val cardMenu = LocalCardMenu.current
                        CoverCard(p.name, remember(p.songCount, p.comment) { playlistLine(p) }, vm.cover(p.coverArt, CoverSize.CARD), PRINT, { nav.playlist(p.id, p) }, Modifier.fillMaxWidth(), fill = true, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }, mark = p.source, opens = "playlist/${p.id}")
                    }
                }
                is dev.nori.music.app.vm.RowEntries.Cards -> PrintGrid(vm::loadMore) {
                    gridItems(e.cards, key = { it.rowKey }, contentType = { it::class }) { FeedCard(it, vm, PRINT, Modifier.fillMaxWidth(), fill = true) }
                }
                // Three across, as Search shows its artists whole.
                is dev.nori.music.app.vm.RowEntries.Artists -> PrintGrid(vm::loadMore, across = 3) {
                    gridItems(e.artists, key = { it.rowKey }, contentType = { "artist" }) { a ->
                        androidx.compose.foundation.layout.BoxWithConstraints { ArtistPrint(a, vm, maxWidth) }
                    }
                }
                is dev.nori.music.app.vm.RowEntries.Songs -> {
                    val across = if (LocalWide.current) 4 else 2
                    val cardLines = remember(e.cards, across) { e.cards.chunked(across) }
                    val rows = rememberSongListState(actions)
                    val list = rememberLazyListState()
                    LaunchedEffect(list, e.songs.size) {
                        androidx.compose.runtime.snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= e.songs.size - 20 }.collect { if (it) vm.loadMore() }
                    }
                    val sealed = rememberSealed(e.songs, actions)
                    LazyColumn(Modifier.remoteRestores().fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                        songRows(sealed, actions, rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = e.origin)
                        // The rest of a feed's shelf under its songs, as its grid would lay it.
                        items(cardLines, key = { it.first().rowKey }, contentType = { "cards" }) { line ->
                            Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter, top = GRID_GAP), horizontalArrangement = Arrangement.spacedBy(GRID_GAP)) {
                                line.forEach { FeedCard(it, vm, PRINT, Modifier.weight(1f), fill = true) }
                                repeat(across - line.size) { Spacer(Modifier.weight(1f)) }
                            }
                        }
                    }
                }
            }
        }
    }
}
