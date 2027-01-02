package dev.nori.music.app.ui

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.foundation.horizontalScroll
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.semantics.selected
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.focus.focusProperties
import androidx.compose.runtime.setValue
import androidx.compose.material3.IconButton
import androidx.compose.runtime.mutableStateOf
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.animateFloat
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.composed
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.ColorProducer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.LocalMinimumInteractiveComponentSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.focus.focusRestorer
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.isSpecified
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.TextStyle
import kotlinx.coroutines.launch
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.em
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.role
import dev.nori.music.app.R
import dev.nori.music.look.CoverLook
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap

/**
 * The look of the app in one file: radii, spacing, type and the handful of shapes every screen is
 * built from. Apple Music is the reference for the feel - artwork that bleeds into the page, round
 * corners everywhere, hairlines instead of boxes, floating chrome - but the widgets underneath stay
 * ordinary Material 3, because a phone that looks like iOS on purpose ends up looking wrong.
 *
 * Everything here is static: colours and brushes are values, not animations, so a page that sits on
 * screen costs nothing between frames.
 */
object Radius {
    val cover = 8.dp
    val card = 12.dp
    val tile = 18.dp
    val sheet = 26.dp
    val pill = 100.dp
}

object Space {
    /** The side margin every screen shares. Text, rows and section titles all start here. */
    val gutter = 20.dp
    val tight = 8.dp
    val row = 12.dp
    val section = 20.dp
    /** How far the title block of the player, album and artist pages rises into the sleeve's melt. */
    val titleRise = 34.dp
}

val CardShape = RoundedCornerShape(Radius.card)
val TileShape = RoundedCornerShape(Radius.tile)
val PillShape = RoundedCornerShape(Radius.pill)

/** How thick the edge of a raised surface is: a chip, a card, a sheet, a popover, a dialog. */
val HAIRLINE = 0.5.dp

/** The edge of a raised surface, in the page's hairline color. */
@Composable
fun hairlineBorder(): androidx.compose.foundation.BorderStroke {
    val color = MaterialTheme.colorScheme.outlineVariant
    return remember(color) { androidx.compose.foundation.BorderStroke(HAIRLINE, color) }
}

/**
 * Inter, as a variable font, standing in for the system face an iPhone would use. It is the single
 * biggest reason a screenshot reads as "a modern music app" rather than "an Android app": Roboto's
 * wide, loose letterforms are what makes stock Compose look like a settings screen. One 880 kB file
 * carries every weight, and each weight is a real instance of the variable font, never a synthetic
 * bold - synthesised weights are what make text look smeared.
 */
private fun inter(weight: FontWeight) = Font(
    R.font.inter, weight,
    variationSettings = FontVariation.Settings(FontVariation.weight(weight.weight)),
)

val Inter = FontFamily(inter(FontWeight.Normal), inter(FontWeight.Medium), inter(FontWeight.SemiBold), inter(FontWeight.Bold))

/**
 * The second and last typeface, for what a page is called and nothing else: Literata at its display size,
 * a book face whose sharp serifs sit with the mincho of the seal and the seasons. Cut to that one optical
 * size and to weights 500-800 (440 kB), with the whole of Latin, Greek, Cyrillic and Vietnamese.
 */
private fun literata(weight: FontWeight) = Font(
    R.font.literata, weight,
    variationSettings = FontVariation.Settings(FontVariation.weight(weight.weight)),
)

private val Literata = FontFamily(literata(FontWeight.SemiBold), literata(FontWeight.Bold))

/** [style] as a page's name: in Literata, tracked a little tighter. */
fun titled(style: TextStyle): TextStyle = style.copy(fontFamily = Literata, letterSpacing = (-0.3).sp)

/**
 * Tighter and heavier than stock Material, which is what makes a music app read as a music app:
 * screen and album titles are display-weight with negative tracking, list rows are plain text, and
 * captions are small grey capitals.
 */
val NoriTypography = Typography().run {
    fun TextStyle.f(weight: FontWeight? = null, tracking: Float? = null) = copy(
        fontFamily = Inter,
        fontWeight = weight ?: fontWeight,
        letterSpacing = tracking?.sp ?: letterSpacing,
    )
    copy(
        displayLarge = displayLarge.f(FontWeight.Bold, -1.5f),
        displayMedium = displayMedium.f(FontWeight.Bold, -1.2f),
        displaySmall = displaySmall.f(FontWeight.Bold, -1f),
        headlineLarge = headlineLarge.f(FontWeight.Bold, -0.9f),
        headlineMedium = headlineMedium.f(FontWeight.Bold, -0.7f),
        headlineSmall = headlineSmall.f(FontWeight.Bold, -0.5f),
        titleLarge = titleLarge.f(FontWeight.Bold, -0.4f),
        titleMedium = titleMedium.f(FontWeight.SemiBold, -0.2f),
        titleSmall = titleSmall.f(FontWeight.SemiBold, -0.1f),
        bodyLarge = bodyLarge.f(FontWeight.Normal, -0.1f).copy(fontSize = 16.sp, lineHeight = 21.sp),
        bodyMedium = bodyMedium.f().copy(fontSize = 15.sp, lineHeight = 20.sp),
        bodySmall = bodySmall.f().copy(fontSize = 13.sp, lineHeight = 17.sp),
        labelLarge = labelLarge.f(FontWeight.SemiBold),
        labelMedium = labelMedium.f(FontWeight.Medium),
        labelSmall = labelSmall.f(FontWeight.SemiBold, 0.5f),
    )
}

/**
 * This style grown with the system's text size to at most [most] times its own: for words in a place that does not
 * grow with them (a tile, a pill, the chrome), which at Android's largest text broke or were cut. What scrolls or
 * wraps takes the reader's whole scale.
 */
@Composable
fun TextStyle.atMost(most: Float): TextStyle {
    val density = androidx.compose.ui.platform.LocalDensity.current
    if (density.fontScale <= most) return this
    // In dp, for Android may grow large text by less than small.
    fun androidx.compose.ui.unit.Density.held(size: androidx.compose.ui.unit.TextUnit) = if (size.isSp) minOf(size.toDp(), (size.value * most).dp).toSp() else size
    return with(density) { copy(fontSize = held(fontSize), lineHeight = held(lineHeight)) }
}

/**
 * The colours a page wears, taken from its artwork: its whole [look] as nori-look dressed it (see
 * [Look]), and the wash - the cover blurred and pulled towards the page, drawn stretched over the page so
 * the colours vary the way the artwork's do instead of settling into one average.
 *
 * Two palettes are the same when their looks are and they share a wash.
 */
@androidx.compose.runtime.Immutable
class PagePalette(val look: IntArray, val wash: androidx.compose.ui.graphics.ImageBitmap? = null) {
    val fixed = FixedLook(look)
    /** What the bottom of the cover is, so the picture can dissolve into the page without a seam. */
    val edge: Color get() = Color(look[CoverLook.EDGE])
    /** The page under it. */
    val background: Color get() = Color(look[CoverLook.BACKGROUND])
    /** This page on the season's [papers] dyed with its cover (nori_look::dress::dyed), wash included. Not for the main thread. */
    fun dyed(papers: Papers): PagePalette =
        CoverLook.dyed(look, papers.table, papers.darkTheme, wash?.asAndroidBitmap())
            .let { PagePalette(it.look, it.wash?.asImageBitmap()) }
    override fun equals(other: Any?): Boolean = other is PagePalette && other.wash == wash && other.look.contentEquals(look)
    override fun hashCode(): Int = look.contentHashCode() * 31 + (wash?.hashCode() ?: 0)
}

val LocalPalette = staticCompositionLocalOf<PagePalette?> { null }

/**
 * The player's page, aligned to its sleeve. The cover is drawn at the sleeve's own scale behind it, so
 * the blurred copy and the sharp one are the same picture at the same size; above and below, the
 * texture's first and last rows carry on. That last part is the whole point: the sleeve's bottom edge
 * then meets a wash made of the sleeve's own bottom rows, in the same colours, and the picture runs out
 * into the page instead of ending on one. Stretched over the screen instead, the wash showed the middle
 * of the cover where the sleeve ended, and the hue jumped across a line.
 */
fun androidx.compose.ui.draw.CacheDrawScope.sleeveWash(
    palette: PagePalette, sleeveBottom: Float, sleeveHeight: Float,
): androidx.compose.ui.draw.DrawResult {
    val endY = size.height
    val wash = palette.wash
    val page = palette.background
    if (wash == null) return onDrawBehind { drawRect(page, size = Size(size.width, endY)) }
    val w = size.width.toInt().coerceAtLeast(1)
    val bottom = sleeveBottom.coerceIn(1f, endY.coerceAtLeast(1f))
    val top = kotlin.math.floor(bottom - sleeveHeight).toInt()
    // The last row, carried down, is the right colour where it meets the sleeve and wrong everywhere
    // below it: the same stripes at the same strength all the way to the bottom edge. Apple's page
    // darkens and calms as it goes down - at y 2000 of `w4` it is still their red, but deeper and more
    // even than under the artwork. So the stripes give way, slowly at first, to a deeper page colour,
    // and arrive at it exactly at the bottom edge of the screen, where there is nothing to meet.
    //
    // The page ends on its own colour, not on a darkened version of it: a bright record gets a bright
    // page, and darkening its bottom would split the screen in two. The gradient below calms the
    // stripes without changing how light the page is. Made once per page and sleeve, not per frame.
    val look = palette.look
    val floor = if (endY - bottom > 1f) Brush.verticalGradient(
        // The colours stay through the controls and settle into one only towards the bottom:
        // the owner liked them under the transport and did not want them gone, just ended.
        stage.floorStops[0] to Color(look[CoverLook.FLOOR_0]),
        stage.floorStops[1] to Color(look[CoverLook.FLOOR_22]),
        stage.floorStops[2] to Color(look[CoverLook.FLOOR_75]),
        stage.floorStops[3] to page,
        startY = bottom, endY = endY,
    ) else null
    val floorTop = Offset(0f, bottom)
    val floorSize = Size(size.width, endY - bottom)
    return onDrawBehind {
        // Rounded edges rather than rounded heights, so the three bands abut exactly with no row of page
        // colour showing between them.
        //
        // And the two plain bands each run one row on under the sleeve's, which is drawn last. Abutting is
        // exact only on whole pixels: while the sheet rises it sits at a fraction of a pixel, each band's
        // edge is anti-aliased, and two part-covered edges in the same row let the page under the sheet
        // show through - a hairline across the screen at the sleeve's bottom that came and went with the
        // fraction, half way up. The extra rows are one source row stretched, so they cost the picture
        // nothing, and on whole pixels the sleeve's band covers them.
        fun band(srcY: Int, srcH: Int, y0: Int, y1: Int) {
            if (y1 <= y0) return
            drawImage(
                wash,
                srcOffset = IntOffset(0, srcY), srcSize = IntSize(WASH_ROWS, srcH),
                dstOffset = IntOffset(0, y0), dstSize = IntSize(w, y1 - y0),
                filterQuality = FilterQuality.Low,
            )
        }
        val bottomRow = bottom.toInt()
        band(0, 1, 0, if (top > 0) top + 1 else 0)
        band(WASH_ROWS - 1, 1, if (bottomRow > top) bottomRow - 1 else bottomRow, endY.toInt())
        band(0, WASH_ROWS, top, bottomRow)
        if (floor != null) drawRect(floor, topLeft = floorTop, size = floorSize)
    }
}

/**
 * [sleeveWash] on its side: the sleeve is the left part of the screen, up to x [sleeveRight], [sleeveWidth]
 * wide and the screen's height. The blurred cover is drawn there at the sleeve's own size, and its last
 * column carries on to the right edge under the controls, calming into the page as it goes - the bottom
 * rows' job, turned, so the sleeve's soft right edge runs out into its own colours there too.
 */
fun androidx.compose.ui.draw.CacheDrawScope.sleeveWashAcross(
    palette: PagePalette, sleeveRight: Float, sleeveWidth: Float,
): androidx.compose.ui.draw.DrawResult {
    val endX = size.width
    val wash = palette.wash
    val page = palette.background
    if (wash == null) return onDrawBehind { drawRect(page) }
    val h = size.height.toInt().coerceAtLeast(1)
    val right = sleeveRight.coerceIn(1f, endX.coerceAtLeast(1f))
    val left = kotlin.math.floor(right - sleeveWidth).toInt()
    val look = palette.look
    val floor = if (endX - right > 1f) Brush.horizontalGradient(
        stage.floorStops[0] to Color(look[CoverLook.FLOOR_0]),
        stage.floorStops[1] to Color(look[CoverLook.FLOOR_22]),
        stage.floorStops[2] to Color(look[CoverLook.FLOOR_75]),
        stage.floorStops[3] to page,
        startX = right, endX = endX,
    ) else null
    val floorLeft = Offset(right, 0f)
    val floorSize = Size(endX - right, size.height)
    return onDrawBehind {
        fun band(srcX: Int, srcW: Int, x0: Int, x1: Int) {
            if (x1 <= x0) return
            drawImage(
                wash,
                srcOffset = IntOffset(srcX, 0), srcSize = IntSize(srcW, WASH_ROWS),
                dstOffset = IntOffset(x0, 0), dstSize = IntSize(x1 - x0, h),
                filterQuality = FilterQuality.Low,
            )
        }
        val rightCol = right.toInt()
        band(0, 1, 0, if (left > 0) left + 1 else 0)
        band(WASH_ROWS - 1, 1, if (rightCol > left) rightCol - 1 else rightCol, endX.toInt())
        band(0, WASH_ROWS, left, rightCol)
        if (floor != null) drawRect(floor, topLeft = floorLeft, size = floorSize)
    }
}

/**
 * A row that scrolls sideways (a shelf of covers, a row of chips), run out past the page's sides on a phone on
 * its side, under the strips the page is kept off there - the camera's punch hole at one end, the tab rail
 * at the other - where its items fade out towards the screen's edge instead of stopping on a line, as a
 * list upright fades out under the floating bar. Its first and last items still start and end where the
 * page does: the row's padding takes the strips back ([edgePadding]). Upright there are no strips and this
 * is nothing.
 */
@Composable
fun Modifier.bleedsToEdges(): Modifier {
    val start = LocalPageStart.current
    val end = LocalPageEnd.current
    if (start == 0.dp && end == 0.dp) return this
    // The page's own colour laid over the row's ends, not a mask on a layer of the row's own: it reads the same
    // on the plain page the rows stand on, and there is no offscreen layer per row to flicker as it scrolls.
    val page = MaterialTheme.colorScheme.background
    return layout { measurable, constraints ->
        val w = constraints.maxWidth + start.roundToPx() + end.roundToPx()
        val placeable = measurable.measure(constraints.copy(minWidth = w, maxWidth = w))
        layout(constraints.maxWidth, placeable.height) { placeable.place(-start.roundToPx(), 0) }
    }.drawWithCache {
        val reach = EDGE_REACH.toPx()
        val l = start.toPx()
        val r = end.toPx()
        val inStart = if (l > 0f) l + reach else 0f
        val inFade = Brush.horizontalGradient(*edgeFade(page, l, reach), startX = inStart, endX = 0f)
        val outStart = if (r > 0f) size.width - r - reach else size.width
        val outFade = Brush.horizontalGradient(*edgeFade(page, r, reach), startX = outStart, endX = size.width)
        onDrawWithContent {
            drawContent()
            if (l > 0f) drawRect(inFade, size = Size(inStart, size.height))
            if (r > 0f) drawRect(outFade, topLeft = Offset(outStart, 0f), size = Size(size.width - outStart, size.height))
        }
    }
}

/**
 * A page's scrolling list that holds sideways rows, run out to the screen's edge over the strip the page is
 * kept off on its side (the camera's): a scrolling list lets its content spill only a little past its sides,
 * so rows inside one that ran out under the strip were cut where the list began. Its content is kept off the
 * strip by [pagePadding] instead. Upright there is no strip and this is nothing.
 */
@Composable
fun Modifier.pageToEdges(): Modifier {
    val start = LocalPageStart.current
    val end = LocalPageEnd.current
    if (start == 0.dp && end == 0.dp) return this
    return layout { measurable, constraints ->
        val w = constraints.maxWidth + start.roundToPx() + end.roundToPx()
        val placeable = measurable.measure(constraints.copy(minWidth = w, maxWidth = w))
        layout(constraints.maxWidth, placeable.height) { placeable.place(-start.roundToPx(), 0) }
    }
}

/**
 * A page's scroller that starts at the page's top, run on up under the status bar the page is kept below
 * ([LocalStatusRoom]), where what scrolls up fades out into the page's colour instead of stopping on a line.
 * Its content still starts where the page does: the scroller's top padding takes the room back. Nothing
 * where a page drawn under the status bar (an album's) is.
 */
@Composable
fun Modifier.underStatusBar(): Modifier {
    val room = LocalStatusRoom.current
    if (room == 0.dp) return this
    return layout { measurable, constraints ->
        val top = room.roundToPx()
        val tall = if (constraints.hasBoundedHeight) constraints.maxHeight + top else constraints.maxHeight
        val placeable = measurable.measure(constraints.copy(minHeight = (constraints.minHeight + top).coerceAtMost(tall), maxHeight = tall))
        layout(placeable.width, placeable.height - top) { placeable.place(0, -top) }
    }
}

/** The room a page is kept below the status bar by, which an [underStatusBar] scroller pads its content by. */
val LocalStatusRoom = androidx.compose.runtime.compositionLocalOf { 0.dp }

/** A [pageToEdges] list's padding: the strips it runs over at its sides (the camera's, the rail's), and [bottom]. */
@Composable
fun pagePadding(bottom: Dp, top: Dp = 0.dp): PaddingValues = PaddingValues(start = LocalPageStart.current, end = LocalPageEnd.current, top = top, bottom = bottom)

/** How far into the page an edge fade reaches past the strip beside it ([bleedsToEdges], the bar's upright). */
val EDGE_REACH = 24.dp

/**
 * The fade of what runs out under a strip at the screen's edge (the camera's, the chrome's) into [page]'s colour:
 * colour stops from [reach] px before the strip (0) to the screen's edge (1), across a strip [strip] px wide.
 * Untouched before the strip, still mostly there where it begins and thinning out across it, a trace left at
 * the edge: the chrome's glass over it has something to show. Gone by the strip's start, the pill was a pane
 * over plain colour.
 */
fun edgeFade(page: Color, strip: Float, reach: Float): Array<Pair<Float, Color>> {
    val at = (reach / (strip + reach)).coerceIn(0f, 1f)
    fun c(visible: Float) = page.copy(alpha = 1f - visible)
    val across = listOf(0.3f to 0.62f, 0.6f to 0.36f, 0.85f to 0.16f)
    return (listOf(0f to c(1f), at to c(0.86f)) + across.map { (x, v) -> at + (1f - at) * x to c(v) } + listOf(1f to c(0.06f))).toTypedArray()
}

/** A sideways row's padding: [horizontal] and [vertical], and at each end the strip it runs out under ([bleedsToEdges]). */
@Composable
fun edgePadding(horizontal: Dp = 0.dp, vertical: Dp = 0.dp): PaddingValues =
    PaddingValues(start = horizontal + LocalPageStart.current, end = horizontal + LocalPageEnd.current, top = vertical, bottom = vertical)

/** [edgePadding] with the same padding on every side. */
@Composable
fun edgePadding(all: Dp): PaddingValues = edgePadding(horizontal = all, vertical = all)

/**
 * How the app draws and times its pages - every gradient's stops, the waits, the fades and the meter's
 * pace - as nori-core says (`stage.rs`, `nori_look::sleeve`). Read once, the first time a page draws.
 */
val stage: dev.nori.music.ffi.Stage by lazy { dev.nori.music.ffi.stage() }

/**
 * Every word the screens say, from the app's string resources ([Say]): the fixed ones read once per
 * locale, the ones with a number or a name in them made when asked.
 */
val say: Say get() = Say.current

/**
 * How much of the sleeve's height goes soft at the bottom: the same share the colour of those rows is
 * averaged out of the wash at (`nori_look::cover::MELT`).
 */
val MELT: Float get() = stage.melt

/**
 * A gradient of [color] at the core's [stops], from [startY] to [endY] - or, [across], from x [startY] to
 * [endY]. Made once per size, never per frame.
 */
fun alphaGradient(stops: List<dev.nori.music.ffi.look.Stop>, color: Color, startY: Float, endY: Float, across: Boolean = false): Brush {
    val at = Array(stops.size) { stops[it].at to color.copy(alpha = stops[it].alpha) }
    return if (across) Brush.horizontalGradient(*at, startX = startY, endX = endY) else Brush.verticalGradient(*at, startY = startY, endY = endY)
}

/** The wash texture is this many pixels a side (nori_look's `WASH_OUT`). */
private const val WASH_ROWS = CoverLook.WASH

/**
 * A hairline in the Apple sense: a dim line that starts where the text starts and never reaches the
 * right edge of the screen. Drawn, not laid out, so a long list does not pay for a divider composable.
 */
@Composable
fun Hairline(startIndent: Dp = Space.gutter, endIndent: Dp = GROUP_INSET) {
    val color = LocalContentColor.current.copy(alpha = 0.10f)
    Box(Modifier.fillMaxWidth().padding(start = startIndent, end = endIndent).height(1.dp).background(color))
}

/**
 * A section heading sitting on the gutter, with an optional [action] on the right. With [onMore] the whole
 * header opens the section's full view, and a quiet chevron ends it.
 */
@Composable
fun SectionHeader(
    title: String, modifier: Modifier = Modifier, onMore: (() -> Unit)? = null,
    action: @Composable (RowScope.() -> Unit)? = null,
    /** Closer to the rows it heads: a disc's name inside one list. */
    compact: Boolean = false,
    /** First section under a page title or search bar: tighter top gap so the header stays anchored. */
    first: Boolean = false,
) {
    Row(
        modifier.fillMaxWidth()
            .then(if (onMore != null) Modifier.clickable(onClick = onMore) else Modifier)
            .padding(start = Space.gutter, end = if (action != null) Space.tight else Space.gutter, top = if (compact || first) 12.dp else Space.section, bottom = if (compact) 2.dp else 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title, Modifier.weight(1f),
            style = MaterialTheme.typography.titleLarge.copy(fontSize = 19.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.2).sp).atMost(1.65f),
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        action?.invoke(this)
        if (onMore != null) Icon(
            Iconoir.NavArrowRight, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** The small capitals over a [GroupCard]: "PLAYBACK". */
@Composable
fun GroupLabel(text: String, modifier: Modifier = Modifier) {
    Text(
        remember(text) { text.uppercase() },
        // In line with its card's words, which in a sheet start on the gutter.
        if (LocalInSheet.current) modifier.padding(start = Space.gutter, end = Space.gutter, top = 16.dp, bottom = 6.dp)
        else modifier.padding(start = 32.dp, end = 32.dp, top = 22.dp, bottom = 8.dp),
        style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, letterSpacing = 0.06.em).atMost(1.5f),
        color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
    )
}

/** Set inside a sheet: its groups' cards stand close to its sides. */
val LocalInSheet = staticCompositionLocalOf { false }

/**
 * Rows grouped on one raised plate: the surface, a hairline edge, the tile's corners, inset from the page's
 * sides; in a sheet closer, their words on its gutter, each card [SHEET_SIDE] under what is above it. Rows
 * inside are [GroupRow]s, or anything that ends in a [Hairline] starting where its text does, the last without one.
 */
@Composable
fun GroupCard(modifier: Modifier = Modifier, content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) {
    val margin = if (LocalInSheet.current) Modifier.padding(start = SHEET_SIDE, end = SHEET_SIDE, top = SHEET_SIDE)
    else Modifier.padding(horizontal = GROUP_MARGIN)
    val scheme = MaterialTheme.colorScheme
    // The content color spelled out: Material resolves it to Unspecified for a color that is not one of
    // its roles, and text inside then drew almost black.
    Surface(
        modifier.fillMaxWidth().then(margin),
        shape = TileShape, color = scheme.surfaceContainer, contentColor = scheme.onSurface, border = hairlineBorder(),
    ) { Column(content = content) }
}

private val REMOTE_RING = 2.dp
private val REMOTE_RING_GAP = 3.dp

/**
 * On a TV, a ring in [color] just outside [shape] round what the remote is on: a focused control's faint
 * wash does not say across a room which one it is, and outside the shape it shows on a plate of any color.
 */
@Composable
fun Modifier.remoteRing(shape: androidx.compose.ui.graphics.Shape, color: Color = MaterialTheme.colorScheme.onSurface): Modifier {
    if (!LocalTv.current) return this
    var focused by remember { mutableStateOf(false) }
    return onFocusChanged { focused = it.hasFocus }.drawWithContent {
        drawContent()
        if (!focused) return@drawWithContent
        val width = REMOTE_RING.toPx()
        val out = REMOTE_RING_GAP.toPx() + width / 2
        val outline = shape.createOutline(androidx.compose.ui.geometry.Size(size.width + 2 * out, size.height + 2 * out), layoutDirection, this)
        translate(-out, -out) { drawOutline(outline, color, style = androidx.compose.ui.graphics.drawscope.Stroke(width)) }
    }
}
/** How far a [GroupCard] stands in from the page's sides. */
internal val GROUP_MARGIN = 16.dp
/** How far a [GroupRow]'s content stands in from the card's sides, and the gap after its icon. */
internal val GROUP_INSET = 14.dp
/** How far a sheet's group cards stand in from its sides, and from each other: their words start on the gutter. */
internal val SHEET_SIDE = Space.gutter - GROUP_INSET
internal val GROUP_ICON = 20.dp

/**
 * A row of a [GroupCard]: an optional [icon] in ink, a title and maybe a quiet line under it, a quiet [value],
 * then [trailing] (a switch) or a [chevron]. Its [divider] is the hairline under it, starting where the text
 * does; the last row of a card goes without.
 */
@Composable
fun GroupRow(
    title: String,
    onClick: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    value: String? = null,
    icon: ImageVector? = null,
    chevron: Boolean = false,
    divider: Boolean = true,
    minHeight: Dp = 52.dp,
    onLongClick: (() -> Unit)? = null,
    wrapTitle: Boolean = false,
    trailing: (@Composable RowScope.() -> Unit)? = null,
) {
    val scheme = MaterialTheme.colorScheme
    val links = if (onClick != null && trailing != null) rememberRowLinks() else null
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = minHeight).remoteRow(links)
                .then(
                    when {
                        onClick != null && onLongClick != null -> Modifier.secondaryClick(onLongClick).combinedClickable(onClick = onClick, onLongClick = onLongClick)
                        onClick != null -> Modifier.clickable(onClick = onClick)
                        else -> Modifier
                    },
                )
                .padding(horizontal = GROUP_INSET, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (icon != null) {
                Icon(icon, null, Modifier.size(GROUP_ICON), tint = scheme.onSurface)
                Spacer(Modifier.width(GROUP_INSET))
            }
            @Composable
            fun Words(inset: Modifier) {
                Column(inset) {
                    val style = MaterialTheme.typography.bodyLarge
                    if (wrapTitle) Text(title, style = style.copy(lineBreak = LineBreak.Heading))
                    else Text(title, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (!subtitle.isNullOrEmpty()) Text(subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                }
            }
            if (value.isNullOrEmpty()) {
                Words(Modifier.weight(1f))
            } else {
                val style = MaterialTheme.typography.bodyMedium.copy(fontSize = 13.5.sp)
                if (wrapTitle) {
                    // When a translated choice would crowd out its label, let it take the next line.
                    FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
                        Words(Modifier.padding(end = 10.dp))
                        Text(value, style = style, color = scheme.onSurfaceVariant)
                    }
                } else {
                    Words(Modifier.weight(1f))
                    Text(value, Modifier.padding(start = 10.dp), style = style, color = scheme.onSurfaceVariant, maxLines = 1)
                }
            }
            if (trailing != null) RowControls(links, trailing)
            if (chevron) Icon(
                Iconoir.NavArrowRight, null, Modifier.padding(start = 4.dp).size(20.dp), tint = scheme.onSurfaceVariant,
            )
        }
        if (divider) Hairline(startIndent = if (icon != null) GROUP_INSET * 2 + GROUP_ICON else GROUP_INSET)
    }
}

// String-backed fields use VisualTransformation to mask secrets without changing the stored text.
@Suppress("DEPRECATION")
@Composable
private fun fieldTransformation(masked: Boolean) =
    if (masked) remember { androidx.compose.ui.text.input.PasswordVisualTransformation() }
    else androidx.compose.ui.text.input.VisualTransformation.None

/**
 * A text field as a row of a group card: no box of its own, the card is it. With a [label], the label
 * stands on the left and what is typed on the right, or with [stacked] (for addresses and other long
 * values) the label is a quiet line above what is typed, and [placeholder] its example while empty;
 * without, what is typed fills the row. The hint is quiet ink
 * until something is typed; the caret is the accent. [modifier] is the field's own (its test tag).
 */
@Composable
fun GroupField(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    label: String? = null,
    stacked: Boolean = false,
    placeholder: String? = null,
    supporting: String? = null,
    minLines: Int = 1,
    divider: Boolean = true,
    enabled: Boolean = true,
    masked: Boolean = false,
    keyboardOptions: androidx.compose.foundation.text.KeyboardOptions = androidx.compose.foundation.text.KeyboardOptions.Default,
    autofocus: Boolean = false,
    onDone: (() -> Unit)? = null,
) {
    val scheme = MaterialTheme.colorScheme
    val beside = label != null && !stacked
    var focused by remember { mutableStateOf(false) }
    // A stacked field's label stands over it, empty or not; what it is empty shows is its example.
    val raised = stacked && label != null
    val hint = placeholder
    val align = if (beside) androidx.compose.ui.text.style.TextAlign.End else androidx.compose.ui.text.style.TextAlign.Start
    val style = MaterialTheme.typography.bodyLarge.copy(color = scheme.onSurface, textAlign = align)
    Column(Modifier.fillMaxWidth()) {
        // Keep the caller in control of every edit, including rejected input.
        @Suppress("DEPRECATION")
        androidx.compose.foundation.text.BasicTextField(
            value, onValueChange,
            modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }.keyboardOnSelect().then(if (autofocus) Modifier.takesFocus() else Modifier),
            enabled = enabled, singleLine = minLines == 1, minLines = minLines, textStyle = style,
            cursorBrush = androidx.compose.ui.graphics.SolidColor(scheme.primary),
            visualTransformation = fieldTransformation(masked),
            keyboardOptions = (if (onDone != null) keyboardOptions.copy(imeAction = androidx.compose.ui.text.input.ImeAction.Done) else keyboardOptions),
            keyboardActions = if (onDone != null) androidx.compose.foundation.text.KeyboardActions(onDone = { onDone() }) else androidx.compose.foundation.text.KeyboardActions.Default,
            decorationBox = { field ->
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = GROUP_INSET, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (beside) Text(label, Modifier.padding(end = 16.dp), style = MaterialTheme.typography.bodyLarge, maxLines = 1)
                    Column(Modifier.weight(1f)) {
                        if (raised) Text(label, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1)
                        Box(Modifier.fillMaxWidth(), contentAlignment = if (beside) Alignment.CenterEnd else Alignment.CenterStart) {
                            if (value.isEmpty() && hint != null) Text(
                                hint, Modifier.fillMaxWidth(), style = style.copy(color = scheme.onSurfaceVariant.copy(alpha = if (raised) 0.5f else 1f)), maxLines = 1,
                            )
                            field()
                        }
                    }
                }
            },
        )
        if (!supporting.isNullOrEmpty()) Text(
            supporting, Modifier.padding(start = GROUP_INSET, end = GROUP_INSET, bottom = 12.dp),
            style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant,
        )
        if (divider) Hairline(startIndent = GROUP_INSET)
    }
}

/** How far a list moves under a pinned head before the fade under the head is full, and how tall that fade is. */
internal val HEAD_FADE = 64.dp
internal val HEAD_EDGE = 18.dp

/**
 * A list under a pinned title: what scrolls up fades out into the page at the list's top rather than being
 * cut there, coming in over the list's first [HEAD_FADE] of scroll, so a list at rest is untouched.
 */
@Composable
fun Modifier.fadesUnderTitle(list: androidx.compose.foundation.lazy.LazyListState): Modifier =
    fadesUnderTitle(MaterialTheme.colorScheme.background) { if (list.firstVisibleItemIndex > 0) Float.MAX_VALUE else list.firstVisibleItemScrollOffset.toFloat() }

@Composable
fun Modifier.fadesUnderTitle(grid: androidx.compose.foundation.lazy.grid.LazyGridState): Modifier =
    fadesUnderTitle(MaterialTheme.colorScheme.background) { if (grid.firstVisibleItemIndex > 0) Float.MAX_VALUE else grid.firstVisibleItemScrollOffset.toFloat() }

@Composable
fun Modifier.fadesUnderTitle(scroll: androidx.compose.foundation.ScrollState, page: Color = MaterialTheme.colorScheme.background): Modifier =
    fadesUnderTitle(page) { scroll.value.toFloat() }

/** What scrolls on past the bottom of a column fades into [page] rather than being cut, while there is more below. */
fun Modifier.fadesAtFoot(scroll: androidx.compose.foundation.ScrollState, page: Color): Modifier = drawWithCache {
    val fade = HEAD_FADE.toPx()
    val edge = HEAD_EDGE.toPx()
    val top = size.height - edge
    val over = Brush.verticalGradient(0f to Color.Transparent, 1f to page, startY = top, endY = size.height)
    onDrawWithContent {
        drawContent()
        val shown = ((scroll.maxValue - scroll.value) / fade).coerceIn(0f, 1f)
        if (shown > 0f) drawRect(over, androidx.compose.ui.geometry.Offset(0f, top), Size(size.width, edge), alpha = shown)
    }
}

private fun Modifier.fadesUnderTitle(page: Color, scrolled: () -> Float) = drawWithCache {
    val fade = HEAD_FADE.toPx()
    val edge = HEAD_EDGE.toPx()
    val under = Brush.verticalGradient(0f to page, 1f to Color.Transparent, endY = edge)
    onDrawWithContent {
        drawContent()
        val shown = (scrolled() / fade).coerceIn(0f, 1f)
        if (shown > 0f) drawRect(under, size = Size(size.width, edge), alpha = shown)
    }
}

/** The name of a whole screen, the size Apple sets it: big, bold, sitting on the gutter. */
@Composable
fun LargeTitle(text: String, modifier: Modifier = Modifier, trailing: @Composable (RowScope.() -> Unit)? = null) {
    Row(
        modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.tight, top = 4.dp, bottom = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text, Modifier.weight(1f),
            style = titled(MaterialTheme.typography.headlineMedium.copy(fontSize = 31.sp)).atMost(1.5f),
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        trailing?.invoke(this)
    }
}

/** Small grey capitals under a title: "2019 · ALTERNATIVE · LOSSLESS". */
@Composable
fun Caption(text: String, modifier: Modifier = Modifier, align: TextAlign = TextAlign.Start, caps: Boolean = true) {
    if (text.isEmpty()) return
    // The page's quieter text colour, read while drawing (the player's page moves under it).
    val look = LocalLook.current
    LookText(
        if (caps) remember(text) { text.uppercase() } else text, { look.color(CoverLook.ON_VARIANT) }, modifier,
        style = MaterialTheme.typography.labelSmall, textAlign = align, maxLines = 2, overflow = TextOverflow.Ellipsis,
    )
}

/** How tall a page's [PillButton] stands. */
internal val ACTION_SIDE = 46.dp
/** How much of a [PillButton] or a page's Shuffle shows while it is not offered. */
internal const val NOT_OFFERED = 0.38f

// How strongly a tinted pill's plate takes its tint.
private const val TINT_PLATE = 0.12f

/**
 * The button the page is built around: a full pill, tinted with the page's accent. [prominent] is the
 * one the eye should land on (Play); the others sit on a translucent version of the same colour.
 * On a paper-white page the plates go darker so they do not wash out into the background - and the
 * darkening is continuous in the page's lightness, so a cross-fade onto white does not flip the
 * Play button black in one frame.
 */
@Composable
fun PillButton(
    text: String, icon: ImageVector?, onClick: () -> Unit, modifier: Modifier = Modifier,
    prominent: Boolean = false, enabled: Boolean = true, tint: Color? = null,
    /** Faded back: not offered, unless it is only waiting for its page to be read. */
    dimmed: Boolean = !enabled,
) {
    // The plates lean darker as the page gets paler, continuously (nori_look::dress): looked up. A [tint]
    // (stopping something) colors the words and a faint plate.
    val look = LocalLook.current
    val container = tint?.copy(alpha = TINT_PLATE) ?: look.color(if (prominent) CoverLook.PILL else CoverLook.PILL_PLATE)
    val content = tint ?: look.color(if (prominent) CoverLook.PILL_INK else CoverLook.TINT_INK)
    // Not offered now (nothing to give, busy): the plate fades back, as the tap that changed it asked.
    val shown by androidx.compose.animation.core.animateFloatAsState(if (dimmed) NOT_OFFERED else 1f, AppMotion.settle(), label = "pill")
    Surface(
        onClick = onClick, enabled = enabled, shape = PillShape, color = container, contentColor = content,
        modifier = modifier.heightIn(min = ACTION_SIDE).remoteRing(PillShape).graphicsLayer { alpha = shown },
    ) {
        Row(Modifier.padding(horizontal = 16.dp), Arrangement.Center, Alignment.CenterVertically) {
            if (icon != null) Icon(icon, null, Modifier.size(18.dp))
            Text(
                text, Modifier.padding(start = if (icon != null) 7.dp else 0.dp),
                style = MaterialTheme.typography.titleSmall.copy(fontSize = 15.sp).atMost(1.5f), maxLines = 1,
            )
        }
    }
}

/**
 * A short message on a pill lifted off the page (the chrome's slab, edge and shadow: it floats over
 * whatever is under it), its action in ink and its optional × quiet: the app's messages at the top and
 * the queue's undo at its foot. Colors are read while drawing, so a look cross-fading under it redraws it
 * without recomposing. [behind] sits under the words.
 */
@Composable
fun MessagePill(
    text: String, look: Look, modifier: Modifier = Modifier,
    maxLines: Int = 1, action: String? = null, actionEnabled: Boolean = true, onAction: () -> Unit = {},
    onDismiss: (() -> Unit)? = null, behind: @Composable androidx.compose.foundation.layout.BoxScope.() -> Unit = {},
) {
    val ink = ColorProducer { look.color(CoverLook.CHROME_CONTENT) }
    Box(
        modifier.drawBehind {
            val round = androidx.compose.ui.geometry.CornerRadius(size.height / 2)
            drawRoundRect(look.color(CoverLook.SURFACE_CONTAINER), cornerRadius = round)
            drawRoundRect(look.color(CoverLook.OUTLINE_VARIANT), cornerRadius = round, style = androidx.compose.ui.graphics.drawscope.Stroke(0.5.dp.toPx()))
        },
    ) {
        behind()
        Row(Modifier.padding(start = 18.dp, end = 4.dp).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            LookText(
                text, ink, Modifier.weight(1f, fill = false).padding(vertical = 10.dp),
                style = MaterialTheme.typography.bodyMedium, maxLines = maxLines, overflow = TextOverflow.Ellipsis,
            )
            if (action != null) LookTextAction(action, ink, onAction, enabled = actionEnabled)
            if (onDismiss != null) {
                IconButton(onDismiss) { LookIcon(Iconoir.Xmark, words(R.string.close), Modifier.size(20.dp)) { look.color(CoverLook.CHROME_CONTENT_75) } }
            } else if (action == null) {
                Spacer(Modifier.width(14.dp))
            }
        }
    }
}

/** A word that does something, in a look's [color] read while drawing: the undo pill's Undo, the queue's Clear. */
@Composable
fun LookTextAction(label: String, color: ColorProducer, onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true) {
    androidx.compose.material3.TextButton(onClick, modifier, enabled = enabled) {
        LookText(label, color, style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold), maxLines = 1)
    }
}

/** The app's own scheme under a page's [TintedTheme] (null outside one): sheets wear it wherever they open. */
val LocalAppScheme = androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.material3.ColorScheme?> { null }

/**
 * Dresses everything inside in the colours of one cover: the page colour becomes the surface, the
 * cover's accent becomes the primary, and text colours are chosen to read on it. Screens keep using
 * `MaterialTheme.colorScheme`, so nothing below needs to know where the colours came from.
 */
@Composable
fun TintedTheme(palette: PagePalette?, content: @Composable () -> Unit) {
    val base = MaterialTheme.colorScheme
    val scheme = androidx.compose.runtime.remember(palette, base) { palette?.let { base.dressedIn(it.fixed) } ?: base }
    MaterialTheme(colorScheme = scheme) {
        androidx.compose.runtime.CompositionLocalProvider(
            LocalAppScheme provides (LocalAppScheme.current ?: base),
            LocalContentColor provides scheme.onSurface,
            LocalPalette provides palette,
            LocalLook provides (palette?.fixed ?: LocalLook.current),
        ) { content() }
    }
}

/** This scheme with the page's roles put in from [l]. */
private fun androidx.compose.material3.ColorScheme.dressedIn(l: Look): androidx.compose.material3.ColorScheme {
    val on = l.color(CoverLook.ON)
    return copy(
        background = l.color(CoverLook.BACKGROUND), surface = l.color(CoverLook.BACKGROUND),
        onBackground = on, onSurface = on, onSurfaceVariant = l.color(CoverLook.ON_VARIANT),
        surfaceVariant = l.color(CoverLook.SURFACE_VARIANT),
        surfaceContainer = l.color(CoverLook.SURFACE_CONTAINER),
        surfaceContainerHigh = l.color(CoverLook.SURFACE_CONTAINER_HIGH),
        primary = l.color(CoverLook.ACCENT), onPrimary = l.color(CoverLook.ON_PRIMARY),
        secondaryContainer = l.color(CoverLook.SECONDARY_CONTAINER), onSecondaryContainer = on,
        outlineVariant = l.color(CoverLook.OUTLINE_VARIANT),
    )
}

/** Whether a page wants dark icons in the [status] bar at its top and among the [navigation] buttons at its foot. */
class BarIcons(val status: () -> Boolean, val navigation: () -> Boolean)

/**
 * Who the system bars' icons follow: the page or player that last came up and is still here, else the app.
 * Asked each time rather than remembered, so a theme changed under a page holds when that page goes.
 */
@androidx.compose.runtime.Stable
class StatusBarLooks {
    var app: Look? by mutableStateOf(null)
    val over = androidx.compose.runtime.mutableStateListOf<androidx.compose.runtime.State<BarIcons>>()
    val darkStatus: Boolean? get() = over.lastOrNull()?.value?.status?.invoke() ?: app?.wantsDarkIcons
    val darkNavigation: Boolean? get() = over.lastOrNull()?.value?.navigation?.invoke() ?: app?.wantsDarkIcons
}

val LocalStatusBarLooks = androidx.compose.runtime.staticCompositionLocalOf { StatusBarLooks() }

private val Look.wantsDarkIcons: Boolean get() = argb(CoverLook.STATUS_LIGHT) != 0

/** Keeps the window's status bar icons and navigation buttons on what [looks]' top one asks for (a light page gets dark icons), as it changes colour too. */
@Composable
fun StatusBarIconsFollow(looks: StatusBarLooks) {
    val view = androidx.compose.ui.platform.LocalView.current
    val controller = remember(view) {
        (view.context as? android.app.Activity)?.window?.let { androidx.core.view.WindowCompat.getInsetsController(it, view) }
    }
    // A turn or the system's day and night leave the activity up, and enableEdgeToEdge then puts back the icons it
    // started with: asked again after each.
    val turned = androidx.compose.ui.platform.LocalConfiguration.current
    LaunchedEffect(controller, looks, turned) {
        if (controller == null) return@LaunchedEffect
        androidx.compose.runtime.snapshotFlow { looks.darkStatus to looks.darkNavigation }.collect { (status, navigation) ->
            if (status != null) controller.isAppearanceLightStatusBars = status
            if (navigation != null) controller.isAppearanceLightNavigationBars = navigation
        }
    }
}

/** The system bars' icons follow [look] for as long as this is composed, the status bar's white while [overCover]: a cover is under them, shaded for white. */
@Composable
fun SystemBarIcons(look: Look, overCover: () -> Boolean = { false }) {
    val looks = LocalStatusBarLooks.current
    val mine = androidx.compose.runtime.rememberUpdatedState(BarIcons({ !overCover() && look.wantsDarkIcons }, { look.wantsDarkIcons }))
    androidx.compose.runtime.DisposableEffect(looks) {
        looks.over += mine
        onDispose { looks.over -= mine }
    }
}

/**
 * On a TV a text field's keyboard stays up only once select was pressed on it: it came up as the remote passed
 * through the field, took the remote's next presses and typed the key it had focused. Elsewhere nothing.
 */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
fun Modifier.keyboardOnSelect(): Modifier {
    if (!LocalTv.current) return this
    val keyboard = androidx.compose.ui.platform.LocalSoftwareKeyboardController.current
    val shown = androidx.compose.foundation.layout.WindowInsets.isImeVisible
    var focused by remember { mutableStateOf(false) }
    var selected by remember { mutableStateOf(false) }
    LaunchedEffect(focused, shown, selected) { if (focused && shown && !selected) keyboard?.hide() }
    return onFocusChanged { focused = it.isFocused; if (!it.isFocused) selected = false }.onPreviewKeyEvent { e ->
        if (e.key == androidx.compose.ui.input.key.Key.DirectionCenter || e.key == androidx.compose.ui.input.key.Key.Enter ||
            e.key == androidx.compose.ui.input.key.Key.NumPadEnter) selected = true
        false
    }
}

/**
 * A search or filter field as a capsule raised on the surface with a hairline edge, outlined in the accent
 * while it has the focus (until the keyboard is put away): an icon, and a clear button that only exists when there is something to clear.
 */
@Composable
fun SearchField(
    value: String, onValue: (String) -> Unit, placeholder: String, modifier: Modifier = Modifier,
    testTag: String? = null, autofocus: Boolean = false, focusKey: Any = Unit,
    /** The keyboard's Search key: what was typed is sent; the keyboard goes. */
    onSearch: (() -> Unit)? = null,
    /** A list bar's pill height (34 dp) and words, beside its other pills. */
    compact: Boolean = false,
) {
    val scheme = MaterialTheme.colorScheme
    var focused by remember { mutableStateOf(false) }
    val words = if (compact) MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp, fontWeight = FontWeight.Medium) else MaterialTheme.typography.bodyLarge
    // The keyboard put away (Back) ends the typing, so the accent edge goes with it. A remote's focus stays: let
    // go, it would land back on the field, and the keyboard with it.
    @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
    val typing = androidx.compose.foundation.layout.WindowInsets.isImeVisible
    val focusManager = androidx.compose.ui.platform.LocalFocusManager.current
    val input = androidx.compose.ui.platform.LocalInputModeManager.current
    val tv = LocalTv.current
    LaunchedEffect(typing) { if (!typing && focused && !tv && input.inputMode == androidx.compose.ui.input.InputMode.Touch) focusManager.clearFocus() }
    // On a TV the clear button hands the remote back to the field: it goes with the text, and the remote's focus with it.
    val field = remember { FocusRequester() }
    Surface(
        shape = PillShape, color = scheme.surfaceContainer, contentColor = scheme.onSurface, modifier = modifier.fillMaxWidth(),
        border = if (focused) androidx.compose.foundation.BorderStroke(HAIRLINE * 2, scheme.primary) else hairlineBorder(),
    ) {
        Row(Modifier.then(if (compact) Modifier.height(34.dp).padding(start = 12.dp, end = 4.dp) else Modifier.padding(horizontal = 14.dp, vertical = 2.dp)), verticalAlignment = Alignment.CenterVertically) {
            Icon(Iconoir.Search, null, Modifier.size(if (compact) 16.dp else 19.dp), tint = scheme.onSurfaceVariant)
            // The padding belongs to the box, not to the field: with it on the field the placeholder sat
            // at the top of the capsule while the typed text sat in the middle of it.
            Box(Modifier.weight(1f).padding(horizontal = if (compact) 6.dp else 8.dp, vertical = if (compact) 0.dp else 11.dp)) {
                if (value.isEmpty()) Text(placeholder, style = words, color = scheme.onSurfaceVariant, maxLines = 1)
                // Search and its clear button share the caller's query.
                @Suppress("DEPRECATION")
                androidx.compose.foundation.text.BasicTextField(
                    value, onValue, singleLine = true,
                    textStyle = words.copy(color = scheme.onSurface),
                    cursorBrush = androidx.compose.ui.graphics.SolidColor(scheme.primary),
                    keyboardOptions = (if (onSearch != null) androidx.compose.foundation.text.KeyboardOptions(imeAction = androidx.compose.ui.text.input.ImeAction.Search) else androidx.compose.foundation.text.KeyboardOptions.Default),
                    // On a TV the remote goes on down to what was found: let go, its next press landed at the
                    // screen's top left (the mini player), and down from there back in the field, keyboard and all.
                    keyboardActions = androidx.compose.foundation.text.KeyboardActions(onSearch = onSearch?.let { { it(); if (!tv || !focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)) focusManager.clearFocus() } }),
                    modifier = Modifier.fillMaxWidth().focusRequester(field).onFocusChanged { focused = it.isFocused }.keyboardOnSelect()
                        .then(if (testTag != null) Modifier.testTag(testTag) else Modifier)
                        // Asked for by hand: opening search focuses the field so the keyboard is already there.
                        .then(if (autofocus) Modifier.takesFocus(focusKey) else Modifier),
                )
            }
            if (value.isNotEmpty() && !compact) androidx.compose.material3.IconButton({ onValue(""); if (tv) field.take() }, Modifier.size(28.dp)) {
                Icon(Iconoir.Xmark, say.clear, Modifier.size(17.dp), tint = scheme.onSurfaceVariant)
            }
        }
    }
}

/** Keep the mark close to the label without shrinking its touch target. */
internal fun DrawScope.selectionLine(color: Color, left: Float, width: Float, centerY: Float = center.y) {
    if (width <= 0.5f) return
    val h = 2.dp.toPx()
    val top = minOf(size.height - h, centerY + 10.sp.toPx())
    drawRoundRect(color, Offset(left, top), Size(width, h), androidx.compose.ui.geometry.CornerRadius(1.dp.toPx()))
}

/**
 * Measures each choice's label bounds relative to its container so a single accent underline
 * glides smoothly from the old choice to the new one, across one row or a wrapped grid.
 */
internal class SlidingUnderlineState {
    private var host: androidx.compose.ui.layout.LayoutCoordinates? = null
    private val labels = HashMap<Int, androidx.compose.ui.layout.LayoutCoordinates>()
    val targets = androidx.compose.runtime.mutableStateMapOf<Int, androidx.compose.ui.geometry.Rect>()

    private fun update(index: Int, coords: androidx.compose.ui.layout.LayoutCoordinates) {
        val container = host ?: return
        if (!container.isAttached || !coords.isAttached) return
        val topLeft = container.localPositionOf(coords, Offset.Zero)
        val next = androidx.compose.ui.geometry.Rect(
            topLeft.x, topLeft.y,
            topLeft.x + coords.size.width.toFloat(),
            topLeft.y + coords.size.height.toFloat(),
        )
        if (targets[index] != next) targets[index] = next
    }

    fun placeHost(coords: androidx.compose.ui.layout.LayoutCoordinates) {
        host = coords
        labels.forEach { (i, c) -> update(i, c) }
    }

    fun placeLabel(index: Int, coords: androidx.compose.ui.layout.LayoutCoordinates) {
        labels[index] = coords
        update(index, coords)
    }
}

@Composable
internal fun Modifier.slidingUnderline(state: SlidingUnderlineState, active: Int): Modifier {
    val target = state.targets[active]
    val rect = target?.let { androidx.compose.animation.core.animateRectAsState(it, AppMotion.move(), label = "choice line") }
    val accent = MaterialTheme.colorScheme.primary
    return this
        .onGloballyPositioned(state::placeHost)
        .drawBehind {
            val r = rect?.value ?: return@drawBehind
            selectionLine(accent, r.left, r.width, centerY = r.center.y)
        }
}

/** A count rolling to its new value, by [AppMotion]'s rules: with movement made direct, a fade. */
private fun countRoll(): androidx.compose.animation.ContentTransform {
    val come = AppMotion.appear()
    val go = AppMotion.vanish()
    val size = androidx.compose.animation.SizeTransform(clip = false)
    return if (AppMotion.reduce) androidx.compose.animation.ContentTransform(come, go, sizeTransform = size) else androidx.compose.animation.ContentTransform(
        androidx.compose.animation.slideInVertically(AppMotion.move()) { it / 2 } + come,
        androidx.compose.animation.slideOutVertically(AppMotion.move()) { -it / 2 } + go,
        sizeTransform = size,
    )
}

/** A single underline travels with the selected label, in the same scrolling coordinates as the words. */
@Composable
fun SectionStrip(
    labels: List<String>, active: Int, modifier: Modifier = Modifier,
    count: (Int) -> Int? = { null }, tabModifier: (Int) -> Modifier = { Modifier },
    // Whether a tab's count is only what was read so far ("20+"): a search's server never says how many in all.
    more: (Int) -> Boolean = { false },
    onClick: (Int) -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val scroll = rememberScrollState()
    val edges = remember(labels) { androidx.compose.runtime.mutableStateMapOf<Int, IntOffset>() }
    val target = edges[active]
    val line = target?.let { androidx.compose.animation.core.animateIntOffsetAsState(it, AppMotion.move(), label = "section") }
    val accent = scheme.primary
    val inset = with(androidx.compose.ui.platform.LocalDensity.current) { Space.gutter.roundToPx() }
    val padPx = with(androidx.compose.ui.platform.LocalDensity.current) { 8.dp.roundToPx() }
    LaunchedEffect(target, scroll.viewportSize) {
        if (target == null || scroll.viewportSize <= 0) return@LaunchedEffect
        val left = target.x - inset
        val right = target.y + inset - scroll.viewportSize
        val next = scroll.value.coerceIn(minOf(left, right), left)
        if (next != scroll.value) scroll.animateScrollTo(next, AppMotion.move())
    }
    Row(
        modifier.fillMaxWidth().remoteRestores().horizontalScroll(scroll).drawBehind {
            val (left, right) = line?.value ?: return@drawBehind
            selectionLine(accent, left.toFloat(), (right - left).toFloat())
        },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Spacer(Modifier.width(Space.gutter - 8.dp + LocalPageStart.current))
        labels.forEachIndexed { index, label ->
            val selectedTab = active == index
            val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
            val color = androidx.compose.animation.animateColorAsState(
                if (selectedTab) scheme.onSurface else scheme.onSurfaceVariant, AppMotion.fadeIn(), label = "section ink",
            )
            Row(
                tabModifier(index).remoteRing(PillShape).semantics { selected = selectedTab }
                    .clickable(interactionSource = press, indication = null, role = androidx.compose.ui.semantics.Role.Tab) { onClick(index) }
                    .heightIn(min = 40.dp).onPlaced {
                        val left = it.positionInParent().x.toInt()
                        edges[index] = IntOffset(left + padPx, left + it.size.width - padPx)
                    }.padding(horizontal = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(label, color = color.value,
                    style = MaterialTheme.typography.labelLarge.copy(fontSize = 15.sp, fontWeight = FontWeight.SemiBold), maxLines = 1)
                count(index)?.let { n ->
                    // A count that changes rolls: the new one comes up from below as the old one rises and fades.
                    androidx.compose.animation.AnimatedContent(
                        if (more(index)) "$n+" else n.toString(), Modifier.padding(start = 5.dp),
                        transitionSpec = { countRoll() }, label = "tab count",
                    ) { shown ->
                        Text(shown, color = if (selectedTab) accent else scheme.onSurfaceVariant, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                    }
                }
            }
            if (index < labels.lastIndex) Spacer(Modifier.width(4.dp))
        }
        Spacer(Modifier.width(Space.gutter - 8.dp + LocalPageEnd.current))
    }
}

/** How far a [Chip]'s words stand from its sides. */
internal val CHIP_SIDE_PADDING = 14.dp

/**
 * A single choice or independent toggle, underlined in the accent while selected.
 * When a parent draws one travelling underline across a group, pass [drawUnderline] = false
 * and report label bounds through [onLabelPlaced].
 */
@Composable
fun Chip(
    label: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    sidePadding: Dp = CHIP_SIDE_PADDING,
    drawUnderline: Boolean = true,
    onLabelPlaced: ((androidx.compose.ui.layout.LayoutCoordinates) -> Unit)? = null,
    onClick: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val textColor by androidx.compose.animation.animateColorAsState(
        if (selected) scheme.onSurface else scheme.onSurfaceVariant, AppMotion.fadeIn(), label = "chip ink",
    )
    // Independent toggles animate their own underline in and out; single-choice groups share one.
    val underlineProgress by androidx.compose.animation.core.animateFloatAsState(
        if (selected && drawUnderline) 1f else 0f, AppMotion.move(), label = "chip line",
    )
    val accent = scheme.primary
    Box(
        modifier
            .remoteRing(PillShape)
            .clip(PillShape)
            .focusShown(press, scheme.onSurface)
            .semantics { this.selected = selected }
            .clickable(interactionSource = press, indication = null, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
            .height(34.dp)
            .padding(horizontal = sidePadding),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            Modifier
                .then(if (onLabelPlaced != null) Modifier.onGloballyPositioned(onLabelPlaced) else Modifier)
                .drawBehind {
                    val p = underlineProgress
                    if (p > 0.01f) {
                        val w = size.width * p
                        selectionLine(accent.copy(alpha = p), (size.width - w) / 2f, w)
                    }
                }
                .padding(vertical = 3.dp),
            color = textColor,
            style = MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp, fontWeight = FontWeight.Medium),
            maxLines = 1,
        )
    }
}

/**
 * A slider drawn rather than assembled: a rounded track, a fill and a dot. Material's Slider brings a
 * ripple, a state layer and a value label, which on a screen of ten equalizer bands reads as ten
 * widgets instead of one curve - and costs a layer each. [centred] fills outwards from zero, which is
 * what a gain control should look like.
 */
@Composable
fun NoriSlider(
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    onChange: (Float) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    centred: Boolean = false,
    /** How far a remote's left or right moves it; a twentieth of the range when not given. */
    step: Float? = null,
    insetThumb: Boolean = false,
) {
    val scheme = MaterialTheme.colorScheme
    val track = scheme.onSurface.copy(alpha = if (enabled) 0.16f else 0.07f)
    val fill = if (enabled) scheme.onSurface else scheme.onSurface.copy(alpha = 0.25f)
    val knob = if (enabled) Color.White else Color(0xFFBDBDBD)
    val span = (range.endInclusive - range.start).takeIf { it > 0f } ?: 1f
    val fraction = ((value - range.start) / span).coerceIn(0f, 1f)
    // Keep the thumb inside the row and map touches to the same travel as its center.
    val r = with(androidx.compose.ui.platform.LocalDensity.current) { 14.dp.toPx() }
    val inset = if (insetThumb) r else 0f
    val pick: (Float, Float) -> Unit = { x, w ->
        val travel = w - 2 * inset
        if (travel > 0f) onChange(range.start + ((x - inset) / travel).coerceIn(0f, 1f) * span)
    }
    // On a TV the remote stops on it and moves it with left and right, its knob ringed; nothing else could reach it.
    val tv = LocalTv.current
    var focused by remember { mutableStateOf(false) }
    val ring = scheme.onSurface
    Box(
        modifier.fillMaxWidth().height(40.dp)
            .then(if (tv) Modifier.onFocusChanged { focused = it.isFocused }.onKeyEvent { e ->
                val by = when (e.key) {
                    androidx.compose.ui.input.key.Key.DirectionLeft -> -(step ?: (span / 20f))
                    androidx.compose.ui.input.key.Key.DirectionRight -> step ?: (span / 20f)
                    else -> return@onKeyEvent false
                }
                if (e.type == androidx.compose.ui.input.key.KeyEventType.KeyDown) onChange((value + by).coerceIn(range.start, range.endInclusive))
                true
            }.focusable(enabled) else Modifier)
            .pointerInput(enabled, range, inset) {
                if (!enabled) return@pointerInput
                detectHorizontalDragGestures(
                    onDragStart = { pick(it.x, size.width.toFloat()) },
                ) { change, _ -> pick(change.position.x, size.width.toFloat()) }
            }
            .pointerInput(enabled, range, inset) {
                if (!enabled) return@pointerInput
                detectTapGestures { pick(it.x, size.width.toFloat()) }
            }
            .drawBehind {
                // UISlider's proportions: a 4 pt track and a 28 pt white knob sitting on a soft shadow.
                // The old 6 dp track with a 17 dp grey knob was Material's shape in Apple's colours.
                val h = 4.dp.toPx()
                val y = (size.height - h) / 2f
                val radius = androidx.compose.ui.geometry.CornerRadius(h / 2f, h / 2f)
                drawRoundRect(track, androidx.compose.ui.geometry.Offset(0f, y), androidx.compose.ui.geometry.Size(size.width, h), radius)
                val travel = (size.width - 2 * inset).coerceAtLeast(0f)
                val from = if (centred) inset + travel * ((0f - range.start) / span).coerceIn(0f, 1f) else 0f
                val to = inset + travel * fraction
                drawRoundRect(
                    fill, androidx.compose.ui.geometry.Offset(minOf(from, to), y),
                    androidx.compose.ui.geometry.Size(kotlin.math.abs(to - from), h), radius,
                )
                val cx = to.coerceIn(r, (size.width - r).coerceAtLeast(r))
                drawCircle(Color.Black.copy(alpha = if (enabled) 0.18f else 0.08f), r + 1.dp.toPx(), androidx.compose.ui.geometry.Offset(cx, size.height / 2f + 1.5f.dp.toPx()))
                drawCircle(knob, r, androidx.compose.ui.geometry.Offset(cx, size.height / 2f))
                if (focused) drawCircle(
                    ring, r + REMOTE_RING_GAP.toPx() + REMOTE_RING.toPx() / 2, androidx.compose.ui.geometry.Offset(cx, size.height / 2f),
                    style = androidx.compose.ui.graphics.drawscope.Stroke(REMOTE_RING.toPx()),
                )
            },
    )
}

/** On a TV, a clickable row and the controls it holds ([remoteRow]). */
class RowLinks {
    internal val row = FocusRequester()
    internal val inside = FocusRequester()
}

/** On a TV, the links for a clickable row holding controls of its own (a ⋯, a ×); null elsewhere. */
@Composable
fun rememberRowLinks(): RowLinks? = if (LocalTv.current) remember { RowLinks() } else null

/**
 * On a TV right from the row goes into its controls ([remoteRowControls]) and left off them back to the row: a
 * remote's search never goes from a row into what it holds, so they were out of reach. On the row before its click;
 * [into] false while it shows none.
 */
fun Modifier.remoteRow(links: RowLinks?, into: Boolean = true): Modifier =
    if (links == null) this else focusRequester(links.row).focusProperties { if (into) right = links.inside }

/** Round the controls inside a [remoteRow]. */
fun Modifier.remoteRowControls(links: RowLinks?): Modifier = if (links == null) this else focusRequester(links.inside).focusProperties {
    onExit = { if (requestedFocusDirection == androidx.compose.ui.focus.FocusDirection.Left && links.row.take()) cancelFocusChange() }
}.focusGroup()

/** A row's own controls, kept together for the remote on a TV ([remoteRowControls]); elsewhere just [content]. */
@Composable
fun RowScope.RowControls(links: RowLinks?, content: @Composable RowScope.() -> Unit) {
    if (links == null) content() else Row(Modifier.remoteRowControls(links), verticalAlignment = Alignment.CenterVertically, content = content)
}

/**
 * On a TV, a list hands the remote back to the item it was on when focus comes back into it (Back from the album
 * opened from a shelf lands on that album, not on whatever the list would start on). Elsewhere nothing.
 */
@Composable
fun Modifier.remoteRestores(): Modifier = if (LocalTv.current) focusRestorer() else this

/**
 * On a TV, a page drawn over the app (the first run's) keeps the remote's focus inside it: the app opening
 * under it took the focus first, and the remote walked the hidden page while the one shown took no press.
 * Elsewhere nothing.
 */
@Composable
fun Modifier.keepsRemote(): Modifier {
    if (!LocalTv.current) return this
    return focusProperties { onExit = { cancelFocusChange() } }.focusGroup()
}

/**
 * On a TV, the remote's focus lands on this (or the first control inside it) once it is placed, again when
 * [key] changes, and when the input turns to keys: where a page over the app starts. In touch mode a control
 * takes no focus, so a page that came in on a touch (a tap on Connect) gets it on the remote's first press.
 * Elsewhere nothing (a touch focuses nothing).
 */
@Composable
fun Modifier.takesRemote(key: Any = Unit): Modifier {
    if (!LocalTv.current) return this
    val focus = remember { FocusRequester() }
    var placed by remember { mutableStateOf(false) }
    val keys = androidx.compose.ui.platform.LocalInputModeManager.current.inputMode == androidx.compose.ui.input.InputMode.Keyboard
    LaunchedEffect(key, placed, keys) {
        if (!placed || !keys) return@LaunchedEffect
        // A frame on, once a page coming in has its controls attached.
        androidx.compose.runtime.withFrameNanos { }
        focus.take()
    }
    return focusRequester(focus).onPlaced { placed = true }
}

/**
 * A page with its one [action] at its foot. On a phone [content] scrolls under the action; on a TV the action
 * stands below it instead: under the action the scrolling page was one focus group around it, so the
 * remote's up from the action skipped every row, and a TV's short screen hid the last rows behind it.
 * [reserveAction] also keeps a phone's last controls clear of the button on a long page.
 * [action] is given where it goes.
 */
@Composable
fun ActionPage(modifier: Modifier = Modifier, reserveAction: Boolean = false, content: @Composable ColumnScope.() -> Unit, action: @Composable (Modifier) -> Unit) {
    if (LocalTv.current || reserveAction) Column(modifier.fillMaxSize()) {
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()), content = content)
        action(Modifier.fillMaxWidth())
    } else Box(modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 96.dp), content = content)
        action(Modifier.align(Alignment.BottomCenter).fillMaxWidth())
    }
}

/**
 * The focus, keyboard up, once the field this is on is placed, and again when [key] changes: the one
 * field a page or a dialog asks for.
 */
@Composable
fun Modifier.takesFocus(key: Any = Unit): Modifier {
    val focus = remember { FocusRequester() }
    val keyboard = androidx.compose.ui.platform.LocalSoftwareKeyboardController.current
    // A focus request needs the field's node attached, which it is once the field is placed.
    var placed by remember { mutableStateOf(false) }
    LaunchedEffect(key, placed) {
        if (!placed) return@LaunchedEffect
        focus.take()
        // Focus alone does not raise the keyboard when it lands before the window is ready.
        keyboard?.show()
    }
    return focusRequester(focus).onPlaced { placed = true }
}

/**
 * A form field with the app's corners and no hard outline: a soft filled capsule-ish box, the way a
 * settings form looks on iOS. It keeps Material's text field underneath, so labels, password masking
 * and keyboard options all behave exactly as before - only the frame changes.
 */
@Composable
fun FormField(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    label: @Composable (() -> Unit)? = null,
    placeholder: @Composable (() -> Unit)? = null,
    supportingText: @Composable (() -> Unit)? = null,
    singleLine: Boolean = false,
    minLines: Int = 1,
    maxLines: Int = Int.MAX_VALUE,
    masked: Boolean = false,
    keyboardOptions: androidx.compose.foundation.text.KeyboardOptions = androidx.compose.foundation.text.KeyboardOptions.Default,
    /** Takes the focus, keyboard up, once it is placed: the one field a dialog asks for. */
    autofocus: Boolean = false,
    /** What the keyboard's Done key does: the dialog's own action. */
    onDone: (() -> Unit)? = null,
) {
    val scheme = MaterialTheme.colorScheme
    val filled = LocalLook.current.color(CoverLook.FORM)
    androidx.compose.material3.OutlinedTextField(
        value, onValueChange, modifier.keyboardOnSelect().then(if (autofocus) Modifier.takesFocus() else Modifier),
        label = label, placeholder = placeholder, supportingText = supportingText,
        singleLine = singleLine, minLines = minLines, maxLines = maxLines,
        visualTransformation = fieldTransformation(masked),
        keyboardOptions = (if (onDone != null) keyboardOptions.copy(imeAction = androidx.compose.ui.text.input.ImeAction.Done) else keyboardOptions),
        keyboardActions = if (onDone != null) androidx.compose.foundation.text.KeyboardActions(onDone = { onDone() }) else androidx.compose.foundation.text.KeyboardActions.Default,
        shape = CardShape,
        colors = androidx.compose.material3.OutlinedTextFieldDefaults.colors(
            focusedContainerColor = filled, unfocusedContainerColor = filled,
            focusedBorderColor = scheme.primary.copy(alpha = 0.6f),
            unfocusedBorderColor = Color.Transparent,
        ),
    )
}

/**
 * The list row every screen shares: something on the left (a picture, or a few characters such as a
 * rank), a title and maybe a second line, a value or a chevron on the right, and a hairline that starts
 * where the text does. Without [onClick] it only says something.
 */
@Composable
fun NavRow(
    title: String,
    onClick: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    trailing: String? = null,
    leading: (@Composable () -> Unit)? = null,
    leadingText: String? = null,
    chevron: Boolean = false,
    divider: Boolean = true,
    /** How many lines the subtitle may take. */
    subtitleLines: Int = 1,
    /** A mark leading the subtitle (a pinned item's pin), as the cloud leads a provider's line. */
    subtitleLead: (@Composable () -> Unit)? = null,
    action: (@Composable RowScope.() -> Unit)? = null,
    /** The touch room [action] leaves past its glyph or word, which ends on the gutter as a song row's ⋯ does. */
    actionInset: Dp = 10.dp,
    onLongClick: (() -> Unit)? = null,
    /** What it names is playing: its title in the accent, as a playing song's. */
    lit: Boolean = false,
) {
    val scheme = MaterialTheme.colorScheme
    val links = if (onClick != null && action != null) rememberRowLinks() else null
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().remoteRow(links).then(if (onClick != null) Modifier.secondaryClick(onLongClick).combinedClickable(onClick = onClick, onLongClick = onLongClick) else Modifier)
                .padding(start = Space.gutter, end = if (action != null) Space.gutter - actionInset else Space.gutter, top = 11.dp, bottom = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (leading != null) { leading(); Spacer(Modifier.size(12.dp)) }
            if (leadingText != null) Text(leadingText, Modifier.width(LEADING_TEXT), style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant)
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.bodyLarge, color = if (lit) scheme.primary else Color.Unspecified, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!subtitle.isNullOrEmpty()) Row(verticalAlignment = Alignment.CenterVertically) {
                    subtitleLead?.invoke()
                    Text(
                        subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant,
                        maxLines = subtitleLines, overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            if (!trailing.isNullOrEmpty()) Text(
                trailing, Modifier.padding(start = 10.dp), style = MaterialTheme.typography.bodyMedium,
                color = scheme.onSurfaceVariant,
            )
            if (action != null) RowControls(links, action)
            if (chevron) Icon(
                Iconoir.NavArrowRight, null,
                Modifier.padding(start = 6.dp).size(19.dp), tint = scheme.onSurfaceVariant.copy(alpha = 0.7f),
            )
        }
        if (divider) Hairline(startIndent = Space.gutter + when { leading != null -> 60.dp; leadingText != null -> LEADING_TEXT; else -> 0.dp }, endIndent = Space.gutter)
    }
}

/** The width a row's leading characters (a rank) stand in. */
private val LEADING_TEXT = 28.dp

/** A word in ink that does something when tapped: a dialog's buttons, a row's "Edit". [destructive] is in the error color. */
@Composable
fun TextAction(label: String, onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, destructive: Boolean = false) {
    val scheme = MaterialTheme.colorScheme
    androidx.compose.material3.TextButton(
        onClick, modifier, enabled = enabled,
        colors = androidx.compose.material3.ButtonDefaults.textButtonColors(contentColor = if (destructive) scheme.error else scheme.onSurface),
    ) { Text(label) }
}

/** A row that does something rather than going somewhere: "New playlist", "Import M3U…". */
@Composable
fun ActionRow(title: String, icon: ImageVector, onClick: () -> Unit, divider: Boolean = true) {
    Column {
        Row(
            Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = Space.gutter, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurface)
            Text(title, Modifier.padding(start = 12.dp), style = MaterialTheme.typography.bodyLarge)
        }
        if (divider) Hairline(startIndent = Space.gutter + 32.dp, endIndent = Space.gutter)
    }
}

/**
 * A bare glyph that does something: the small actions either side of a page's Play pill. No plate: the
 * glyph is in the page's ink, and in its accent while [lit] (Shuffle while shuffle is on, a stamped seal).
 * [quiet] draws it in the page's quieter ink. It keeps its full strength while disabled: a washed-out Shuffle looked absent while Play was not yet
 * tappable. [iconModifier] reaches the glyph alone, for an animation of it.
 */
@Composable
fun GlyphButton(
    icon: ImageVector, description: String, modifier: Modifier = Modifier,
    enabled: Boolean = true, lit: Boolean = false, quiet: Boolean = false, iconModifier: Modifier = Modifier,
    iconSize: Dp = 24.dp, onClick: () -> Unit,
) {
    val look = LocalLook.current
    Box(
        modifier.size(GLYPH_TARGET).clickable(
            enabled = enabled, role = androidx.compose.ui.semantics.Role.Button, interactionSource = null,
            indication = androidx.compose.material3.ripple(bounded = false, radius = GLYPH_TARGET / 2), onClick = onClick,
        ),
        Alignment.Center,
    ) {
        LookIcon(icon, description, Modifier.size(iconSize).then(iconModifier)) { look.color(if (lit) CoverLook.ACCENT else if (quiet) CoverLook.ON_VARIANT else CoverLook.ON) }
    }
}

/**
 * A favorite's seal being stamped down by a tap ([down]): it lands from half as big again and settles,
 * with a firm tap under the finger. Taken off, it goes at once, and a seal that comes or goes by itself
 * (another song, another device) is simply drawn.
 */
@androidx.compose.runtime.Stable
class Stamp(private val scope: kotlinx.coroutines.CoroutineScope, private val haptics: androidx.compose.ui.hapticfeedback.HapticFeedback, private val plain: Boolean) {
    val scale = androidx.compose.animation.core.Animatable(1f)

    fun down() {
        haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.Confirm)
        if (plain) return
        scope.launch {
            scale.snapTo(1.5f)
            scale.animateTo(1f, androidx.compose.animation.core.spring(dampingRatio = 0.5f, stiffness = 700f))
        }
    }
}

@Composable
fun rememberStamp(): Stamp {
    val scope = rememberCoroutineScope()
    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
    val plain = AppMotion.reduce
    return remember(scope, haptics, plain) { Stamp(scope, haptics, plain) }
}

/** A favorite's seal ([Kanji.Sealed]), a tap away from being stamped or taken off; [tint] when it is one, [muted] its outline when not. */
@Composable
fun FavoriteSeal(
    starred: Boolean,
    modifier: Modifier = Modifier,
    size: Dp = 22.dp,
    tint: Color = MaterialTheme.colorScheme.primary,
    muted: Color = LocalContentColor.current.copy(alpha = 0.75f),
    onClick: () -> Unit,
) {
    val stamp = rememberStamp()
    IconButton({ if (!starred) stamp.down(); onClick() }, modifier) {
        Icon(
            if (starred) Kanji.Sealed else Kanji.Seal,
            if (starred) say.removeFromFavourites else say.addToFavourites,
            Modifier.size(size).graphicsLayer { scaleX = stamp.scale.value; scaleY = stamp.scale.value },
            tint = if (starred) tint else muted,
        )
    }
}

/** Favorite as a [GlyphButton], the seal in the page's accent when it is one, stamped as [FavoriteSeal] is. */
@Composable
fun FavoriteButton(starred: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val stamp = rememberStamp()
    GlyphButton(
        if (starred) Kanji.Sealed else Kanji.Seal,
        if (starred) say.removeFromFavourites else say.favourite,
        modifier, lit = starred,
        iconModifier = Modifier.graphicsLayer { scaleX = stamp.scale.value; scaleY = stamp.scale.value },
        onClick = { if (!starred) stamp.down(); onClick() },
    )
}

/** The ⋯ that holds whatever did not fit beside a page's Play button. */
@Composable
fun MoreButton(items: List<Pair<String, () -> Unit>>, modifier: Modifier = Modifier, iconSize: Dp = 24.dp, quiet: Boolean = false) {
    var open by rememberKept { false }
    Box(modifier) {
        GlyphButton(Iconoir.MoreHoriz, say.more, iconSize = iconSize, quiet = quiet) { open = true }
        NoriPopover(open, { open = false }) {
            items.forEach { (label, action) -> PopoverItem(label) { action(); open = false } }
        }
    }
}


/**
 * The E-ink motion, provided once by App: the player redraws only when something changes (a song, play
 * or pause, a seek, a touch, the next line of lyrics), so its seek bar and playing bars do not run on their own.
 */
val LocalEinkScreen = androidx.compose.runtime.compositionLocalOf { false }

/** How much room a [GlyphButton] takes for a finger. */
internal val GLYPH_TARGET = 48.dp



/**
 * A switch drawn the way iOS draws one: UISwitch's 51 by 31 pt track and a 27 pt white thumb on a
 * soft shadow, the track filling with the page's accent when on. Material's switch - a thin outlined
 * pill whose thumb grows when it is on - was the most Android-looking thing left in settings.
 *
 * The thumb slides when it is tapped, which is the one kind of motion this app allows: something the
 * user touched, answering. Nothing moves otherwise.
 *
 * With no [onCheckedChange] it only shows the state: the row it sits in takes the tap, and a remote's focus.
 */
@Composable
fun NoriSwitch(checked: Boolean, onCheckedChange: ((Boolean) -> Unit)?, modifier: Modifier = Modifier, enabled: Boolean = true) {
    val scheme = MaterialTheme.colorScheme
    val t by androidx.compose.animation.core.animateFloatAsState(
        if (checked) 1f else 0f, AppMotion.settle(), label = "switch",
    )
    // The season's color for what is on, not its accent: the accent is kept for the one current thing.
    val on = scheme.secondary
    val off = LocalLook.current.color(CoverLook.SWITCH_OFF)
    val track = androidx.compose.ui.graphics.lerp(off, on, t).let { if (enabled) it else it.copy(alpha = 0.4f) }
    // The thumb is white, except over a near-white track (the monochrome theme's), where it would vanish.
    val thumb = when {
        !enabled -> Color(0xFFE0E0E0)
        on.luminance() > 0.8f -> androidx.compose.ui.graphics.lerp(Color.White, scheme.onSecondary, t)
        else -> Color.White
    }
    val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    Box(
        modifier.size(width = 51.dp, height = 31.dp)
            .then(
                if (onCheckedChange != null) Modifier.clickable(
                    enabled = enabled,
                    interactionSource = press,
                    indication = null,
                ) { onCheckedChange(!checked) } else Modifier,
            )
            .semantics { role = androidx.compose.ui.semantics.Role.Switch; toggleableState = androidx.compose.ui.state.ToggleableState(checked) }
            .drawBehind {
                val h = size.height
                drawRoundRect(track, cornerRadius = androidx.compose.ui.geometry.CornerRadius(h / 2f, h / 2f))
                val r = 13.5f.dp.toPx()
                val pad = 2.dp.toPx()
                val cx = pad + r + (size.width - 2 * (pad + r)) * t
                drawCircle(Color.Black.copy(alpha = 0.16f), r + 0.5f.dp.toPx(), androidx.compose.ui.geometry.Offset(cx, h / 2f + 1.dp.toPx()))
                drawCircle(thumb, r, androidx.compose.ui.geometry.Offset(cx, h / 2f))
            }
            .clip(PillShape).focusShown(press, scheme.onSurface),
    )
}

/** A decibel figure with its sign, one decimal, never "-0.0" (nori-core's `fmt::signed_db`). */
fun signedDb(db: Float): String = dev.nori.music.text.Fmt.signedDb(db)

/**
 * A menu dropped from what opened it: raised on the surface with a hairline edge and the tile's corners,
 * no shadow. Its rows are [PopoverItem]s.
 */
@Composable
fun NoriPopover(
    expanded: Boolean, onDismissRequest: () -> Unit, modifier: Modifier = Modifier,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) {
    androidx.compose.material3.DropdownMenu(
        expanded, onDismissRequest, modifier,
        shape = TileShape, containerColor = MaterialTheme.colorScheme.surfaceContainer,
        tonalElevation = 0.dp, shadowElevation = 0.dp, border = hairlineBorder(), content = content,
    )
}

/** A row of a [NoriPopover]; the [chosen] one is marked with a quiet check. */
@Composable
fun PopoverItem(label: String, chosen: Boolean = false, icon: ImageVector? = null, onClick: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().widthIn(min = 160.dp, max = 280.dp).heightIn(min = 44.dp)
            .clickable(onClick = onClick).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(icon, null, Modifier.padding(end = Space.tight).size(GROUP_ICON), tint = scheme.onSurfaceVariant)
        Text(label, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = scheme.onSurface, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (chosen) Icon(Iconoir.Check, say.chosen, Modifier.padding(start = 12.dp).size(18.dp), tint = scheme.onSurfaceVariant)
    }
}


/**
 * Something is on its way: three dots breathing one after another, the mark Apple's lyrics show for an
 * instrumental break. Quiet on purpose - it says "coming", not "look at me". It stays invisible for the
 * first quarter-second, so anything that arrives quickly never shows a loader at all, and then fades
 * in rather than appearing. Only animates while it is on screen; with reduce motion it holds still.
 */
@Composable
fun LoadingDots(modifier: Modifier = Modifier, dot: androidx.compose.ui.unit.Dp = 7.dp, color: Color = Color.Unspecified) {
    // The page's text colour, read while drawing: a page changing colour under it only redraws the dots.
    val look = LocalLook.current
    val plain = AppMotion.reduce
    val appear = remember { androidx.compose.animation.core.Animatable(0f) }
    LaunchedEffect(Unit) {
        kotlinx.coroutines.delay(stage.quickLoadMs)
        appear.animateTo(1f, AppMotion.fadeIn())
    }
    val phase = if (plain) null else rememberLoop(1300)
    androidx.compose.foundation.Canvas(modifier.size(dot * 4.4f, dot).graphicsLayer { alpha = appear.value }) {
        if (appear.value == 0f) return@Canvas
        val r = size.height / 2f
        val gap = (size.width - size.height * 3f) / 2f
        val ink = if (color.isSpecified) color else look.color(dev.nori.music.look.CoverLook.ON)
        for (i in 0..2) {
            // Each dot swells and brightens in turn, a third of a cycle behind the one before it.
            val t = phase?.value?.let { ((it - i / 3f) % 1f + 1f) % 1f } ?: 0.5f
            val pulse = 0.5f - 0.5f * kotlin.math.cos(t * 2f * Math.PI.toFloat())
            drawCircle(
                ink.copy(alpha = 0.22f + 0.5f * pulse),
                radius = r * (0.78f + 0.22f * pulse),
                center = androidx.compose.ui.geometry.Offset(r + i * (size.height + gap), r),
            )
        }
    }
}

/**
 * A soft sheen gliding across a placeholder while its picture is on the way, so a slow cover reads as
 * loading rather than missing. Like [LoadingDots] it waits a quarter-second before showing and fades
 * in, so a cover that comes from the cache never shimmers. Draw-phase only: a running sheen redraws
 * one layer and recomposes nothing, and when [active] goes false it stops entirely. [leaving]: the load
 * is over with nothing to cover the sheen, so it fades out (in [SHEEN_LEAVE_MS]) rather than vanishing;
 * the caller drops it after that.
 */
/** How long a sheen whose load is over takes to fade out. */
val SHEEN_LEAVE_MS: Int get() = stage.fadeMs

fun Modifier.loadingSheen(active: Boolean, leaving: Boolean = false): Modifier = if (!active) this else composed {
    val appear = remember { androidx.compose.animation.core.Animatable(0f) }
    LaunchedEffect(leaving) {
        if (leaving) appear.animateTo(0f, androidx.compose.animation.core.tween(SHEEN_LEAVE_MS))
        else {
            kotlinx.coroutines.delay(stage.quickLoadMs)
            appear.animateTo(1f, AppMotion.fadeIn())
        }
    }
    val plain = AppMotion.reduce
    val sweep = if (plain) null else rememberLoop(stage.sheenMs, androidx.compose.animation.core.FastOutSlowInEasing)
    val look = LocalLook.current
    drawWithCache {
        // One band, made once per size and colour and slid across by translation, not a new gradient on
        // every frame of every loading cover.
        val color = look.color(dev.nori.music.look.CoverLook.ON)
        val band = size.width * 0.9f
        val sheen = Brush.linearGradient(
            0f to Color.Transparent, 0.5f to color.copy(alpha = 0.10f), 1f to Color.Transparent,
            start = androidx.compose.ui.geometry.Offset(-band / 2f, 0f),
            end = androidx.compose.ui.geometry.Offset(band / 2f, size.height),
        )
        val still = color.copy(alpha = 0.05f)
        onDrawWithContent {
            drawContent()
            val a = appear.value
            if (a <= 0f) return@onDrawWithContent
            if (sweep == null) { drawRect(still, alpha = a); return@onDrawWithContent }
            val x = -band + sweep.value * (size.width + band * 2f)
            translate(left = x) {
                drawRect(sheen, topLeft = androidx.compose.ui.geometry.Offset(-x, 0f), size = size, alpha = a)
            }
        }
    }
}

/**
 * Play, pause, or "starting": the glyph changes by cross-fading with a slight scale, never by swapping
 * in one frame. The spinner only comes in when the wait is long enough to notice - past 300 ms - since
 * most skips start playing within that, and a spinner flicking in and out of the pause button for a
 * frame was one of the things that made skipping feel rough.
 *
 * While it waits for that, the wait is "playing": the player is not playing yet, but it is going to
 * (that is what [buffering] means - waiting *with* play-when-ready), and showing the play arrow in the
 * meantime said "paused" for a fraction of a second after every skip. A run of quick skips flashed it
 * on and off with every press.
 */
@Composable
fun PlayPauseGlyph(
    playing: Boolean, buffering: Boolean, size: androidx.compose.ui.unit.Dp, spinner: androidx.compose.ui.unit.Dp,
    /** The glyph's colour read while drawing; the content colour when null. */
    tint: androidx.compose.ui.graphics.ColorProducer? = null,
) {
    var busy by androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf(false) }
    LaunchedEffect(buffering) {
        if (buffering) kotlinx.coroutines.delay(stage.spinnerAfterMs)
        busy = buffering
    }
    // Which glyph is the core's (`transport_glyph`), asked over JNI when one of the three changes.
    val glyph = androidx.compose.runtime.remember(playing, buffering, busy) {
        dev.nori.music.ffi.TransportGlyph.entries[dev.nori.music.look.CoverLook.transportGlyph(playing, buffering, busy)]
    }
    androidx.compose.animation.AnimatedContent(
        glyph,
        transitionSpec = {
            (AppMotion.appear() + androidx.compose.animation.scaleIn(AppMotion.move(), initialScale = 0.8f)) togetherWith
                (AppMotion.vanish() + androidx.compose.animation.scaleOut(AppMotion.move(), targetScale = 0.8f))
        },
        contentAlignment = Alignment.Center,
        label = "playPause",
    ) { g ->
        Box(Modifier.size(size), Alignment.Center) {
            when (g) {
                dev.nori.music.ffi.TransportGlyph.SPINNER -> androidx.compose.material3.CircularProgressIndicator(Modifier.size(spinner), color = tint?.invoke() ?: androidx.compose.material3.LocalContentColor.current, strokeWidth = 2.dp)
                dev.nori.music.ffi.TransportGlyph.PAUSE -> if (tint != null) LookIcon(Iconoir.PauseSolid, say.pause, Modifier.fillMaxSize(), tint)
                    else androidx.compose.material3.Icon(Iconoir.PauseSolid, say.pause, Modifier.fillMaxSize())
                else -> if (tint != null) LookIcon(Iconoir.PlaySolid, say.play, Modifier.fillMaxSize(), tint)
                    else androidx.compose.material3.Icon(Iconoir.PlaySolid, say.play, Modifier.fillMaxSize())
            }
        }
    }
}
