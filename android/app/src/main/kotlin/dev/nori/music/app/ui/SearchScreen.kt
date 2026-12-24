package dev.nori.music.app.ui

import androidx.compose.runtime.setValue
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.SearchUi
import dev.nori.music.app.vm.SearchViewModel
import dev.nori.music.app.vm.results
import dev.nori.music.data.key
import dev.nori.music.ffi.library.Reading
import dev.nori.music.ffi.library.SearchShown
import dev.nori.music.ffi.library.SearchKind
import dev.nori.music.ffi.model.SearchResult
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.model.isProviderId

@Composable
fun SearchScreen(actions: ActionsViewModel, vm: SearchViewModel = viewModel()) {
    val ui by vm.ui.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val focus = androidx.compose.ui.platform.LocalFocusManager.current
    // Opening the page shows what an empty search offers; Search tapped again, or the field, brings the keyboard.
    val taps = searchFocusKey()
    val opened = remember { taps }
    Column {
        LargeTitle(say.search)
        SearchField(
            ui.query, vm::setQuery, say.searchHint,
            Modifier.padding(start = Space.gutter, end = Space.gutter, top = 8.dp), testTag = "search", autofocus = taps != opened,
            focusKey = taps, onSearch = { vm.remember() },
        )
        (ui.answer as? SearchShown.Failed)?.let { f ->
            val said = remember(f, say) { say.searchFallback(f.fallback.reason) }
            Text(said, Modifier.padding(horizontal = Space.gutter), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
        }

        if (ui.kinds.isNotEmpty()) {
            val result = ui.answer.results
            SectionStrip(
                listOf(say.searchAll) + ui.kinds.map(say::searchKind),
                ui.kind?.let { ui.kinds.indexOf(it) + 1 } ?: 0,
                Modifier.padding(top = 6.dp).testTag("search-kinds"),
                count = { index ->
                    when (ui.kinds.getOrNull(index - 1)) {
                        SearchKind.SONGS -> result?.songs?.size
                        SearchKind.ALBUMS -> result?.albums?.size
                        SearchKind.ARTISTS -> result?.artists?.size
                        SearchKind.PLAYLISTS -> result?.playlists?.size
                        null -> null
                    }
                },
                more = { index -> ui.kinds.getOrNull(index - 1)?.let { it in ui.moreToLoad || it == ui.loadingMore } == true },
            ) { vm.pick(ui.kinds.getOrNull(it - 1)) }
        }
        // Back from a kind picked comes back to All; from a search, to this page's start, not to the tab before it.
        androidx.activity.compose.BackHandler(ui.kind != null) { vm.pick(null) }
        androidx.activity.compose.BackHandler(ui.query.isNotEmpty() && ui.kind == null) { vm.setQuery(""); focus.clearFocus() }
        // A first answer on its way: its results' places, the answer fading in over them.
        val reading = ui.answer is SearchShown.Asking && ui.answer.results == null
        LoadBox(if (reading) dev.nori.music.app.vm.Load.Loading else dev.nori.music.app.vm.Load.Ready(ui), sketch = { PageSketch(Reading.SEARCH) }) { shown ->
        if (shown.answer.results == null) {
            // Before a search: the recent searches, then ways in that need no words, the library's biggest
            // genres and its decades.
            val browse by vm.browse.collectAsStateWithLifecycle()
            val scroll = rememberLazyListState()
            // The last shelf stops a gutter short of the chrome rather than against it.
            LazyColumn(Modifier.remoteRestores().pageToEdges().fadesUnderTitle(scroll), scroll, contentPadding = pagePadding(LocalChromeInset.current + Space.gutter)) {
                if (shown.history.isNotEmpty()) item(key = "recent") {
                    // Clear all is a word in the header's line, not a button as tall as a row.
                    SectionHeader(say.recentSearches, action = {
                        Text(say.clearAll, Modifier.clip(PillShape).clickable(onClick = vm::clearHistory).padding(horizontal = 12.dp, vertical = 4.dp), style = MaterialTheme.typography.labelLarge)
                    }, first = true)
                }
                itemsIndexed(shown.history, key = { _, q -> "q-$q" }) { i, q -> RecentSearch(q, i == 0, { vm.setQuery(q) }, { vm.forgetSearch(q) }, Modifier.animateItem(fadeInSpec = null, fadeOutSpec = null)) }
                if (browse.genres.isNotEmpty()) {
                    item(key = "genres") { SectionTitle(say.librarySection(dev.nori.music.ffi.settings.LibrarySection.GENRES), onMore = { nav.librarySection(dev.nori.music.ffi.settings.LibrarySection.GENRES) }, first = shown.history.isEmpty()) }
                    items(browse.genres.chunked(2), key = { "g-" + it.first().name }) { pair ->
                        Row(Modifier.padding(start = Space.gutter, end = Space.gutter, bottom = GRID_GAP), horizontalArrangement = Arrangement.spacedBy(GRID_GAP)) {
                            pair.forEach { g -> GenreCard(g.name, g.songCount, vm.cover(g.coverArt, CoverSize.ROW), { nav.genre(g.name) }, Modifier.weight(1f)) }
                            if (pair.size == 1) androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
                        }
                    }
                }
                if (browse.decades.isNotEmpty()) item(key = "decades") {
                    SectionTitle(say.decades, onMore = { nav.librarySection(dev.nori.music.ffi.settings.LibrarySection.DECADES) })
                    LazyRow(Modifier.remoteRestores().bleedsToEdges(), contentPadding = edgePadding(horizontal = Space.gutter)) {
                        itemsIndexed(browse.decades, key = { _, d -> d.start.toInt() }) { index, d ->
                            DecadeStop(
                                remember(d.start, say) { say.decade(d.start.toInt()) },
                                last = index == browse.decades.lastIndex,
                            ) { nav.decade(d.start.toInt()) }
                        }
                    }
                }
            }
            return@LoadBox
        }
        if (shown.answer is SearchShown.NothingFound) return@LoadBox EmptyNote(Note.NOTHING_FOUND)
        // A kind fades out with its own layout and answer.
        AnimatedContent(
            targetState = shown, contentKey = { it.kind }, label = "search kind",
            transitionSpec = { (AppMotion.appear() togetherWith AppMotion.vanish()).using(null) },
        ) { page -> SearchResults(page, vm, actions) }
        }
    }
}

@Composable
private fun SearchResults(page: SearchUi, vm: SearchViewModel, actions: ActionsViewModel) {
    val r = page.answer.results ?: return
    val layout = page.layout
    val picked = page.kind
    val opacity = animateFloatAsState(if (page.libraryOnly) 0.38f else 1f, AppMotion.fadeIn(), label = "cloud results")
    val cloud = remember(page.libraryOnly, opacity) { CloudResults(page.libraryOnly, opacity) }
    if (picked != null && picked != SearchKind.SONGS) return WholeKind(picked, r, vm, cloud, loadingMore = page.loadingMore == picked)
    val downloads by actions.downloads.collectAsState()
    val menu = LocalSongMenu.current
    val play = { song: Song ->
        // Queueing the other results would make the server download every provider song in them.
        vm.remember(); actions.play(listOf(song), from = dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SEARCH, page.query))
    }
    val (onRight, onLeft) = actions.swipes
    fun LazyListScope.searchSongs(songs: List<Song>) {
        items(songs, key = { "s-" + it.rowKey }, contentType = { "song" }) { s ->
            SongRow(
                s, vm.cover(s.coverArt, CoverSize.ROW), onClick = { play(s) }, onMenu = { menu(s) },
                modifier = itemMotion().then(cloud.style(s.isExternal)), enabled = cloud.enabled(s.isExternal),
                downloaded = s.key in downloads.doneIds,
                swipeRight = rowSwipe(onRight, s, actions), swipeLeft = rowSwipe(onLeft, s, actions),
            )
        }
    }
    val list = rememberLazyListState()
    val found = rememberSealed(r.songs, actions)
    // Only for a new search: a page come back to keeps its place.
    var shownFor by androidx.compose.runtime.saveable.rememberSaveable { androidx.compose.runtime.mutableStateOf(page.query) }
    LaunchedEffect(page.query) { if (page.query != shownFor) { shownFor = page.query; list.requestScrollToItem(0) } }
    if (picked == SearchKind.SONGS) NearEnd(list, vm::more)
    LazyColumn(Modifier.remoteRestores().pageToEdges().fadesUnderTitle(list), list, contentPadding = pagePadding(LocalChromeInset.current + Space.gutter)) {
        if (picked == SearchKind.SONGS) {
            searchSongs(found)
            if (page.answer is SearchShown.Asking) sketchItem(Reading.SEARCH)
            if (page.loadingMore == SearchKind.SONGS) sketchMoreRows(dev.nori.music.ffi.library.Art.SQUARE)
            return@LazyColumn
        }
        layout.top?.let { t ->
            item(key = "top") {
                Column(itemMotion()) {
                    SectionTitle(say.topResult, first = true)
                    TopResultCard(t, r, vm, actions, play, cloud)
                }
            }
        }
        layout.sections.forEachIndexed { index, section ->
            val kind = section.kind
            val more: (() -> Unit)? = if (section.more) ({ vm.pick(kind) }) else null
            item(key = kind.name) {
                Column(itemMotion()) {
                    SectionTitle(say.searchKind(kind), onMore = more, first = layout.top == null && index == 0)
                    when (kind) {
                        SearchKind.SONGS -> Unit
                        SearchKind.ALBUMS -> SearchShelf(section.items.map { r.albums[it.toInt()] }, { it.rowKey }) { a -> FoundAlbum(a, vm, cloud, itemMotion()) }
                        SearchKind.ARTISTS -> SearchShelf(section.items.map { r.artists[it.toInt()] }, { it.rowKey }) { a -> FoundArtist(a, vm, cloud, 96.dp, itemMotion()) }
                        SearchKind.PLAYLISTS -> SearchShelf(section.items.map { r.playlists[it.toInt()] }, { it.rowKey }) { p -> FoundPlaylist(p, vm, cloud, itemMotion()) }
                    }
                }
            }
            if (kind == SearchKind.SONGS) {
                searchSongs(section.items.map { found[it.toInt()] })
            }
        }
        if (page.answer is SearchShown.Asking) sketchItem(Reading.SEARCH)
    }
}

@Composable
private fun <T> SearchShelf(cards: List<T>, key: (T) -> String, card: @Composable androidx.compose.foundation.lazy.LazyItemScope.(T) -> Unit) {
    LazyRow(
        Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(cards.firstOrNull()?.let(key)),
        contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) { items(cards, key = key, itemContent = card) }
}

/** How close to its last item a picked kind asks the server for its next page: about a screen ahead. */
private const val NEAR_END = 12

/**
 * The last item shown while it is within [NEAR_END] items of the end, else null. Each item scrolled to near the
 * end calls again, so a page that added only a few rows, or failed, is asked for again as the list moves.
 */
private fun nearEnd(total: Int, last: Int?): Int? = (last ?: 0).takeIf { total - it <= NEAR_END }

/** [onEnd] as [list] scrolls within [NEAR_END] items of its end; the core asks only when there is more. */
@Composable
private fun NearEnd(list: androidx.compose.foundation.lazy.LazyListState, onEnd: () -> Unit) = LaunchedEffect(list) {
    snapshotFlow { list.layoutInfo.let { nearEnd(it.totalItemsCount, it.visibleItemsInfo.lastOrNull()?.index) } }.collect { if (it != null) onEnd() }
}

/** A kind picked whole, as a grid under the chips: artists three across, the rest two. */
@Composable
private fun WholeKind(kind: SearchKind, r: SearchResult, vm: SearchViewModel, cloud: CloudResults, loadingMore: Boolean) {
    val grid = androidx.compose.foundation.lazy.grid.rememberLazyGridState()
    LaunchedEffect(grid) { snapshotFlow { grid.layoutInfo.let { nearEnd(it.totalItemsCount, it.visibleItemsInfo.lastOrNull()?.index) } }.collect { if (it != null) vm.more() } }
    val artists = kind == SearchKind.ARTISTS
    androidx.compose.foundation.lazy.grid.LazyVerticalGrid(
        androidx.compose.foundation.lazy.grid.GridCells.Fixed(if (artists) 3 else 2), Modifier.remoteRestores().fadesUnderTitle(grid), grid,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(start = Space.gutter, end = Space.gutter, top = 12.dp, bottom = Space.gutter + LocalChromeInset.current),
        horizontalArrangement = Arrangement.spacedBy(GRID_GAP), verticalArrangement = Arrangement.spacedBy(GRID_GAP),
    ) {
        when (kind) {
            SearchKind.ARTISTS -> keyedItems(r.artists.size, key = { r.artists[it].rowKey }) { i ->
                androidx.compose.foundation.layout.BoxWithConstraints { FoundArtist(r.artists[i], vm, cloud, maxWidth) }
            }
            SearchKind.ALBUMS -> {
                keyedItems(r.albums.size, key = { r.albums[it].rowKey }) { i ->
                    FoundAlbum(r.albums[i], vm, cloud, Modifier.fillMaxWidth(), fill = true)
                }
                if (loadingMore) sketchMoreCards(dev.nori.music.ffi.library.Art.SQUARE, 4)
            }
            else -> keyedItems(r.playlists.size, key = { r.playlists[it].rowKey }) { i -> FoundPlaylist(r.playlists[i], vm, cloud, Modifier.fillMaxWidth(), fill = true) }
        }
    }
}

/**
 * The search's top result, as Home's Continue card: raised paper, the cover running into it, what it is in
 * small capitals, its name in Literata, its line and Play. A tap opens it (a song plays).
 */
@Composable
private fun TopResultCard(t: dev.nori.music.ffi.library.SearchItem, r: SearchResult, vm: SearchViewModel, actions: ActionsViewModel, play: (Song) -> Unit, cloud: CloudResults) {
    val nav = LocalNav.current
    val at = t.at.toInt()
    val menu = LocalCardMenu.current
    val hold: (() -> Unit)? = when (t.kind) {
        SearchKind.PLAYLISTS -> ({ menu(dev.nori.music.app.vm.CardItem.OfPlaylist(r.playlists[at])) })
        SearchKind.ALBUMS -> ({ menu(dev.nori.music.app.vm.CardItem.OfAlbum(r.albums[at])) })
        SearchKind.ARTISTS -> ({ menu(dev.nori.music.app.vm.CardItem.OfArtist(r.artists[at])) })
        SearchKind.SONGS -> null
    }
    data class Top(val name: String, val line: String, val cover: String?, val remote: Boolean, val open: () -> Unit, val playIt: () -> Unit)
    val top = when (t.kind) {
        SearchKind.SONGS -> r.songs[at].let { s -> Top(say.title(s.title), s.artist, s.coverArt, s.isExternal, { play(s) }, { play(s) }) }
        SearchKind.ALBUMS -> r.albums[at].let { a -> Top(a.name, a.subtitle, a.coverArt, a.isExternal, { vm.remember(); nav.album(a.id, a) }, { vm.remember(); actions.play(dev.nori.music.app.vm.CardItem.OfAlbum(a)) }) }
        SearchKind.ARTISTS -> r.artists[at].let { a ->
            Top(a.name, a.albumCount?.takeIf { it > 0u }?.let { say.albums(it.toInt()) }.orEmpty(), a.coverArt, a.isExternal, { vm.remember(); nav.artist(a.id, a) }, { vm.remember(); actions.play(dev.nori.music.app.vm.CardItem.OfArtist(a)) })
        }
        SearchKind.PLAYLISTS -> r.playlists[at].let { p ->
            Top(p.name, p.songCount?.takeIf { it > 0u }?.let { say.songs(it.toInt()) } ?: p.comment.orEmpty(), p.coverArt, remember(p.id) { isProviderId(p.id) }, { vm.remember(); nav.playlist(p.id, p) }, { vm.remember(); actions.play(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) })
        }
    }
    val scheme = MaterialTheme.colorScheme
    val enabled = cloud.enabled(top.remote)
    val page = scheme.surfaceContainerHigh
    val ink = scheme.onSurface
    val url = vm.cover(top.cover, CoverSize.CARD)
    Box(
        Modifier.fillMaxWidth().padding(horizontal = Space.gutter).height(TOP_HEIGHT).then(cloud.style(top.remote)).clip(TileShape).background(page)
            .secondaryClick(hold.takeIf { enabled }).combinedClickable(enabled = enabled, onClick = top.open, onLongClick = hold).testTag("search-top"),
    ) {
        Row {
            Box(Modifier.size(TOP_HEIGHT)) {
                Cover(url, TOP_HEIGHT, radius = 0.dp, plate = false)
                Box(Modifier.matchParentSize().background(androidx.compose.ui.graphics.Brush.horizontalGradient(0.55f to androidx.compose.ui.graphics.Color.Transparent, 1f to page)))
            }
            Column(Modifier.weight(1f).fillMaxHeight().padding(start = 6.dp, top = 16.dp, end = 16.dp, bottom = 14.dp), Arrangement.SpaceBetween) {
                Column {
                    Text(
                        remember(t.kind, say) { say.topKind(t.kind).uppercase() }, style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.5.sp, letterSpacing = 0.7.sp),
                        color = ink.copy(alpha = 0.65f),
                    )
                    RemoteLine(
                        top.name, top.remote && top.line.isBlank(), modifier = Modifier.padding(top = 6.dp),
                        style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 21.sp, lineHeight = 24.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)),
                        color = ink, maxLines = 2,
                    )
                    RemoteLine(top.line, top.remote, MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp), Modifier.padding(top = 2.dp), color = ink.copy(alpha = 0.7f))
                }
                Row(
                    Modifier.height(38.dp).clip(PillShape).background(ink).clickable(enabled = enabled, onClick = top.playIt).padding(horizontal = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    androidx.compose.material3.Icon(Iconoir.PlaySolid, null, Modifier.size(18.dp), tint = page)
                    Text(say.play, Modifier.padding(start = 6.dp), style = MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp), color = page)
                }
            }
        }
    }
}

private val TOP_HEIGHT = 178.dp

private val GRAY = androidx.compose.ui.graphics.ColorFilter.colorMatrix(androidx.compose.ui.graphics.ColorMatrix().apply { setToSaturation(0f) })

/** One fade for every cloud item. Actions follow the switch immediately. */
private class CloudResults(private val libraryOnly: Boolean, opacity: State<Float>) {
    private val shade = Modifier.graphicsLayer {
        alpha = opacity.value
        colorFilter = if (libraryOnly) GRAY else null
    }

    fun enabled(remote: Boolean) = !libraryOnly || !remote
    fun style(remote: Boolean) = if (remote) shade else Modifier
}

@Composable
private fun FoundAlbum(a: dev.nori.music.ffi.model.Album, vm: SearchViewModel, cloud: CloudResults, modifier: Modifier, fill: Boolean = false) {
    val nav = LocalNav.current
    AlbumCard(
        a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { vm.remember(); nav.album(a.id, a) },
        modifier.then(cloud.style(a.isExternal)), fill = fill, enabled = cloud.enabled(a.isExternal),
    )
}

/** An artist found: how many albums, and the cloud for a provider's, so two of one name are told apart. */
@Composable
private fun FoundArtist(a: dev.nori.music.ffi.model.Artist, vm: SearchViewModel, cloud: CloudResults, size: androidx.compose.ui.unit.Dp, modifier: Modifier = Modifier) {
    val nav = LocalNav.current
    val cardMenu = LocalCardMenu.current
    ArtistCard(
        a.name, remember(a.albumCount, say) { a.albumCount?.takeIf { it > 0u }?.let { say.albums(it.toInt()) }.orEmpty() }, vm.cover(a.coverArt, CoverSize.ROW), size,
        onClick = { vm.remember(); nav.artist(a.id, a) }, modifier = modifier.then(cloud.style(a.isExternal)), remote = a.isExternal, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(a)) },
        mark = a.source, enabled = cloud.enabled(a.isExternal),
    )
}

/** A playlist found. A provider's is not counted until opened: its own line (who made it) instead. */
@Composable
private fun FoundPlaylist(p: dev.nori.music.ffi.model.Playlist, vm: SearchViewModel, cloud: CloudResults, modifier: Modifier, fill: Boolean = false) {
    val nav = LocalNav.current
    val cardMenu = LocalCardMenu.current
    val line = remember(p.songCount, p.comment, say) { p.songCount?.takeIf { it > 0u }?.let { say.songs(it.toInt()) } ?: p.comment.orEmpty() }
    val remote = remember(p.id) { isProviderId(p.id) }
    CoverCard(
        p.name, line, vm.cover(p.coverArt, CoverSize.CARD), 120.dp, { vm.remember(); nav.playlist(p.id, p) },
        modifier.then(cloud.style(remote)), fill = fill, remote = remote, enabled = cloud.enabled(remote),
        onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }, mark = p.source,
    )
}

/**
 * The tile a genre (or a decade) is browsed from: its [name] in Literata on the surface, a cover of its songs
 * running into the paper at the end, or the [mosaic] of its albums' covers, drawn as a mix's.
 */
@Composable
internal fun GenreCard(name: String, songCount: UInt, cover: String?, onClick: () -> Unit, modifier: Modifier, mosaic: List<String> = emptyList()) {
    val scheme = MaterialTheme.colorScheme
    androidx.compose.material3.Surface(onClick, modifier.height(GENRE_TILE), shape = TileShape, color = scheme.surfaceContainer, contentColor = scheme.onSurface, border = hairlineBorder()) {
        androidx.compose.foundation.layout.Box {
            androidx.compose.foundation.layout.Box(
                Modifier.align(Alignment.CenterEnd).size(GENRE_TILE)
                    .graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
                    .drawWithContent { drawContent(); drawRect(COVER_FADE, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn) },
            ) { if (mosaic.isNotEmpty()) MixCovers(mosaic, GENRE_TILE) else Cover(cover, GENRE_TILE, radius = 0.dp) }
            Column(Modifier.align(Alignment.CenterStart).padding(start = 14.dp, end = GENRE_TILE / 2)) {
                Text(
                    name, style = titled(MaterialTheme.typography.titleMedium.copy(fontSize = 17.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)),
                    maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                )
                Text(remember(songCount, say) { say.songs(songCount.toInt()) }, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1)
            }
        }
    }
}

/** A decade stop on Search's horizontal timeline axis: Literata year above a hairline and crossing tick. */
@Composable
private fun DecadeStop(name: String, last: Boolean, onClick: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val pressed by press.collectIsPressedAsState()
    val axis = scheme.outlineVariant
    val tick = if (pressed) scheme.primary else scheme.onSurface.copy(alpha = 0.45f)
    Column(
        Modifier
            .remoteRing(CardShape)
            .focusShown(press, scheme.onSurface)
            .clickable(interactionSource = press, indication = null, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
            .drawWithContent {
                drawContent()
                val lineY = size.height - 6.dp.toPx()
                val hair = HAIRLINE.toPx()
                drawLine(axis, androidx.compose.ui.geometry.Offset(0f, lineY), androidx.compose.ui.geometry.Offset(size.width, lineY), hair)
                val tickW = if (pressed) 2.dp.toPx() else 1.dp.toPx()
                val halfTick = 3.5.dp.toPx()
                drawLine(tick, androidx.compose.ui.geometry.Offset(tickW / 2f, lineY - halfTick), androidx.compose.ui.geometry.Offset(tickW / 2f, lineY + halfTick), tickW)
            }
            .padding(top = 4.dp, end = if (last) 0.dp else 28.dp, bottom = 14.dp),
    ) {
        Text(
            name,
            style = titled(MaterialTheme.typography.titleMedium.copy(fontSize = 17.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)),
            color = if (pressed) scheme.primary else scheme.onSurface,
            maxLines = 1,
        )
    }
}

internal val GENRE_TILE = 72.dp
private val COVER_FADE = androidx.compose.ui.graphics.Brush.horizontalGradient(0f to androidx.compose.ui.graphics.Color.Transparent, 0.75f to androidx.compose.ui.graphics.Color.Black)

/** A recent search: tapped, it searches again; swiped either way, it is forgotten. */
/** [first]: right under its header, as a shelf's cards sit under theirs, without the room between rows above it. */
@Composable
private fun RecentSearch(query: String, first: Boolean, onClick: () -> Unit, onForget: () -> Unit, modifier: Modifier) {
    val forget = RowSwipe(Iconoir.Xmark, say.remove, onForget)
    val swipe = remember { SwipeState() }
    Box(modifier.fillMaxWidth()) {
        SwipeBackdrop(swipe, forget, forget, Modifier.matchParentSize())
        Row(
            Modifier.fillMaxWidth().swipeable(swipe, forget, forget, MaterialTheme.colorScheme.background, gone = true)
                .clickable(onClick = onClick).padding(start = Space.gutter, end = Space.gutter, top = if (first) 0.dp else 9.dp, bottom = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            androidx.compose.material3.Icon(Iconoir.ClockRotateRight, null, Modifier.padding(end = 14.dp).size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(query, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
        }
    }
}
