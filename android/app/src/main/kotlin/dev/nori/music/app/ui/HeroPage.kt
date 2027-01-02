package dev.nori.music.app.ui

import androidx.compose.ui.focus.focusRequester
import dev.nori.music.look.CoverLook
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.ui.layout.layout
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.size
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.graphicsLayer
import kotlin.math.roundToInt
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.SettingsViewModel
import androidx.compose.foundation.layout.windowInsetsPadding

/**
 * An album, artist or playlist page, built the way Apple Music builds one: the artwork runs edge to
 * edge under the status bar and dissolves into the page, the page wears the colour the artwork ends
 * on, and the title, the artist and the two big buttons sit centred underneath it.
 *
 * The dissolve is the point. The artwork fades into the page as the player's sleeve does
 * ([SoftSleeve]): its last stretch blurs and eases out, so there is no line where the picture stops - it
 * simply runs out of picture. Nothing animates, so an open page costs nothing between frames. Scrolling
 * moves the picture in the draw phase only, so it never recomposes, and the fade scrolls with the title.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun HeroPage(
    coverUrl: String?,
    title: String,
    /** The same cover at the sizes lists ask for: drawn at once while [coverUrl] loads. */
    coverStandIns: List<String?> = emptyList(),
    /** What stands in for a cover it does not have ([Cover]). */
    glyph: androidx.compose.ui.graphics.vector.ImageVector = Iconoir.MusicNote,
    /**
     * The record the page is of (its id), for a page that opens on what a row knew and is then answered:
     * its colors are measured once from the first cover it has. The answer may name that cover by
     * another address (a larger rendition), and measured again the page would change color while read.
     */
    item: String? = null,
    /** The artist line under the title, in ink; tapping it opens [onSubtitle]. */
    subtitle: String? = null,
    /** A playlist can gain a description after its title and controls are already visible. */
    playlistHeader: Boolean = false,
    /** The title's size: Literata 27 for a record, larger for an artist. */
    titleSize: TextUnit = 27.sp,
    /** Keep square artist photos in frame without zooming to fill the extra space behind the title. */
    artistPhoto: Boolean = false,
    onSubtitle: (() -> Unit)? = null,
    onPlay: (() -> Unit)? = null,
    onShuffle: (() -> Unit)? = null,
    /**
     * Keep the Shuffle + Play row even while [onPlay] / [onShuffle] are still null (hinted album /
     * artist / playlist pages waiting on the server). Without this the row jumps from heart-only to
     * transport when the detail lands - a one-frame pop.
     */
    awaitingPlay: Boolean = false,
    /** Read and found to hold no songs: Shuffle and Play keep their row, dimmed. */
    empty: Boolean = false,
    /**
     * This page's own queue (`pages::PageQueue`): the origin a queue started from the page carries. The
     * two big buttons answer for that queue rather than for the player in general
     * (`pages::hero_buttons`), and only for it: another page's queue playing a song this page also has
     * leaves them Play and Shuffle. Null: the page has no queue of its own.
     */
    queue: dev.nori.music.ffi.library.PageQueue? = null,
    /** The seal, bare, after the Play pill. */
    actions: @Composable RowScope.() -> Unit = {},
    /** The label beside the list actions, with shorter alternatives on an album. */
    headLabel: String = "",
    albumCaptions: AlbumCaptions? = null,
    /** Bare glyphs at the right of the list head: download, add to queue, or a mix's refresh (`PageActionGlyphs`). */
    headActions: (@Composable RowScope.() -> Unit)? = null,
    /**
     * Artwork of the page's own making, for a page with no cover to bleed (a mix): drawn as a tile in the
     * middle, below the status bar, the way Apple shows a made-for-you mix. Used only when [coverUrl] is null.
     */
    art: (@Composable () -> Unit)? = null,
    /**
     * A page made of several records (a mix): up to four covers standing in for the one cover, drawn as a
     * 2x2 mosaic where a cover would be - full width, dissolving into the page upright, the soft band on its
     * side - and the page's colours taken from the first. Used only when [coverUrl] is null.
     */
    mosaic: List<String> = emptyList(),
    /** A long press on the picture or the title: the menu of what the page is of, as its card's. */
    onLongPress: (() -> Unit)? = null,
    savedList: LazyListState = rememberLazyListState(),
    content: LazyListScope.() -> Unit,
) {
    // Measuring a short placeholder would clamp a restored row to the top before its songs arrive.
    val list = if (awaitingPlay) remember(savedList) {
        if (savedList.firstVisibleItemIndex == 0 && savedList.firstVisibleItemScrollOffset == 0) savedList else LazyListState()
    } else savedList
    val settings: SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    // Pages wear their cover's colours except in Midnight (the core's rule).
    val tinted = LocalPapers.current.coversTint
    val held = if (onLongPress != null) Modifier.secondaryClick(onLongPress).pointerInput(onLongPress) { detectTapGestures(onLongPress = { onLongPress() }) } else Modifier
    // The picture that stands at the top of the page: the cover, or the mosaic of a page of several records.
    val lead = coverUrl ?: mosaic.firstOrNull()
    val picture: (@Composable (Modifier) -> Unit)? = when {
        coverUrl != null -> { m -> Cover(coverUrl, 0.dp, m, radius = 0.dp, standIns = coverStandIns, glyph = glyph) }
        mosaic.isNotEmpty() -> { m -> Mosaic(mosaic, m) }
        else -> null
    }
    // Measured from the smaller cover the tile that opened the page holds in memory, when it does (a
    // provider's too, whose file the core keeps in memory): the full one is a download away, and the
    // page wore the theme's colours until it came.
    val context = androidx.compose.ui.platform.LocalContext.current
    // A record's page keeps the first it measured (the core's `page_tint`).
    val kept = remember { java.util.concurrent.atomic.AtomicReference<dev.nori.music.ffi.look.PageTint?>(null) }
    val measured = remember(item, lead, coverStandIns) {
        val offered = lead?.let { dev.nori.music.data.CoverLoader.get(context).standIn(listOf(it) + coverStandIns)?.url } ?: lead
        dev.nori.music.ffi.look.pageTint(kept.get(), item, offered).also(kept::set).cover
    }
    val palette = if (tinted) rememberCoverPalette(measured) else null
    TintedTheme(palette) {
        val coverOnTop = !LocalWide.current && picture != null
        if (LocalPageFront.current) SystemBarIcons(LocalLook.current) { coverOnTop && list.firstVisibleItemIndex == 0 }
        PageTint(palette, waiting = palette == null && tinted && lead != null)
        // How far the hero has scrolled off, for its parallax: the list's own scroll upright; on its side the
        // hero stands still in its half and does not move with the songs (see below).
        val wide = LocalWide.current
        val heroScroll: (Float) -> Float = if (wide) { _ -> 0f } else { h -> if (list.firstVisibleItemIndex == 0) list.firstVisibleItemScrollOffset.toFloat() else h }
        // The artwork and the wash it melts into: the cover full width, the page's own artwork, or room for the status bar.
        val overlap = if (artistPhoto) 0.dp else HERO_DEEPER
        val deeper = with(androidx.compose.ui.platform.LocalDensity.current) { overlap.toPx() }
        LocalZoomSources.current?.deeper = if (picture != null && !wide) deeper else null
        val artwork: @Composable () -> Unit = {
            if (picture != null) Box(
                Modifier.fillMaxWidth().layout { measurable, constraints ->
                    val side = constraints.maxWidth
                    val placeable = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(side, side + overlap.roundToPx()))
                    layout(placeable.width, placeable.height) { placeable.place(0, 0) }
                }
                    // Fade, read in the draw phase: scrolling never recomposes the hero.
                    .graphicsLayer { alpha = 1f - (heroScroll(size.height) / size.height).coerceIn(0f, 1f) * 0.5f }
                    .then(held),
            ) {
                // The parallax, also in the draw phase: the picture lags the page, clipped to its box.
                val lag = Modifier.fillMaxSize().clipToBounds().graphicsLayer { translationY = heroScroll(size.height) * 0.4f }
                // The cover fades into the page as the player's sleeve does: its last stretch blurs and eases
                // out with no slope at either end, so there is no row where the picture is seen to stop, and
                // the title stands where that fade is nearly over. The blur and the fade are the page's, not
                // the picture's: they scroll with the title, as the player's go with it when it shrinks, and
                // only the picture behind them lags. The fade ends on the page inside the box, so the lag
                // never slides a seam into view.
                SoftSleeve(Modifier.fillMaxSize()) { picture(lag) }
                // Just enough shade under the status bar for white icons on a pale cover.
                Box(
                    lag.drawWithCache {
                        val shade = Brush.verticalGradient(0f to Color.Black.copy(alpha = stage.statusShade), stage.statusShadeTo to Color.Transparent)
                        onDrawBehind { drawRect(shade) }
                    },
                )
            } else if (art != null) Box(
                Modifier.fillMaxWidth().windowInsetsPadding(pageRoom).padding(top = 64.dp, bottom = 18.dp),
                Alignment.Center,
            ) { Box(held) { art() } }
            else Spacer(Modifier.windowInsetsPadding(pageRoom).height(72.dp))
        }
        // Upright over a picture the title block rises into the melt, overlapping the picture's last rows.
        val rise = !wide && picture != null
        val subtitled = !subtitle.isNullOrEmpty()
        val subtitleLine = remember { androidx.compose.animation.core.Animatable(if (subtitled) 1f else 0f) }
        LaunchedEffect(subtitled) {
            subtitleLine.animateTo(if (subtitled) 1f else 0f, if (playlistHeader) AppMotion.move(stage.pageMs) else AppMotion.move())
        }
        // Round once for both the line and the title offset so Play stays on the same pixel.
        fun androidx.compose.ui.unit.Density.lineHeight() = (ARTIST_LINE.toPx() * subtitleLine.value).roundToInt()
        val subtitleWords = remember { androidx.compose.animation.core.Animatable(if (subtitled) 1f else 0f) }
        LaunchedEffect(subtitled) { if (subtitled && !AppMotion.reduce) subtitleWords.animateTo(1f, AppMotion.fadeIn()) else subtitleWords.snapTo(if (subtitled) 1f else 0f) }
        // The title, the artist, the buttons and the list head. Nothing is painted here: the artwork above has
        // already dissolved onto the page colour, and the page colour is what the root is painted with.
        val head: @Composable () -> Unit = {
            Column(Modifier.fillMaxWidth()) {
            Column(
                Modifier.fillMaxWidth().padding(horizontal = Space.gutter).then(if (rise) Modifier else Modifier.padding(vertical = 4.dp)),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(
                    title, held, style = titled(MaterialTheme.typography.headlineSmall.copy(fontSize = titleSize)).atMost(1.5f), textAlign = TextAlign.Center,
                    maxLines = 2, overflow = TextOverflow.Ellipsis,
                )
                val subtitleStyle = MaterialTheme.typography.bodyLarge.copy(fontSize = 17.sp, fontWeight = FontWeight.Medium).atMost(1.4f)
                if (subtitled || subtitleLine.value > 0f) Box(
                    Modifier.fillMaxWidth().then(if (playlistHeader) Modifier.clipToBounds() else Modifier).layout { measurable, constraints ->
                        val placeable = measurable.measure(constraints)
                        layout(placeable.width, lineHeight()) { placeable.place(0, 0) }
                    },
                    Alignment.TopCenter,
                ) {
                    if (subtitled) Text(
                        subtitle.orEmpty(),
                        Modifier
                            .graphicsLayer { alpha = subtitleWords.value }
                            .padding(top = 3.dp).then(if (onSubtitle != null) Modifier.clickable(onClick = onSubtitle) else Modifier),
                        style = subtitleStyle,
                        textAlign = TextAlign.Center, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            HeroPlayback(queue, onPlay, onShuffle, awaitingPlay, empty, actions)
            if (headLabel.isNotEmpty() || albumCaptions != null || headActions != null) ListHead(headLabel, headActions, albumCaptions)
            Spacer(Modifier.height(10.dp))
            }
        }
        Box(Modifier.fillMaxSize().heroBackground()) {
            if (wide) androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxSize()) {
                // On its side the page stands in two halves, as Apple's does on a wide screen: the cover,
                // the name and the buttons beside it, and the songs scrolling down the right. Upright, the cover alone
                // was the whole screen and the songs began a screen further down.
                // Where the words begin: the player's controls' place, so the cover's soft edge runs on under them.
                val textAt = minOf(maxOf(maxWidth * 0.45f, 360.dp), maxWidth * 0.5f)
                // The cover at the end (a car's driver on the left, LocalCoverAtEnd): the same halves the other way round.
                val atEnd = LocalCoverAtEnd.current
                Row(Modifier.fillMaxSize()) {
                    // A cover fills its half as the player's sleeve fills its own: from the screen's very left
                    // edge - under the camera's punch hole, which the app otherwise keeps pages clear of - and top,
                    // going soft at its right edge, blurred as the sleeve does, into the page. The name and
                    // buttons stand on the right above the songs, as the player's controls stand beside its sleeve,
                    // so nothing is written over the picture. A page with no picture at all - an artist without a
                    // photo, or one whose details have not come (offline) - keeps the same layout with the plain plate a
                    // missing cover shows, rather than falling back to another layout that appeared only then.
                    val band: @Composable (Modifier) -> Unit = picture ?: { m -> Cover(null, 0.dp, m, radius = 0.dp, glyph = glyph) }
                    val cover: @Composable () -> Unit = {
                        // The strip it runs out over: the camera's on the left, or on the right with the cover at the end.
                        val cutout = if (atEnd) LocalPageEnd.current else LocalPageStart.current
                        // The cover reaches [UNDER_TEXT] in under the name, the buttons and the songs, which keep their
                        // place: wider than tall, as the player's sleeve on its side.
                        val under = UNDER_TEXT
                        Box(
                            // Takes up the room up to the words and draws on past it, under them, to [half]; and out
                            // over the strip the page is kept off (the camera's), to the screen's edge.
                            Modifier.width(textAt).fillMaxHeight().then(held).layout { measurable, constraints ->
                                val extra = cutout.roundToPx()
                                val w = constraints.maxWidth + extra + under.roundToPx()
                                val placeable = measurable.measure(constraints.copy(minWidth = w, maxWidth = w))
                                layout(constraints.maxWidth, placeable.height) { placeable.place(if (atEnd) -under.roundToPx() else -extra, 0) }
                            },
                        ) {
                            // SoftSleeve turns itself round with the cover at the end; the shade below goes with it.
                            SoftSleeve(Modifier.fillMaxSize()) { band(Modifier.fillMaxSize()) }
                            // The shade under the status bar, faded out with the soft right edge so it does not end on a line.
                            Box(
                                Modifier.fillMaxSize().graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen; if (atEnd) scaleX = -1f }.drawWithCache {
                                    val shade = Brush.verticalGradient(0f to Color.Black.copy(alpha = stage.statusShade), stage.statusShadeTo to Color.Transparent)
                                    val right = alphaGradient(stage.acrossRubOut, Color.Black, size.width * (1f - stage.acrossMelt), size.width, across = true)
                                    onDrawBehind {
                                        drawRect(shade)
                                        drawRect(right, blendMode = androidx.compose.ui.graphics.BlendMode.DstOut)
                                    }
                                },
                            )
                        }
                    }
                    // Beside a cover, not the camera's strip: a shelf here (an artist's albums) has nothing to run out
                    // under on this side, and its fade would lay the page's colour over the picture.
                    val words: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {
                        androidx.compose.runtime.CompositionLocalProvider(if (atEnd) LocalPageEnd provides 0.dp else LocalPageStart provides 0.dp) {
                        LazyColumn(Modifier.remoteRestores().weight(1f).fillMaxHeight(), state = list) {
                            // The first song level with the top of the cover beside it.
                            item(key = "hero-wide-top") {
                                // Grow the description upward into the top inset, leaving Play in place.
                                val top = if (playlistHeader) with(androidx.compose.ui.platform.LocalDensity.current) {
                                    ((WIDE_TOP + ARTIST_LINE).roundToPx() - lineHeight()).toDp()
                                } else WIDE_TOP
                                Spacer(Modifier.windowInsetsPadding(pageRoom).height(top))
                            }
                            item(key = "hero-wide-head", contentType = "hero") { Column(Modifier.padding(bottom = 8.dp)) { head() } }
                            content()
                            item(key = "tail") { Spacer(Modifier.height(Space.section + LocalChromeInset.current)) }
                        }
                        }
                    }
                    if (atEnd) { words(); cover() } else { cover(); words() }
                }
            } else {
                val room = pageRoom
                val pinned = remember { PinnedHead() }
                androidx.compose.runtime.CompositionLocalProvider(LocalPinnedHead provides pinned) {
                LazyColumn(Modifier.remoteRestores(), state = list) {
                    // The artwork takes up less than it draws: the head below lays its status bar room, and over a
                    // picture its title block, over the artwork's last rows.
                    item(key = HERO_KEY, contentType = "hero") {
                        Box(Modifier.layout { measurable, constraints ->
                            val placeable = measurable.measure(constraints)
                            val tuck = when {
                                rise && playlistHeader -> (Space.titleRise + overlap - ARTIST_LINE).roundToPx() + lineHeight()
                                rise -> (Space.titleRise + overlap - ARTIST_LINE * (1f - subtitleLine.value)).roundToPx()
                                playlistHeader -> lineHeight()
                                else -> 0
                            }
                            layout(placeable.width, (placeable.height - tuck - room.getTop(this)).coerceAtLeast(0)) { placeable.place(0, 0) }
                        }) { artwork() }
                    }
                    // The name, the buttons and the list head stay at the top once they reach it, and the songs go on
                    // under them. The page's colour comes in behind them over their last stretch up, so the artwork
                    // still showing there gives way to it rather than being cut, and the songs fade out under them.
                    stickyHeader(key = "hero-head", contentType = "hero-head") {
                        val look = LocalLook.current
                        Column(
                            // pointerInput: a touch on the head is the head's, never a row's under it; a drag still scrolls the list.
                            Modifier.onPlaced { pinned.placed = it }.coversPage(below = HEAD_EDGE).pointerInput(Unit) {}.drawWithCache {
                                val fade = HEAD_FADE.toPx()
                                val edge = HEAD_EDGE.toPx()
                                val page = look.color(CoverLook.BACKGROUND)
                                val under = Brush.verticalGradient(0f to page, 1f to Color.Transparent, startY = size.height, endY = size.height + edge)
                                onDrawBehind {
                                    // Where the head would be if it scrolled on: the artwork's bottom, or past the top.
                                    val first = list.layoutInfo.visibleItemsInfo.firstOrNull()
                                    val from = if (first?.key == HERO_KEY) (first.offset + first.size).toFloat() else 0f
                                    val shown = 1f - (from / fade).coerceIn(0f, 1f)
                                    if (shown > 0f) {
                                        // Up to the screen's top edge, so the status bar is not left over bare cover.
                                        drawRect(page, topLeft = Offset(0f, -from), size = Size(size.width, size.height + from), alpha = shown)
                                        drawRect(under, topLeft = Offset(0f, size.height), size = Size(size.width, edge), alpha = shown)
                                    }
                                }
                            },
                        ) {
                            Spacer(Modifier.windowInsetsPadding(room))
                            head()
                        }
                    }
                    content()
                    item(key = "tail") { Spacer(Modifier.height(Space.section + LocalChromeInset.current)) }
                }
                }
            }
            // No back button over the artwork: the back gesture is how these pages are left, and a dimmed disc
            // on the cover only covered part of it.
        }
    }
}

/** Paint the same color as the list's top fade, including the side insets in landscape. */
@Composable
internal fun Modifier.heroBackground(): Modifier {
    val page = MaterialTheme.colorScheme.background
    val start = LocalPageStart.current
    val end = LocalPageEnd.current
    LocalZoomSources.current?.bleeds = true
    return drawBehind {
        val left = start.toPx()
        drawRect(page, topLeft = Offset(-left, 0f), size = Size(size.width + left + end.toPx(), size.height))
    }
}

/**
 * Several covers as one picture: two by two, each cell a cover cropped square, filling whatever box it is
 * given (a cover's place on a page). Fewer than four: the first or the cover fallback. The
 * dissolve and soft edge run over all four at once so they read as one picture.
 */
@Composable
internal fun Mosaic(urls: List<String>, modifier: Modifier) {
    if (urls.size < 4) { Cover(urls.firstOrNull(), 0.dp, modifier, radius = 0.dp); return }
    Column(modifier) {
        for (row in 0..1) Row(Modifier.weight(1f).fillMaxWidth()) {
            for (col in 0..1) Cover(urls[row * 2 + col], 0.dp, Modifier.weight(1f).fillMaxHeight(), radius = 0.dp)
        }
    }
}

/** The line over a page's songs: [label] quiet at the left, [actions] at the right, a hairline under. */
@Composable
internal fun ListHead(label: String, actions: (@Composable RowScope.() -> Unit)?, albumCaptions: AlbumCaptions?) {
    val look = LocalLook.current
    Column(Modifier.fillMaxWidth().padding(top = 6.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = Space.gutter, end = Space.tight), verticalAlignment = Alignment.CenterVertically) {
            // What the list holds fades in when the page's answer brings it, and from one count to the next.
            val fade = if (AppMotion.reduce) androidx.compose.animation.core.snap<Float>() else AppMotion.fadeIn<Float>()
            if (albumCaptions != null) androidx.compose.animation.Crossfade(albumCaptions, Modifier.weight(1f), fade, label = "album details") {
                AlbumCaption(it, Modifier.fillMaxWidth())
            } else androidx.compose.animation.Crossfade(label, Modifier.weight(1f), fade, label = "list head") { words ->
                LookText(
                    words, { look.color(CoverLook.ON_VARIANT) }, Modifier.fillMaxWidth(),
                    style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp), maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
            actions?.invoke(this)
        }
        Box(Modifier.padding(end = Space.gutter)) { Hairline(startIndent = Space.gutter, endIndent = 0.dp) }
    }
}

/** Measure after the actions have claimed their space. The full label remains available on tap. */
@Composable
private fun AlbumCaption(captions: AlbumCaptions, modifier: Modifier) {
    val look = LocalLook.current
    val style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp)
    val measurer = rememberTextMeasurer()
    var open by rememberKept(captions) { false }
    BoxWithConstraints(modifier, contentAlignment = Alignment.CenterStart) {
        val width = constraints.maxWidth
        val compact = style.copy(fontSize = 12.sp, letterSpacing = 0.sp)
        val shown = remember(captions, style, measurer, width) {
            fun fits(text: String, font: androidx.compose.ui.text.TextStyle) =
                measurer.measure(text, font, softWrap = false).size.width <= width
            when {
                fits(captions.full, style) -> captions.full to style
                fits(captions.full, compact) -> captions.full to compact
                else -> captions.shorter.firstOrNull { fits(it, compact) }?.let { it to compact }
            }
        }
        val tap = Modifier.fillMaxWidth()
            .clickable(enabled = captions.details != null, onClickLabel = say.details) { open = true }
            .padding(vertical = 10.dp)
        val quiet = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON_VARIANT) }
        if (shown != null) {
            LookText(shown.first, quiet, tap, style = shown.second, maxLines = 1, softWrap = false)
        } else {
            Box(tap) { LookIcon(Iconoir.InfoCircle, say.details, Modifier.size(18.dp), quiet) }
        }
        val rows by produceState<List<Pair<String, String>>?>(null, captions, open) {
            if (open) value = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) { captions.details?.invoke() }
        }
        NoriSheet(rows?.takeIf { open }, { open = false }) { DetailsSheet(it) }
    }
}

/** The room the artist line takes under a title; a page with none lets the title down by it, so the buttons stay where an album's are. */
private val ARTIST_LINE = 28.dp

/** On its side: the space above the first song, under the status bar. */
private val WIDE_TOP = 12.dp

@Composable
internal fun HeroPlayback(
    queue: dev.nori.music.ffi.library.PageQueue?,
    onPlay: (() -> Unit)?,
    onShuffle: (() -> Unit)?,
    awaitingPlay: Boolean = false,
    empty: Boolean = false,
    actions: @Composable RowScope.() -> Unit,
) {
    // Shuffle stays labelled Shuffle (never Pause); it lights while this page's queue is shuffling.
    val player: PlayerViewModel = appViewModel()
    val playerState by player.state.collectAsStateWithLifecycle()
    // The queue this page started is what is on - whichever song of it happens to be sounding. Asked
    // when a new queue is set (the core's origin generation), not on every change of the player's state.
    // A page found empty answers for no queue: one started before its last song went may still be on.
    val here = remember(queue, empty, playerState.origin, playerState.playingOn, playerState.originThere) { !empty && queue != null && player.playsFrom(queue) }
    // The core's answer (`pages::hero_buttons`) over JNI, one int, on every play and pause.
    val bits = remember(here, playerState.playing, playerState.buffering, onPlay != null, onShuffle != null) {
        CoverLook.heroButtons(here, playerState.playing, playerState.buffering, onPlay != null, onShuffle != null)
    }
    val pausing = bits and 4 != 0
    val buttons = remember(bits) {
        dev.nori.music.ffi.library.HeroButtons(
            shuffleLit = bits and 1 != 0, shuffleEnabled = bits and 2 != 0, shufflePress = heroPress(bits shr 4),
            pausing = pausing, playEnabled = bits and 8 != 0, playPress = heroPress(bits shr 6),
        )
    }

    // Shuffle · Play · the page's seal: bare glyphs either side of an ink pill that fills the row. The
    // row is reserved while [awaitingPlay] so the layout does not jump when the taps land.
    if (awaitingPlay || empty || onPlay != null || onShuffle != null) Row(
        Modifier.fillMaxWidth().padding(start = Space.tight, end = Space.tight, top = 12.dp),
        Arrangement.spacedBy(4.dp), Alignment.CenterVertically,
    ) {
        val press: (dev.nori.music.ffi.library.HeroPress, (() -> Unit)?) -> Unit = { p, start ->
            when (p) {
                dev.nori.music.ffi.library.HeroPress.START -> start?.invoke()
                dev.nori.music.ffi.library.HeroPress.TOGGLE -> player.toggle()
            }
        }
        val shuffleShown by androidx.compose.animation.core.animateFloatAsState(if (empty && !buttons.shuffleEnabled) NOT_OFFERED else 1f, AppMotion.settle(), label = "shuffle")
        GlyphButton(
            Iconoir.Shuffle, say.shuffle, Modifier.graphicsLayer { alpha = shuffleShown },
            enabled = buttons.shuffleEnabled, lit = buttons.shuffleLit,
            onClick = { press(buttons.shufflePress, onShuffle) },
        )
        PillButton(
            if (buttons.pausing) say.pause else say.play, if (buttons.pausing) Iconoir.PauseSolid else Iconoir.PlaySolid,
            { press(buttons.playPress, onPlay) },
            Modifier.weight(1f).then(LocalPageFocusStart.current?.takeIf { LocalTv.current }?.let { Modifier.focusRequester(it) } ?: Modifier),
            prominent = true, enabled = buttons.playEnabled, dimmed = !buttons.playEnabled && !awaitingPlay,
        )
        // The seal's place is kept on a page without one, so the pill stays in the middle.
        Row(Modifier.widthIn(min = GLYPH_TARGET), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) { actions() }
    } else Row(
        Modifier.fillMaxWidth().padding(start = Space.tight, end = Space.tight, top = 2.dp),
        Arrangement.Center, Alignment.CenterVertically,
    ) { actions() }
}

/** Two bits of `HeroButtons::pack`: what a button presses. */
private fun heroPress(bits: Int) = when (bits and 3) {
    1 -> dev.nori.music.ffi.library.HeroPress.TOGGLE
    else -> dev.nori.music.ffi.library.HeroPress.START
}

/** The list key of the artwork, which the head measures how far it has to go from. */
private const val HERO_KEY = "hero"

/** How much taller than square the picture is, with the title block rising by as much: the cover reaches further behind the title. */
private val HERO_DEEPER = 44.dp
