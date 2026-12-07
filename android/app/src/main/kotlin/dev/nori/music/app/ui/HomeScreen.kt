package dev.nori.music.app.ui

import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.ui.zIndex
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.pulltorefresh.PullToRefreshState
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.material3.Icon
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import kotlinx.coroutines.launch
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.lazy.grid.items as gridItems
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.HomeViewModel
import dev.nori.music.app.vm.SECTION_KEY
import dev.nori.music.ffi.settings.HomeKind
import dev.nori.music.ffi.settings.HomeLayout
import dev.nori.music.ffi.model.Album

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(actions: ActionsViewModel, settings: dev.nori.music.app.vm.SettingsViewModel, vm: HomeViewModel = viewModel()) {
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
    val nav = LocalNav.current
    // "For you" is the profile's where it has one (`ProfileRules.mixes`).
    val mixes = LocalRules.current.mixes
    // The section whose title was held, for its menu.
    var menu by remember { mutableStateOf<dev.nori.music.app.vm.Shelf?>(null) }
    val noLibrary = LocalRules.current.sections.isEmpty()
    val offer by vm.offer.collectAsStateWithLifecycle()
    // The last offer shown, drawn while its card leaves after the offer itself is gone.
    val shownOffer = remember { arrayOfNulls<dev.nori.music.ffi.library.QueueOffer>(1) }
    // Each time the page comes into sight: back from another app, or the phone unlocked.
    androidx.lifecycle.compose.LifecycleStartEffect(Unit) { vm.lookForOffer(); onStopOrDispose {} }
    // The sheet arranging the sections, opened from the top bar.
    var editing by remember { mutableStateOf(false) }
    val titleEnd: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {
        GlyphButton(Iconoir.EditPencil, say.editHome, quiet = true) { editing = true }
        ProfileButton(settings) { nav.settingsGroup("servers") }
    }
    val sketch: @Composable () -> Unit = {
        PageSketch(dev.nori.music.ffi.library.Reading.HOME, Modifier.pageToEdges().underStatusBar(), pagePadding(0.dp, LocalStatusRoom.current)) {
            LargeTitle(say.listenNow, trailing = titleEnd)
        }
    }
    LoadBox(load, sketch = sketch) { ui ->
        val refreshing by vm.refreshing.collectAsStateWithLifecycle()
        val pull = rememberPullToRefreshState()
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = vm::refresh,
            state = pull,
            indicator = { RefreshMark(pull, refreshing) },
        ) {
        // The page follows the pull down, and stays down while the refresh runs, so the ring has a gap of its
        // own above the title rather than landing on whatever comes first.
        LazyColumn(Modifier.pageToEdges().underStatusBar().graphicsLayer { translationY = pullGap(pull).toPx() }, contentPadding = pagePadding(LocalChromeInset.current, top = LocalStatusRoom.current)) {
            // The title and the profile in use, as Apple's has the account: shuffling the library lives in
            // Library, and which rows this page has in Settings, Appearance.
            item(key = "title") { LargeTitle(say.listenNow, trailing = titleEnd) }
            // The card stays in the list while it goes: taken or turned down, it fades and settles back as its
            // room folds away and the page below rises into it. Arriving, it is simply there. Taken, the queue
            // starts once the card has gone: starting playback holds the main thread for a few frames, which
            // would cut the card's leaving short.
            if (offer != null) shownOffer[0] = offer
            shownOffer[0]?.let { o ->
                item(key = "offer") {
                    var taking by remember(o) { mutableStateOf(false) }
                    val shown = remember { androidx.compose.animation.core.MutableTransitionState(true) }
                    shown.targetState = offer != null && !taking
                    if (taking && shown.isIdle && !shown.currentState) LaunchedEffect(o) { vm.takeOffer() }
                    androidx.compose.animation.AnimatedVisibility(
                        shown,
                        enter = androidx.compose.animation.EnterTransition.None,
                        exit = AppMotion.shrink() + androidx.compose.animation.scaleOut(AppMotion.move(), targetScale = 0.94f),
                    ) {
                        // Flicked away to either side, it is turned down, as its cross does: the room it leaves folds away after.
                        androidx.compose.runtime.key(o) {
                            val swipe = androidx.compose.material3.rememberSwipeToDismissBoxState(
                                confirmValueChange = { it != androidx.compose.material3.SwipeToDismissBoxValue.Settled && run { vm.dismissOffer(); true } },
                            )
                            androidx.compose.material3.SwipeToDismissBox(swipe, backgroundContent = {}) {
                                QueueOfferCard(o, actions, { taking = true }, vm::dismissOffer)
                            }
                        }
                    }
                }
            }
            // A profile with no library and nothing in its feed (a provider's, offline) is found through search.
            if (noLibrary && ui.feed.isEmpty()) item(key = "search") {
                Text(say.searchIsTheWayIn, Modifier.padding(horizontal = Space.gutter, vertical = 12.dp), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // A source's own shelves (`ProfileRules.feed`), titled as it titles them; each kind drawn as the
            // library's shelves of that kind are.
            // Kept apart by title, not place, so a newer feed moves each shelf to its own place.
            // The library's rows and the sources' own shelves in the order the core weaves them.
            val titled = mutableMapOf<String, Int>()
            // A first start: the shelves' places until the first of them is answered.
            if (ui.reading) sketchItem(dev.nori.music.ffi.library.Reading.HOME)
            ui.places.forEach { place ->
                when (place) {
                    is dev.nori.music.ffi.HomePlace.Feed -> {
                        val i = place.at.toInt()
                        val f = ui.feed.getOrNull(i) ?: return@forEach
                        val route = "feed-$i"
                        val key = "feed:${f.title}#${titled.merge(f.title, 1, Int::plus)}"
                        // Its songs as rows, the rest under them as cards.
                        if (f.songs.isNotEmpty()) songColumns(f.title, f.songs, vm, actions, dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SHELF, f.title), "$route-songs", key = "$key-songs")
                        if (f.albums.isNotEmpty()) shelf(f.title, f.albums, vm, "$route-albums", key = "$key-albums")
                        if (f.playlists.isNotEmpty()) playlistShelf(f.title, f.playlists, vm, "$route-playlists", key = "$key-playlists")
                    }
                    is dev.nori.music.ffi.HomePlace.Row -> {
                        val home = ui.rows.getOrNull(place.at.toInt()) ?: return@forEach
                        val held = { menu = home }
                        // "For you" is a section like the others: the favorites tile and the mixes, where the profile has them.
                        if (home.section.kind == HomeKind.ForYou) {
                            if (mixes) forYou(held)
                            return@forEach
                        }
                        if (home.isEmpty) return@forEach
                        // The section's own place on the page is its route: sections are told apart by their place among those shown.
                        val route = "$SECTION_KEY${place.at}"
                        val layout = home.section.layout
                        // Songs as rows in columns and the rest as two rows of tiles, where the section's layout says so.
                        when (home) {
                            is dev.nori.music.app.vm.Shelf.Albums ->
                                if (layout == HomeLayout.GRID) tileShelf(say.homeKind(home.section.kind), home.albums.map { albumTile(it, vm) }, route, held)
                                else shelf(say.homeKind(home.section.kind), home.albums, vm, route, held)
                            is dev.nori.music.app.vm.Shelf.Playlists ->
                                if (layout == HomeLayout.GRID) tileShelf(say.homeKind(home.section.kind), home.playlists.map { playlistTile(it, vm) }, route, held)
                                else playlistShelf(say.homeKind(home.section.kind), home.playlists, vm, route, held)
                            is dev.nori.music.app.vm.Shelf.Songs -> {
                                val title = say.homeKind(home.section.kind, home.playlist?.name)
                                when (layout) {
                                    HomeLayout.ROWS -> songColumns(title, home.songs, vm, actions, home.origin, route, held)
                                    HomeLayout.GRID -> tileShelf(title, home.songs.mapIndexed { i, s -> songTile(s, i, home.songs, vm, actions, home.origin) }, route, held)
                                    HomeLayout.SHELF -> songShelf(title, home.songs, vm, actions, home.origin, route, held)
                                }
                            }
                        }
                    }
                }
            }
        }
        }
        val held = menu
        val kinds = ui.rows.map { it.section.kind }
        val at = kinds.indexOf(held?.section?.kind)
        SectionMenu(
            held?.section, held?.let { say.homeKind(it.section.kind, (it as? dev.nori.music.app.vm.Shelf.Songs)?.playlist?.name) }.orEmpty(),
            first = at <= 0, last = at < 0 || at == kinds.lastIndex, settings = settings,
            onMove = { up -> kinds.getOrNull(if (up) at - 1 else at + 1)?.let { over -> settings.editHome(dev.nori.music.ffi.settings.HomeEdit.Place(kinds[at], over)) } },
        ) { menu = null }
    }
    HomeSectionsSheet(settings, editing) { editing = false }
}

/** The favorites' tile and the mixes: Home's "For you" section. */
private fun androidx.compose.foundation.lazy.LazyListScope.forYou(menu: () -> Unit) {
    item(key = "mixes") {
        val nav = LocalNav.current
        Column(itemMotion()) { SectionTitle(say.forYou, onMore = { nav.homeRow(MIXES_ROW) }, onLongClick = menu); MixTiles() }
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

private fun androidx.compose.foundation.lazy.LazyListScope.shelf(
    title: String,
    albums: List<Album>,
    vm: HomeViewModel,
    route: String,
    menu: (() -> Unit)? = null,
    key: String = route,
) {
    item(key = key, contentType = "shelf") {
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route) }, onLongClick = menu)
            LazyRow(Modifier.bleedsToEdges(), rememberShelfState(albums.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(LocalSizing.current.gap)) {
                items(albums, key = { it.rowKey }, contentType = { "album" }) { a -> AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { nav.album(a.id, a) }, itemMotion()) }
            }
        }
    }
}

/** Playlists laid out as the albums are, so a shelf of them reads as the same kind of thing. */
private fun androidx.compose.foundation.lazy.LazyListScope.playlistShelf(
    title: String,
    playlists: List<dev.nori.music.ffi.model.Playlist>,
    vm: HomeViewModel,
    route: String,
    menu: (() -> Unit)? = null,
    key: String = route,
) {
    item(key = key, contentType = "shelf") {
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route) }, onLongClick = menu)
            LazyRow(Modifier.bleedsToEdges(), rememberShelfState(playlists.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(LocalSizing.current.gap)) {
                items(playlists, key = { it.rowKey }, contentType = { "playlist" }) { p ->
                    val line = remember(p.songCount, p.comment) { playlistLine(p) }
                    val cardMenu = LocalCardMenu.current
                    CoverCard(p.name, line, vm.cover(p.coverArt, CoverSize.CARD), PRINT, { nav.playlist(p.id, p) }, itemMotion(), onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }, mark = p.source)
                }
            }
        }
    }
}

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
    menu: (() -> Unit)? = null,
    key: String = route,
) {
    item(key = key, contentType = "shelf") {
        // A long press opens the song's menu, as it does on a row of a list.
        val songMenu = LocalSongMenu.current
        val nav = LocalNav.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route) }, onLongClick = menu)
            LazyRow(Modifier.bleedsToEdges(), rememberShelfState(songs.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(LocalSizing.current.gap)) {
                itemsIndexed(songs, key = { _, s -> s.rowKey }, contentType = { _, _ -> "song" }) { i, s ->
                    CoverCard(s.title, s.artist, vm.cover(s.coverArt, CoverSize.CARD), PRINT, { actions.play(songs, i, from) }, itemMotion(), onLongClick = { songMenu(s) }, mark = s.source)
                }
            }
        }
    }
}

/** Songs as rows, four to a column, the columns scrolled sideways; the next one shows at the edge. */
private fun androidx.compose.foundation.lazy.LazyListScope.songColumns(
    title: String,
    songs: List<dev.nori.music.ffi.model.Song>,
    vm: HomeViewModel,
    actions: dev.nori.music.app.vm.ActionsViewModel,
    /** The shelf: the songs played from it are its queue. */
    from: dev.nori.music.ffi.model.PageOrigin,
    route: String,
    menu: (() -> Unit)? = null,
    key: String = route,
) {
    item(key = key, contentType = "song-columns") {
        val songMenu = LocalSongMenu.current
        val nav = LocalNav.current
        val sizing = LocalSizing.current
        val width = (androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp.dp - Space.gutter * 2 - COLUMN_PEEK).coerceAtMost(COLUMN_MAX)
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route) }, onLongClick = menu)
            LazyRow(Modifier.bleedsToEdges(), rememberShelfState(songs.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(sizing.gap + 4.dp)) {
                itemsIndexed(songs.chunked(SONGS_PER_COLUMN), contentType = { _, _ -> "song-column" }) { c, column ->
                    Column(Modifier.width(width)) {
                        column.forEachIndexed { r, s ->
                            val i = c * SONGS_PER_COLUMN + r
                            // A long press opens the song's menu, as it does on a row of a list.
                            Row(
                                Modifier.fillMaxWidth().height(sizing.row(56.dp)).combinedClickable(onClick = { actions.play(songs, i, from) }, onLongClick = { songMenu(s) }),
                                verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                            ) {
                                Cover(vm.cover(s.coverArt, CoverSize.CARD), 44.dp, radius = 4.dp, mark = s.source)
                                Column(Modifier.weight(1f).padding(start = 12.dp)) {
                                    Text(say.title(s.title), maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium))
                                    Text(s.artist, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp), color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** What a section laid out as a grid draws for one item: a tile of two rows, the cover on the tile's plate, its name and line beside it. */
private class Tile(val key: Any, val content: @Composable () -> Unit)

@Composable
private fun TileCard(cover: String?, name: String, mark: String?, onClick: () -> Unit, onLongClick: () -> Unit, line: @Composable () -> Unit) {
    val sizing = LocalSizing.current
    val height = sizing.row(TILE)
    Row(
        Modifier.width(220.dp).height(height).clip(TILE_SHAPE).background(MaterialTheme.colorScheme.surfaceContainer).combinedClickable(onClick = onClick, onLongClick = onLongClick),
        verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
    ) {
        // The tile's corners are its cover's and the inset round it.
        Cover(cover, height - 12.dp, Modifier.padding(start = 6.dp), radius = 4.dp, mark = mark)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(name, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 14.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium))
            line()
        }
    }
}

private fun albumTile(a: Album, vm: HomeViewModel) = Tile(a.rowKey) {
    val nav = LocalNav.current
    val open = LocalCardMenu.current
    TileCard(vm.cover(a.coverArt, CoverSize.CARD), a.name, a.source, { nav.album(a.id, a) }, { open(dev.nori.music.app.vm.CardItem.OfAlbum(a)) }) {
        RemoteLine(a.subtitle, a.isExternal, MaterialTheme.typography.bodySmall.copy(fontSize = 12.5.sp))
    }
}

private fun playlistTile(p: dev.nori.music.ffi.model.Playlist, vm: HomeViewModel) = Tile(p.rowKey) {
    val nav = LocalNav.current
    val open = LocalCardMenu.current
    TileCard(vm.cover(p.coverArt, CoverSize.CARD), p.name, p.source, { nav.playlist(p.id, p) }, { open(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }) {
        Text(remember(p.songCount, p.comment) { playlistLine(p) }, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.5.sp), color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

private fun songTile(
    s: dev.nori.music.ffi.model.Song, at: Int, songs: List<dev.nori.music.ffi.model.Song>, vm: HomeViewModel,
    actions: dev.nori.music.app.vm.ActionsViewModel, from: dev.nori.music.ffi.model.PageOrigin,
) = Tile(s.rowKey) {
    val menu = LocalSongMenu.current
    TileCard(vm.cover(s.coverArt, CoverSize.CARD), say.title(s.title), s.source, { actions.play(songs, at, from) }, { menu(s) }) {
        Text(s.artist, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.5.sp), color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** A section as a grid: two rows of tiles, scrolled sideways. */
private fun androidx.compose.foundation.lazy.LazyListScope.tileShelf(title: String, tiles: List<Tile>, route: String, menu: () -> Unit) {
    item(key = route, contentType = "tiles") {
        val nav = LocalNav.current
        val sizing = LocalSizing.current
        Column(itemMotion()) {
            SectionTitle(title, onMore = { nav.homeRow(route) }, onLongClick = menu)
            androidx.compose.foundation.lazy.grid.LazyHorizontalGrid(
                androidx.compose.foundation.lazy.grid.GridCells.Fixed(2),
                Modifier.bleedsToEdges().height(sizing.row(TILE) * 2 + sizing.gap - 4.dp),
                contentPadding = edgePadding(horizontal = Space.gutter),
                horizontalArrangement = Arrangement.spacedBy(sizing.gap - 4.dp),
                verticalArrangement = Arrangement.spacedBy(sizing.gap - 4.dp),
            ) {
                gridItems(tiles, key = { it.key }, contentType = { "tile" }) { it.content() }
            }
        }
    }
}

private const val SONGS_PER_COLUMN = 4
/** How much of the next column of songs shows at the edge, and the widest a column grows. */
private val COLUMN_PEEK = 24.dp
private val COLUMN_MAX = 420.dp
private val TILE = 64.dp
private val TILE_SHAPE = androidx.compose.foundation.shape.RoundedCornerShape(10.dp)

/** An album, playlist or song print on a shelf. */
internal val PRINT = 128.dp

/** The home row key of the mix cards (the library sections' are [SECTION_KEY] and their place). */
internal const val MIXES_ROW = "mixes"

/** A feed's playlist is not counted until opened: its own line (who is in it) instead. */
private fun playlistLine(p: dev.nori.music.ffi.model.Playlist) = if (p.songCount > 0u) say.songs(p.songCount.toInt()) else p.comment.orEmpty()

/**
 * The queue another device or app left on the server, offered at the top of Home the way Spotify offers
 * to carry on here: a card on the paper dyed with the song's cover, the song, where it stands, Resume and
 * dismiss.
 */
@Composable
private fun QueueOfferCard(offer: dev.nori.music.ffi.library.QueueOffer, actions: ActionsViewModel, onPlay: () -> Unit, onDismiss: () -> Unit) {
    val song = offer.songs.getOrNull(offer.index.toInt()) ?: return
    val url = actions.cover(song.coverArt, CoverSize.CARD)
    val papers = LocalPapers.current
    val look = rememberCoverPalette(url)?.look
    val scheme = MaterialTheme.colorScheme
    val page = look?.let { androidx.compose.ui.graphics.Color(it[dev.nori.music.look.CoverLook.BACKGROUND]) } ?: scheme.surfaceContainerHigh
    val ink = look?.let { androidx.compose.ui.graphics.Color(it[dev.nori.music.look.CoverLook.ON]) } ?: scheme.onSurface
    Box(
        Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter, top = 16.dp).height(CONTINUE_HEIGHT)
            .clip(TileShape).background(page).clickable(onClick = onPlay),
    ) {
        Row {
            Box(Modifier.size(CONTINUE_HEIGHT)) {
                Cover(url, CONTINUE_HEIGHT, radius = 0.dp, plate = false)
                Box(Modifier.matchParentSize().background(androidx.compose.ui.graphics.Brush.horizontalGradient(0.55f to androidx.compose.ui.graphics.Color.Transparent, 1f to page)))
            }
            Column(Modifier.weight(1f).fillMaxHeight().padding(start = 6.dp, top = 16.dp, end = 16.dp, bottom = 14.dp), Arrangement.SpaceBetween) {
                Column {
                    Text(
                        remember { say.continueLabel.uppercase() }, style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.5.sp, letterSpacing = 0.7.sp),
                        color = ink.copy(alpha = 0.65f),
                    )
                    Text(
                        song.title, Modifier.padding(top = 6.dp),
                        style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 21.sp, lineHeight = 24.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)),
                        color = ink, maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                    )
                    Text(
                        remember(song, offer) { say.offerPlace(song.artist, offer.index.toInt() + 1, offer.songs.size) }, Modifier.padding(top = 2.dp),
                        style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp), color = ink.copy(alpha = 0.7f),
                        maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                    )
                }
                Row(
                    Modifier.height(38.dp).clip(PillShape).background(ink).clickable(onClick = onPlay).padding(horizontal = 14.dp),
                    verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                ) {
                    Icon(Iconoir.PlaySolid, null, Modifier.size(18.dp), tint = page)
                    Text(say.resume, Modifier.padding(start = 6.dp), style = MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp), color = page)
                }
            }
        }
        Box(Modifier.align(androidx.compose.ui.Alignment.TopEnd).size(40.dp).clickable(onClick = onDismiss), androidx.compose.ui.Alignment.Center) {
            Icon(Iconoir.Xmark, say.close, Modifier.size(18.dp), tint = ink.copy(alpha = 0.6f))
        }
    }
}

private val CONTINUE_HEIGHT = 178.dp

/** A bigger view of one home row: its prints in a grid, paged as it scrolls; songs as rows. */
@Composable
fun HomeRowScreen(key: String, actions: ActionsViewModel) {
    if (key == MIXES_ROW) MixesFull() else RowFull(key, actions)
}

/** The prints of a full view: two across, as many as fit on a wide screen, [onEnd] when the last row nears. */
@Composable
internal fun PrintGrid(onEnd: () -> Unit, content: androidx.compose.foundation.lazy.grid.LazyGridScope.() -> Unit) {
    val list = androidx.compose.foundation.lazy.grid.rememberLazyGridState()
    LaunchedEffect(list) {
        androidx.compose.runtime.snapshotFlow { list.layoutInfo.let { it.totalItemsCount - (it.visibleItemsInfo.lastOrNull()?.index ?: 0) <= 12 } }.collect { if (it) onEnd() }
    }
    val sizing = LocalSizing.current
    androidx.compose.foundation.lazy.grid.LazyVerticalGrid(
        sizing.columns(LocalWide.current),
        Modifier.fadesUnderTitle(list),
        state = list,
        contentPadding = PaddingValues(start = Space.gutter, end = Space.gutter, top = Space.gutter, bottom = Space.gutter + LocalChromeInset.current),
        horizontalArrangement = Arrangement.spacedBy(sizing.gap), verticalArrangement = Arrangement.spacedBy(sizing.gap),
        content = content,
    )
}

@Composable
private fun MixesFull(vm: dev.nori.music.app.vm.MixesViewModel = viewModel()) {
    val cards by vm.cards.collectAsStateWithLifecycle()
    val papers = LocalPapers.current
    val nav = LocalNav.current
    Column {
        LargeTitle(say.forYou)
        PrintGrid(onEnd = {}) {
            gridItems(cards, key = { it.id }, contentType = { "mix" }) { c ->
                MixCardView(c, papers, Modifier.fillMaxWidth(), fill = true) { nav.mix(c.id) }
            }
        }
    }
}

@Composable
private fun RowFull(key: String, actions: ActionsViewModel, vm: dev.nori.music.app.vm.HomeRowViewModel = viewModel()) {
    LaunchedEffect(key) { vm.open(key) }
    val entries by vm.entries.collectAsStateWithLifecycle()
    val feedTitle by vm.title.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val section by vm.section.collectAsStateWithLifecycle()
    val title = remember(section, feedTitle) { section?.let { say.homeKind(it.kind, feedTitle) } ?: feedTitle.orEmpty() }
    Column {
        LargeTitle(title)
        when (val e = entries) {
            null -> {}
            is dev.nori.music.app.vm.RowEntries.Albums -> PrintGrid(vm::loadMore) {
                gridItems(e.albums, key = { it.rowKey }, contentType = { "album" }) { a ->
                    AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { nav.album(a.id, a) }, Modifier.fillMaxWidth(), fill = true)
                }
            }
            is dev.nori.music.app.vm.RowEntries.Playlists -> PrintGrid(vm::loadMore) {
                gridItems(e.playlists, key = { it.rowKey }, contentType = { "playlist" }) { p ->
                    val cardMenu = LocalCardMenu.current
                    CoverCard(p.name, remember(p.songCount, p.comment) { playlistLine(p) }, vm.cover(p.coverArt, CoverSize.CARD), PRINT, { nav.playlist(p.id, p) }, Modifier.fillMaxWidth(), fill = true, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }, mark = p.source)
                }
            }
            is dev.nori.music.app.vm.RowEntries.Songs -> {
                val rows = rememberSongListState(actions)
                val list = rememberLazyListState()
                LaunchedEffect(list, e.songs.size) {
                    androidx.compose.runtime.snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= e.songs.size - 20 }.collect { if (it) vm.loadMore() }
                }
                val sealed = rememberSealed(e.songs, actions)
                LazyColumn(Modifier.fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                    songRows(sealed, actions, rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = e.origin, table = true)
                }
            }
        }
    }
}
