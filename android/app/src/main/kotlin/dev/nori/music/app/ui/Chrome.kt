package dev.nori.music.app.ui

import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import dev.nori.music.data.key
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.add
import androidx.compose.ui.layout.layout
import androidx.compose.ui.draw.drawBehind
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.navigationBarsIgnoringVisibility
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsIgnoringVisibility
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.union
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.CompositingStrategy
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.drawWithCache
import dev.nori.music.look.CoverLook
import dev.nori.music.playback.isRadio
import dev.nori.music.data.Pending
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.ui.composed
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.graphics.vector.ImageVector
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.first
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.foundation.layout.Spacer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.of

/**
 * The chrome that never leaves: what is playing and where to go, in one outline - the mini player and the
 * tabs with a hairline between them, no shadow, no Material indicator pill - over the page, which the list
 * scrolls under. Inside the outline the page's own color, a little see-through, keeps it readable; nothing
 * reaches past its edges. Upright it runs along the bottom, the mini player over the tabs; on its side
 * ([LocalWide]) the same pill stands on an edge instead ([SideChrome]) and only the selection's bar stays
 * here. While nothing plays the tabs are a pill of their own.
 *
 * All of it is under the player sheet, which comes in from the mini player's inner edge and covers
 * everything beyond that at once: the chrome goes under it as one piece.
 */
@Composable
fun BottomChrome(
    player: PlayerViewModel, actions: ActionsViewModel, onOpenPlayer: () -> Unit,
    route: String?, tabs: List<Tab>, onTab: (String) -> Unit, look: Look, below: Boolean,
) {
    // A TV's dock is along the top instead, off the edge by what it stands off the bottom elsewhere.
    if (LocalTv.current) Column {
        Spacer(Modifier.height(DOCK_OFF))
        Box(Modifier.fillMaxWidth().padding(horizontal = BAR_END), Alignment.Center) { ChromeDock(player, actions, onOpenPlayer, route, tabs, onTab, look) }
        SelectionBar(actions)
    } else Column {
        SelectionBar(actions)
        val dock = below && LocalWide.current
        if (below) Box(Modifier.fillMaxWidth().padding(horizontal = BAR_END), Alignment.Center) {
            if (dock) ChromeDock(player, actions, onOpenPlayer, route, tabs, onTab, look)
            else ChromePill(player, actions, onOpenPlayer, route, tabs, onTab, look)
        }
        // The gesture bar's room is gap enough above its handle; without one the pill keeps off the edge, the
        // dock further, clear of what a TV's frame may hide.
        val room = with(androidx.compose.ui.platform.LocalDensity.current) { gestureBarRoom.getBottom(this).toDp() }
        Spacer(Modifier.height(room.coerceAtLeast(if (dock) DOCK_OFF else BAR_OFF)))
    }
}

/**
 * On its side the upright pill stands on the edge the phone's bottom turned to: the right, or the left
 * when [left]. It is laid out as it is upright, along the window's height, and turned a quarter onto that
 * edge, so a turn of the phone leaves it where it lay: its words run along it like a spine and only its
 * glyphs turn, to stand upright ([LocalGlyphTurn]). The page under it is kept clear of it (App), so there
 * is nothing to blur.
 */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
fun SideChrome(
    player: PlayerViewModel, actions: ActionsViewModel, onOpenPlayer: () -> Unit,
    route: String?, tabs: List<Tab>, onTab: (String) -> Unit, look: Look, left: Boolean, modifier: Modifier,
) {
    val turn = LocalGlyphTurn.current
    val stand = if (left) -90f else 90f
    // Off the edge it stands on by what it stood off the bottom (BottomChrome), so a turn leaves it in place.
    val edge = with(androidx.compose.ui.platform.LocalDensity.current) { gestureBarRoom.getBottom(this).toDp() }.coerceAtLeast(BAR_OFF)
    // Clear of a status bar the app keeps, by its room whether it is showing yet or not: the bar going away
    // just after a turn would otherwise slide the whole pill up, a second motion after the turn.
    val top = if (LocalHiddenBars.current.value.status) WindowInsets(0) else WindowInsets.statusBarsIgnoringVisibility.only(WindowInsetsSides.Top)
    Box(
        modifier.fillMaxHeight()
            .windowInsetsPadding(top.union(gestureBarRoom.only(WindowInsetsSides.Horizontal)))
            .padding(top = BAR_END, bottom = BAR_END, start = if (left) edge else BAR_END, end = if (left) BAR_END else edge),
        Alignment.Center,
    ) {
        Box(Modifier.laidOnSide(left)) {
            CompositionLocalProvider(LocalGlyphTurn provides { stand + turn() }, LocalBackdrop provides null) {
                ChromePill(player, actions, onOpenPlayer, route, tabs, onTab, look)
            }
        }
    }
}

/** Measures this as if the height it is given were its width, and turns it a quarter: onto the right edge, or the left when [left]. */
private fun Modifier.laidOnSide(left: Boolean): Modifier = layout { measurable, constraints ->
    val p = measurable.measure(androidx.compose.ui.unit.Constraints(maxWidth = constraints.maxHeight, maxHeight = constraints.maxWidth))
    layout(p.height, p.width) {
        p.placeWithLayer((p.height - p.width) / 2, (p.width - p.height) / 2) { rotationZ = if (left) 90f else -90f }
    }
}

/**
 * How far the chrome's glyphs are turned from the chrome's own upright: on its side a quarter back, so they
 * stand, plus what is left of a turn of the phone (App), which starts them where they were before it.
 */
val LocalGlyphTurn = androidx.compose.runtime.staticCompositionLocalOf<() -> Float> { { 0f } }

/** The mini player over the tabs, or the tabs alone while nothing plays. */
@Composable
private fun ChromePill(
    player: PlayerViewModel, actions: ActionsViewModel, onOpenPlayer: () -> Unit,
    route: String?, tabs: List<Tab>, onTab: (String) -> Unit, look: Look,
) {
    val chrome = ChromeColours(look)
    val state by player.state.collectAsStateWithLifecycle()
    if (state.current == null) {
        Pill(PillShape, chrome, Modifier.fillMaxWidth()) { TabRow(route, tabs, onTab, chrome, Modifier.fillMaxWidth()) }
        return
    }
    val hairline = with(androidx.compose.ui.platform.LocalDensity.current) { 1f.toDp() }
    Pill(RoundedCornerShape(CHROME_CORNER), chrome, Modifier.fillMaxWidth()) {
        Column {
            MiniPlayer(player, actions, onOpenPlayer, look, chrome.quiet)
            Box(Modifier.fillMaxWidth().height(hairline).background(chrome.divider))
            TabRow(route, tabs, onTab, chrome, Modifier.fillMaxWidth())
        }
    }
}

/**
 * Across a TV's width the pill lies along the top in one row, the mini player and then the tabs, a short
 * line between them, as wide as the words need rather than the screen; the tabs alone while nothing plays.
 * The mini player sits a little in from the outline, so the remote's plate on it has corners of its own.
 */
@Composable
private fun ChromeDock(
    player: PlayerViewModel, actions: ActionsViewModel, onOpenPlayer: () -> Unit,
    route: String?, tabs: List<Tab>, onTab: (String) -> Unit, look: Look,
) {
    val chrome = ChromeColours(look)
    val state by player.state.collectAsStateWithLifecycle()
    val tabsWidth = DOCK_TAB * tabs.size
    if (state.current == null) {
        Pill(PillShape, chrome, Modifier.width(tabsWidth)) { TabRow(route, tabs, onTab, chrome, Modifier.fillMaxWidth()) }
        return
    }
    Pill(RoundedCornerShape(CHROME_CORNER + DOCK_INSET), chrome, Modifier.widthIn(max = DOCK_WIDTH).fillMaxWidth()) {
        Row(Modifier.padding(DOCK_INSET), verticalAlignment = Alignment.CenterVertically) {
            // On a TV left off the first tab goes to the mini player's last control, its nearest, not past it to the song.
            val miniEnd = remember { androidx.compose.ui.focus.FocusRequester() }
            Box(Modifier.weight(1f).clip(RoundedCornerShape(CHROME_CORNER))) { MiniPlayer(player, actions, onOpenPlayer, look, chrome.quiet, end = miniEnd) }
            Box(Modifier.padding(horizontal = DOCK_SPLIT).width(1.dp).height(DOCK_LINE).background(chrome.divider))
            TabRow(route, tabs, onTab, chrome, Modifier.width(tabsWidth), before = miniEnd)
        }
    }
}

/**
 * The page behind the outline is blurred when [LocalBackdrop] is available.
 */
@Composable
private fun Pill(shape: androidx.compose.ui.graphics.Shape, chrome: ChromeColours, modifier: Modifier, content: @Composable () -> Unit) {
    val backdrop = LocalBackdrop.current
    val adaptive = backdrop != null && android.os.Build.VERSION.SDK_INT >= 33
    val density = androidx.compose.ui.platform.LocalDensity.current
    val windowSize = if (adaptive) androidx.compose.ui.platform.LocalWindowInfo.current.containerSize else androidx.compose.ui.unit.IntSize.Zero
    // Covers are wider on tablets. Let the blend grow with the window, independently
    // of pixel density, with a cap for TV-sized windows.
    val blend = if (adaptive) {
        with(density) { (windowSize.width.toDp() / 10f).coerceIn(42.dp, 72.dp) }
    } else 0.dp
    // On larger layouts soften row transitions along the scroll axis, keeping columns distinct.
    val verticalBlend = if (adaptive) blend + (blend - 42.dp) * 0.6f else 0.dp
    val padding = if (adaptive) verticalBlend * 1.6f else BACKDROP_BLUR
    // Keep roughly two samples per first-blur sigma. Cap at three halvings so
    // interpolation stays smooth even on the widest layouts.
    val firstSigma = with(density) { 2f * blurSigma(blend.toPx() / 6f) }
    val steps = if (firstSigma >= 14f) 3 else 2
    val scale = 1 shl steps
    val effect = if (backdrop != null) {
        val page = chrome.page
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            val tint = remember { PillTint() }
            val radius = with(density) { blend.toPx() }
            val vertical = with(density) { verticalBlend.toPx() }
            remember(radius, vertical, scale, page, chrome.quiet) { tint.effect(radius, vertical, scale, page, chrome.quiet) }
        } else {
            val radius = with(density) { BACKDROP_BLUR.toPx() }
            remember(radius) { androidx.compose.ui.graphics.BlurEffect(radius, radius, androidx.compose.ui.graphics.TileMode.Clamp) }
        }
    } else null
    var at by remember { mutableStateOf(Offset.Zero) }
    Box(modifier.onGloballyPositioned { at = it.placeInRoot() }.clip(shape)) {
        if (adaptive && backdrop != null && effect != null) {
            val layers = List(steps) { rememberBackdropLayer() }
            Box(Modifier.matchParentSize().drawBehind {
                // Align the padded band to whole texels at the coarsest level.
                val margin = padding.roundToPx().ceilDiv(scale) * scale
                val width = size.width.toInt().ceilDiv(scale)
                val height = (size.height.toInt() + 2 * margin).ceilDiv(scale)
                if (width <= 0 || size.height <= 0f) return@drawBehind
                val origin = backdrop.origin - at + Offset(0f, margin.toFloat())
                // Fill off-screen rows with page color only at the final level.
                val top = kotlin.math.floor(origin.y / scale).toInt().coerceIn(0, height)
                val bottom = kotlin.math.ceil((origin.y + windowSize.height) / scale).toInt().coerceIn(top, height)
                if (bottom == top) {
                    drawRect(chrome.page)
                    return@drawBehind
                }
                // Downsample in halves so thin details contribute even as they scroll.
                // Keep the expensive shader and both blurs on the smallest layer.
                for (i in layers.indices) {
                    val last = i == layers.lastIndex
                    val ratio = scale shr (i + 1)
                    val rows = if (last) height else bottom - top
                    val layer = layers[i]
                    // Resizing can turn the old final layer into an intermediate one.
                    val filter = if (last) effect else null
                    if (layer.renderEffect != filter) layer.renderEffect = filter
                    layer.record(IntSize(width * ratio, rows * ratio)) {
                        if (i == 0 || last && rows != bottom - top) drawRect(chrome.page)
                        withTransform({
                            if (last) translate(0f, top.toFloat())
                            scale(0.5f, 0.5f, Offset.Zero)
                            if (i == 0) translate(origin.x, origin.y - top * scale)
                        }) { drawLayer(if (i == 0) backdrop.layer else layers[i - 1]) }
                    }
                }
                withTransform({
                    translate(0f, -margin.toFloat())
                    scale(scale.toFloat(), scale.toFloat(), Offset.Zero)
                }) { drawLayer(layers.last()) }
            })
        } else if (backdrop != null) Box(
            Modifier.matchParentSize()
                // Blur past the scrolling edges. Clamping to the pill itself stretches
                // the first row of a passing cover over the bar as it enters.
                .layout { measurable, constraints ->
                    val margin = padding.roundToPx()
                    val child = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(constraints.maxWidth, constraints.maxHeight + 2 * margin))
                    layout(constraints.maxWidth, constraints.maxHeight) { child.place(0, -margin) }
                }
                .graphicsLayer { renderEffect = effect }
                .drawBehind {
                    // The page's own color under it: the page is drawn over the app's background, not with it.
                    drawRect(chrome.page)
                    val margin = padding.roundToPx()
                    withTransform({ translate(backdrop.origin.x - at.x, backdrop.origin.y - at.y + margin) }) { drawLayer(backdrop.layer) }
                },
        )
        Box(
            Modifier.matchParentSize()
                .background(chrome.fill.copy(alpha = if (adaptive) BLURRED_TINT else 0.96f))
                .border(androidx.compose.ui.unit.Dp.Hairline, chrome.outline, shape),
        )
        content()
    }
}

private fun Int.ceilDiv(divisor: Int) = (this + divisor - 1) / divisor

@Composable
private fun rememberBackdropLayer(): GraphicsLayer {
    val layer = rememberGraphicsLayer()
    return remember(layer) {
        layer.compositingStrategy = CompositingStrategy.Offscreen
        layer.clip = true
        layer
    }
}

/**
 * What the page draws, kept for the chrome to blur behind itself: the page records itself into [layer] as it
 * draws ([drawsBackdrop]), its top left at [origin] in the root. Recording costs a display list, not a frame:
 * the blur is worked out again only when the page under it is drawn again.
 */
@androidx.compose.runtime.Stable
class Backdrop(val layer: androidx.compose.ui.graphics.layer.GraphicsLayer) {
    var origin by mutableStateOf(Offset.Zero)
}

/** The page the chrome blurs, or null before Android 12, which has no blur to draw it with. */
val LocalBackdrop = androidx.compose.runtime.staticCompositionLocalOf<Backdrop?> { null }

@Composable
fun rememberBackdrop(): Backdrop? {
    if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.S) return null
    val layer = androidx.compose.ui.graphics.rememberGraphicsLayer()
    return remember(layer) { Backdrop(layer) }
}

/** Draws through [backdrop]'s layer, so the chrome can draw what is here again, blurred. */
fun Modifier.drawsBackdrop(backdrop: Backdrop?): Modifier = if (backdrop == null) this else this
    .onGloballyPositioned { backdrop.origin = it.placeInRoot() }
    .drawWithContent {
        backdrop.layer.record { this@drawWithContent.drawContent() }
        drawLayer(backdrop.layer)
    }

/** The tabs, side by side, each an equal share of the bar, so none moves when another is chosen. */
@Composable
private fun TabRow(route: String?, tabs: List<Tab>, onTab: (String) -> Unit, chrome: ChromeColours, modifier: Modifier, before: androidx.compose.ui.focus.FocusRequester? = null) {
    // On a TV the tab it is on takes the remote coming up from the page (Pages), not whichever tab was nearest
    // where it left the page (the profile button at the page's right took it to Search).
    val current = LocalTabFocus.current.takeIf { LocalTv.current }
    // And the remote on a tab follows the tab shown when another is chosen for it (back on a tab goes to Home).
    var holding by remember { mutableStateOf(false) }
    LaunchedEffect(route) {
        if (current == null || !holding) return@LaunchedEffect
        androidx.compose.runtime.withFrameNanos { }
        runCatching { current.requestFocus() }
    }
    Row(
        modifier.height(BAR_THICK).padding(horizontal = BAR_INSET).then(if (current != null) Modifier.onFocusChanged { holding = it.hasFocus } else Modifier),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        tabs.forEach { t ->
            val selected = route == t.route
            TabButton(
                t, selected, chrome,
                Modifier.weight(1f).fillMaxHeight().then(if (current != null && selected) Modifier.focusRequester(current) else Modifier)
                    .then(if (current != null && before != null && t == tabs.first()) Modifier.focusProperties { left = before } else Modifier),
            ) { onTab(t.route) }
        }
    }
}

/**
 * A window wider than it is tall - a phone on its side, a tablet held across, a car's screen - where the
 * app lays itself out across rather than down: the tabs on a rail, the player and the cover pages in two
 * halves. Decided by the window's size, not by which way the device is held. Laid out down, a cover as
 * wide as the window is taller than any such window, and the controls sit a screen's scroll below it: a
 * car's 1024 x 600 dp screen, taller than a phone's side but still wider than tall, showed only the cover.
 */
val LocalWide = androidx.compose.runtime.compositionLocalOf { false }

/**
 * A TV, worked out once at the app's start ([dev.nori.music.isTv]): the chrome is a bar along the top, where a remote starts,
 * and the player lies its controls in one row along the bottom. Every screen is the same one adapted, not another.
 */
val LocalTv = androidx.compose.runtime.staticCompositionLocalOf { false }

/** On a TV, the tab of the page in front, which the remote coming up off a page lands on (Pages.tab). */
val LocalTabFocus = androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.ui.focus.FocusRequester?> { null }

/** On a TV, the mini player's song: where the remote goes back to as the player it opened closes. */
val LocalMiniFocus = androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.ui.focus.FocusRequester?> { null }

/** On a TV, how tall the chrome at the top is: the room a page keeps above itself ([pageRoom]). */
val LocalTopChrome = androidx.compose.runtime.compositionLocalOf { 0.dp }

/**
 * On its side, the cover on the right and the controls and words on the left, beside the driver of a car
 * whose wheel is on the left ([DriverSide]). Off, the cover is on the left, as a phone on its side has it.
 */
val LocalCoverAtEnd = androidx.compose.runtime.compositionLocalOf { false }

/** Whether a window of this size is laid out across ([LocalWide]). */
fun isWide(widthDp: Int, heightDp: Int): Boolean = widthDp > heightDp

private val BAR_THICK = 50.dp
private val BAR_INSET = 6.dp
private val BAR_OFF = 6.dp
/** The mini player's cover and the room round it: the outline's corners are the cover's, that much further out. */
private val MINI_COVER = 40.dp
private val MINI_PAD = 8.dp
internal val MINI_COVER_CORNER = Radius.cover
private val MINI_ROW = MINI_COVER + MINI_PAD * 2
private val CHROME_CORNER = MINI_COVER_CORNER + MINI_PAD
/** Keeps the floating pill wider than the page while its cover lands on [Space.gutter]. */
private val BAR_END = Space.gutter - MINI_PAD
/** A tab's share of the dock, and the most the dock spreads to across a TV. */
private val DOCK_TAB = 76.dp
private val DOCK_WIDTH = 760.dp
/** On a TV, what a page is kept off each side so it stands in the dock's column, its words starting at the mini player's cover. */
internal fun tvPageRoom(width: androidx.compose.ui.unit.Dp): androidx.compose.ui.unit.Dp =
    ((width - DOCK_WIDTH) / 2 + DOCK_INSET + MINI_PAD - Space.gutter).coerceAtLeast(0.dp)

/** How far the dock's mini player stands in from its outline, the line between it and the tabs, and that line's room. */
private val DOCK_INSET = 4.dp
private val DOCK_LINE = 28.dp
private val DOCK_SPLIT = 12.dp
private val DOCK_OFF = 24.dp
/** How much the page behind the chrome is blurred, and how much of the page's own color is laid over that. */
private val BACKDROP_BLUR = 24.dp
private const val BLURRED_TINT = 0.40f
/** Android's RenderEffect.createBlurEffect converts radius to Skia sigma via radius * 0.57735 + 0.5. */
private const val BLUR_SIGMA_SCALE = 0.57735f

private fun blurSigma(radius: Float): Float = if (radius > 0f) radius * BLUR_SIGMA_SCALE + 0.5f else 0f
private fun blurRadius(sigma: Float): Float = ((sigma - 0.5f) / BLUR_SIGMA_SCALE).coerceAtLeast(0.01f)

/** As in desktop's glass.wgsl, soften only the parts of the blur that compete with the ink.
 * The base page tint is still painted over this. Older devices have no programmable blur input. */
@androidx.annotation.RequiresApi(33)
private class PillTint {
    private val shader = android.graphics.RuntimeShader(
        """
        uniform shader content;
        uniform float3 page;
        uniform float share;
        uniform float4 tone;
        uniform float3 curve;

        float luminance(float3 c) {
            float3 linear = toLinearSrgb(c);
            return dot(linear, float3(0.2126, 0.7152, 0.0722));
        }

        half4 main(float2 p) {
            float3 art = content.eval(p).rgb;
            float3 tinted = mix(page, art, share);
            float light = luminance(tinted);
            // Match desktop's gradual transition into the contrast limit.
            float shift = (sqrt(light) - curve.x) * tone.z;
            if (shift <= curve.y) return half4(art, 1.0);
            float excess = shift - curve.y;
            float keep = (curve.y + curve.z * excess / (curve.z + excess)) / shift;
            float3 corrected = mix(page, tinted, keep);
            float sampleLight = luminance(corrected);
            if ((sampleLight - tone.y) * tone.z > 0.0) {
                keep *= tone.w / max(abs(sampleLight - tone.x), 0.000001);
            }
            return half4(mix(page, art, keep), 1.0);
        }
        """,
    )

    fun effect(blend: Float, vertical: Float, scale: Int, page: Color, idle: Color): androidx.compose.ui.graphics.RenderEffect {
        val base = page.luminance()
        val ink = idle.luminance()
        val limit = if (ink > base) maxOf(base, (ink + 0.05f) / 3f - 0.05f) else minOf(base, (ink + 0.05f) * 3f - 0.05f)
        val direction = if (limit >= base) 1f else -1f
        val span = kotlin.math.abs(limit - base)
        val sqrtBase = kotlin.math.sqrt(base.coerceAtLeast(0f))
        val budget = kotlin.math.abs(kotlin.math.sqrt(limit.coerceAtLeast(0f)) - sqrtBase)
        val knee = 0.75f * budget
        val width = budget - knee
        shader.setFloatUniform("tone", base, limit, direction, span)
        shader.setFloatUniform("curve", sqrtBase, knee, width)
        shader.setFloatUniform("share", 1f - BLURRED_TINT)
        shader.setFloatUniform("page", page.red, page.green, page.blue)
        // Preserve the exact screen-space Gaussian sigmas after accounting for Android's
        // radius-to-sigma offset (+0.5) at the downsampled layer scale.
        val firstX = blurRadius(2f * blurSigma(blend / 6f) / scale)
        val firstY = blurRadius(2f * blurSigma(vertical / 6f) / scale)
        val secondX = blurRadius(2f * blurSigma(blend / 2f) / scale)
        val secondY = blurRadius(2f * blurSigma(vertical / 2f) / scale)
        // A contrast limit applied last gives the blur a sharp contour that shimmers
        // as covers scroll. Blur the corrected colors too, before drawing any controls.
        val blur = android.graphics.RenderEffect.createBlurEffect(firstX, firstY, android.graphics.Shader.TileMode.CLAMP)
        val tint = android.graphics.RenderEffect.createRuntimeShaderEffect(shader, "content")
        val corrected = android.graphics.RenderEffect.createChainEffect(tint, blur)
        return android.graphics.RenderEffect.createBlurEffect(secondX, secondY, corrected, android.graphics.Shader.TileMode.CLAMP).asComposeRenderEffect()
    }
}

/**
 * The chrome's colors, all of them the page's: its ink, the idle tabs' quieter ink, the outline and the
 * fainter hairline between the mini player and the tabs, the page itself and a little see-through inside the outline,
 * and the accent the one current thing wears, which the page's look has already made read on it
 * (nori_look::dress::dyed on a cover's page).
 */
@androidx.compose.runtime.Immutable
private class ChromeColours(look: Look) {
    val ink = look.color(CoverLook.CHROME_CONTENT)
    // Idle ink barely clears 3:1 on plain paper. Use the subtitle ink on adaptive
    // glass so dark and colorful covers can still show through at that contrast.
    val quiet = look.color(if (android.os.Build.VERSION.SDK_INT >= 33) CoverLook.ON_VARIANT else CoverLook.IDLE_ICON)
    private val edge = look.color(CoverLook.CHROME_OUTLINE)
    val divider = edge.copy(alpha = edge.alpha * 0.45f)
    val fill = look.color(CoverLook.CHROME_FILL)
    val accent = look.color(CoverLook.ACCENT)
    val page = look.color(CoverLook.CHROME_PAGE)
    // Keep the single physical pixel visible when both the cover and the page are pale.
    val outline = if (page.luminance() > 0.5f) edge.copy(alpha = 0.30f) else edge
}

/**
 * What the page is kept off at its left edge on its side (the camera's strip, or the chrome's), or on a TV to
 * stand in the dock's column, for a page that draws under it anyway: a cover runs to the screen's edge.
 */
val LocalPageStart = androidx.compose.runtime.compositionLocalOf { 0.dp }

/** What the page is kept off at its right edge: on its side the camera's strip or the chrome's, on a TV as [LocalPageStart]. */
val LocalPageEnd = androidx.compose.runtime.compositionLocalOf { 0.dp }

/**
 * The chrome's look: the page it sits on, so its outlines, its ink and the accent of its current tab are
 * the page's. Only a page that is *about* one cover - an album, an artist - wears that cover's colors; a
 * bar tinted by whatever happens to be playing turned the whole app red on screens that have nothing to
 * do with the record. The accent is the theme's on every page, made to read on a cover's.
 *
 * The bar changes with the page rather than switching over in the frame the page does: one cross-fade, as
 * long as the tab's own and a tab's page's.
 */
@Composable
fun rememberChromeLook(): Look {
    val base = LocalLook.current
    val made = pagePalette.value?.look ?: (base as? FixedLook)?.table ?: IntArray(CoverLook.LEN) { base.argb(it) }
    // Keyed on the colours, not the array: a look read out afresh is a new array with the same colours
    // every time this composes, and keying the fade on that restarted it every frame - the fade's own
    // state recomposing this, which made another array, sixty times a second on every screen.
    val kept = remember { arrayOf(made) }
    if (!kept[0].contentEquals(made) && pagesWaiting.intValue == 0) kept[0] = made
    val target = kept[0]
    val t = remember { androidx.compose.animation.core.Animatable(1f) }
    val live = remember { LiveLook { t.value }.also { it.set(null, target, 0) } }
    var first by remember { mutableStateOf(true) }
    val theme = remember { arrayOf(base) }
    LaunchedEffect(target) {
        if (first) { first = false; return@LaunchedEffect }
        // A new theme is drawn at once, as the pages are; only a change of page fades.
        if (theme[0] !== base) { theme[0] = base; t.snapTo(1f); live.set(null, target, 0); return@LaunchedEffect }
        // From wherever it has got to, so a page change mid-fade turns round instead of jumping.
        val now = IntArray(CoverLook.LEN) { live.argb(it) }
        t.snapTo(0f)
        live.set(now, target, 0)
        t.animateTo(1f, AppMotion.fadeIn())
    }
    return live
}

data class Tab(val route: String, val label: String, val icon: ImageVector)

/** One tab: its glyph, quiet until it is the current one, which takes the accent. Its name is for TalkBack only. */
@Composable
private fun TabButton(tab: Tab, selected: Boolean, chrome: ChromeColours, modifier: Modifier, onClick: () -> Unit) {
    val turn = LocalGlyphTurn.current
    // Only the choosing fades; the accent itself is already the chrome's, drawn as it is.
    // The same fade as the page the tab brings, so the two end together.
    val chosen by androidx.compose.animation.core.animateFloatAsState(if (selected) 1f else 0f, AppMotion.fadeIn(), label = "tab")
    val colour = androidx.compose.ui.graphics.lerp(chrome.quiet, chrome.accent, chosen)
    val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    Box(
        modifier.clip(PillShape)
            .focusShown(press, chrome.quiet)
            .clickable(interactionSource = press, indication = null, onClick = onClick)
            .semantics { contentDescription = tab.label },
        Alignment.Center,
    ) {
        Icon(tab.icon, null, Modifier.size(21.dp).graphicsLayer { rotationZ = turn() }, tint = colour)
    }
}

/**
 * The bar above the tabs: artwork, what is playing, and the controls a thumb wants. Sideways
 * flings skip, an upward fling opens the player - the same gestures the full screen answers to.
 * No progress bar on purpose: it would tick for as long as the app is open.
 */
@Composable
private fun MiniPlayer(vm: PlayerViewModel, actions: ActionsViewModel, onOpen: () -> Unit, look: Look, quiet: Color, end: androidx.compose.ui.focus.FocusRequester? = null) {
    val content = look.color(CoverLook.CHROME_CONTENT)
    val state by vm.state.collectAsStateWithLifecycle()
    val seal by vm.seal.collectAsStateWithLifecycle()
    val sheet = LocalPlayerSheet.current
    if (state.current == null) return
    // Gone, it leaves the sheet the whole window to rise over.
    androidx.compose.runtime.DisposableEffect(sheet) { onDispose { sheet.miniEdge = 0f } }
    val turn = LocalGlyphTurn.current
    val standing = Modifier.graphicsLayer { rotationZ = turn() }
    // The colours of what is playing and of the songs either side, worked out before they are reached. Their covers are
    // already fetched ahead (PlayerViewModel); this is the other half of that, and it is what stops the
    // page wearing the last song's colour for a moment after a skip. It happens here rather than in the
    // player because the bar is on screen whenever something is playing, so a skip from the
    // notification or the lock screen is covered too.
    val context = androidx.compose.ui.platform.LocalContext.current
    // Which songs either side is the core's (`covers_around`, the skips' own targets, shuffle included),
    // worked out once per skip with the covers fetched ahead.
    val near by vm.coversNear.collectAsStateWithLifecycle()
    val around = remember(near) { near.mapNotNull { vm.cover(it, CoverSize.ROW) }.filterNot(::isProviderCover) }
    val tints = LocalPapers.current.coversTint
    LaunchedEffect(around, tints) {
        if (!tints) return@LaunchedEffect
        for (url in around) warmCoverPalette(context, url)
    }
    val scheme = MaterialTheme.colorScheme
    // Under the open player the bar is still composed, only covered: a title walking there redrew the
    // whole screen every frame for nobody. Read where it is used, not here: read here, the player moving off
    // the bar recomposed all of the bar on the first frame of every move down (see unwatched).
    val covered = remember(sheet) { derivedStateOf { sheet.covers } }
    // A title reads itself out once its song has played: one restored paused at launch holds still, as
    // nothing on screen moves until the user touches it.
    var played by remember(state.index) { mutableStateOf(state.playing) }
    LaunchedEffect(state.index, state.playing) { if (state.playing) played = true }
    // Its outline is the chrome's (BottomChrome).
    Surface(
        color = Color.Transparent, contentColor = content,
        modifier = Modifier.fillMaxWidth()
            .semantics { contentDescription = say.nowPlayingBar }
            .onGloballyPositioned {
                val b = it.boundsInRoot()
                sheet.miniEdge = when (sheet.edge) { SheetEdge.BOTTOM -> b.top; SheetEdge.RIGHT -> b.left; SheetEdge.LEFT -> b.right }
            }
            // Up (inwards, on its side) opens the player, following the finger the whole way; see PlayerSheet.
            .dragsSheet(sheet, onMini = true),
    ) {
        // The tap has to be a child of the drag detectors, not a sibling behind them: a pointerInput
        // waiting for drag slop swallows a tap offered to a clickable further up the same chain.
        // On a TV the remote goes along the bar: the song, its seal, play. They are inside the bar's own tap,
        // and a remote's search never goes from the bar into what it holds, so the seal and play were out of reach.
        val links = if (LocalTv.current) remember { MiniLinks() } else null
        val sealShown = LocalRules.current.stars && !state.radio && !state.jamGuest
        val toSeal = if (sealShown) links?.seal else null
        val toPlay = if (state.offersPlayPause || state.guestAudio != null) links?.play else null
        // [end] (the first tab's left) on the last of them there is.
        val endOn = { which: androidx.compose.ui.focus.FocusRequester? ->
            if (links != null && end != null && which == (toPlay ?: toSeal ?: links.song)) Modifier.focusRequester(end) else Modifier
        }
        Surface(
            onClick = onOpen, color = Color.Transparent, contentColor = content,
            modifier = if (links != null) Modifier.focusRequester(links.song).then(endOn(links.song)).then(LocalMiniFocus.current?.let { Modifier.focusRequester(it) } ?: Modifier)
                .focusProperties { (toSeal ?: toPlay)?.let { right = it } } else Modifier,
        ) {
        Column {
        // The jam this phone hosts or is a guest in.
        val jam by vm.jamStrip.collectAsStateWithLifecycle()
        Row(Modifier.fillMaxWidth().padding(end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            // What is playing slides aside for the next (or last) song, which comes in from the other
            // edge already showing; the buttons stay where they are. Radio has no neighbours.
            val song = state.current
            val track: @Composable (dev.nori.music.ffi.model.Song?, Boolean) -> Unit = { s, real ->
                Row(Modifier.fillMaxWidth().padding(start = MINI_PAD, top = MINI_PAD, bottom = MINI_PAD), verticalAlignment = Alignment.CenterVertically) {
                    Cover(
                        vm.cover(s?.coverArt, CoverSize.ROW), MINI_COVER,
                        if (real) standing
                            .onGloballyPositioned {
                                // Only at rest and whole: slid part-way out of the bar or mid-flight is not
                                // the resting slot the cover flies from and back to.
                                if (sheet.progress.value == 0f) {
                                    val b = it.boundsInRoot()
                                    if (b.height > 0f && kotlin.math.abs(b.width - b.height) < 1f) sheet.miniCover = b
                                }
                            }
                            .graphicsLayer {
                                // Out of the page's cover the player's own comes, and this one goes with the rest of the bar.
                                alpha = if (!sheet.coverInFlight) 1f else if (sheet.page == null) 0f else 1f - smooth(sheet.progress.value, 0f, 0.06f)
                            }
                        else standing, radius = MINI_COVER_CORNER,
                    )
                    Column(
                        Modifier.weight(1f).padding(horizontal = 11.dp).graphicsLayer {
                            alpha = if (real && sheet.coverInFlight) 1f - smooth(sheet.progress.value, 0f, 0.06f) else 1f
                        },
                    ) {
                        // A long title here reads itself out twice when the song comes on and then
                        // settles, as the full player's does (see readable). Only the row really
                        // showing: the neighbours wait off either edge at alpha zero, and a long title
                        // there walked after every change of song, a frame each time, on every page.
                        Text(
                            s?.title?.let(say::title).orEmpty(), Modifier.readable(iterations = if (real && played && !covered.value) READ_OUT else 0),
                            maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyLarge,
                        )
                        val error = if (real) state.error?.let(say::playbackError) else null
                        Text(
                            remember(error, s, say) { say.barLine(error, if (s?.isRadio == true && s.album.isNotEmpty()) "${s.artist} · ${s.album}" else s?.artist) }, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (real && state.error != null) scheme.error else look.color(CoverLook.ON_VARIANT),
                        )
                    }
                }
            }
            SwipeCarousel(
                current = song,
                previous = state.queue.getOrNull(state.previousIndex)?.takeIf { song != null },
                next = state.queue.getOrNull(state.nextIndex)?.takeIf { song != null },
                same = { a, b -> a?.id == b?.id },
                onPrevious = vm::previousItem, onNext = vm::next,
                answered = vm.answered.collectAsStateWithLifecycle().value,
                still = covered,
                modifier = Modifier.weight(1f),
                item = track,
            )
            // The headphones' noise control where a plugin offers it, then the one judgement worth making without
            // opening the player: whether this is a song to keep. Apple has
            // only the transport here; the owner asked for the favorite, and the bar has the room for it because
            // the title beside it is already allowed to run out of space gracefully. The skip is a swipe away. A
            // jam guest's seal would be the host's; its play is the one its role offers.
            Row(
                Modifier.graphicsLayer {
                    alpha = if (sheet.coverInFlight) 1f - smooth(sheet.progress.value, 0f, 0.06f) else 1f
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
            jam?.let { Box(standing) { JamButton(it, 24.dp, idle = { quiet }, lit = { look.color(CoverLook.ACCENT) }) } }
            if (!state.jamGuest) {
                NoiseAppearing(if (jam == null) noiseHeadphones(state.playingOn) else null) { d ->
                    Box(standing) { NoiseButton(d, 22.dp, idle = { quiet }, lit = { content }) }
                }
                // Seals where songs carry favorites (a provider's only signed in): the bar's one color, the accent.
                val tap = LocalSealTap.current
                if (LocalRules.current.stars && !state.radio) song?.let { s ->
                    val starred = seal.of(s)
                    Box(standing.then(if (links != null) Modifier.focusRequester(links.seal).then(endOn(links.seal)).focusProperties { left = links.song; toPlay?.let { right = it } } else Modifier)) { FavoriteSeal(starred, tint = look.color(CoverLook.ACCENT), muted = quiet) { tap(s, !starred) } }
                }
            }
            state.adminSpeaker?.let { JamAudioButton(it, 24.dp, { content }, standing, speaker = true) }
            val play = standing.then(if (links != null) Modifier.focusRequester(links.play).then(endOn(links.play)).focusProperties { left = toSeal ?: links.song } else Modifier)
            val audio = state.guestAudio
            if (audio != null) JamAudioButton(audio, 26.dp, { content }, play)
            else if (state.offersPlayPause) IconButton(vm::toggle, play) { PlayPauseGlyph(state.playing, state.buffering, 26.dp, 20.dp) }
            }
        }
        }
        }
    }
}

/** On a TV, the mini player's song, seal and play, for the remote to go along ([MiniPlayer]). */
private class MiniLinks {
    val song = androidx.compose.ui.focus.FocusRequester()
    val seal = androidx.compose.ui.focus.FocusRequester()
    val play = androidx.compose.ui.focus.FocusRequester()
}

private val pagePalette = androidx.compose.runtime.mutableStateOf<PagePalette?>(null)

/**
 * The chrome's room, its margins round the pill included, takes the touches that land on it from the page
 * under it: a thumb reaching for a tab that landed just beside the pill opened the album under it.
 */
fun Modifier.keepsTouches(): Modifier = pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent() } }

/**
 * How much room the floating chrome takes at the bottom. Screens add it to the bottom of their own
 * scrolling content, so a list can run underneath the mini player - the page's colour reaches the
 * bottom edge of the screen, and the last row is still reachable.
 */
val LocalChromeInset = androidx.compose.runtime.compositionLocalOf { 0.dp }

/**
 * Pages whose cover's colors are still being worked out. While there are any, the chrome keeps the
 * colors it has: from one album to the next they went to the playing song's (or the
 * theme's) for the moment the new cover took, and then to the new page's, flashing twice where the page
 * changed once.
 */
private val pagesWaiting = androidx.compose.runtime.mutableIntStateOf(0)

/**
 * A tinted page (an album, an artist, the player) lends its colours to the chrome while it is the page the
 * stack shows or is going to ([LocalPageFront]): from the moment a page coming back starts to be uncovered,
 * not once the page over it has gone - kept until then, the pill wore the old page's colour over the old
 * page's as it slid under it. A page with none gives them back, and the chrome wears the theme's.
 * [waiting]: it will have colours, but they are not worked out yet.
 */
@Composable
fun PageTint(palette: PagePalette?, waiting: Boolean = false) {
    val front = LocalPageFront.current
    androidx.compose.runtime.DisposableEffect(palette, waiting, front) {
        if (!front) return@DisposableEffect onDispose {}
        if (waiting) pagesWaiting.intValue++ else pagePalette.value = palette
        onDispose {
            if (waiting) pagesWaiting.intValue--
            else if (pagePalette.value === palette) pagePalette.value = null
        }
    }
}

/**
 * A row of records, one showing: a sideways drag slides the showing one aside and brings its neighbour
 * in from the other edge, already drawn. Let go past a third of the way, or flicked, the neighbour
 * lands and [onNext] / [onPrevious] runs; it stays drawn in place of [current] until [current] is that
 * song too, or the player has answered the skip ([answered] reaching its ticket) with another, so the old
 * one never comes back for a frame.
 * [item]'s second argument is true for the one really showing. Nothing runs until a finger is down, or
 * until [current] steps to a neighbour by itself, which slides the same way unless the row is [still]
 * (out of sight).
 */
@Composable
internal fun <T> SwipeCarousel(
    current: T, previous: T?, next: T?, same: (T?, T?) -> Boolean,
    onPrevious: () -> Long, onNext: () -> Long,
    /** The last skip's ticket the player's state answers, taken from the composition as [current] is. */
    answered: Long,
    modifier: Modifier = Modifier,
    /** Out of sight; read as a song steps, not followed. */
    still: State<Boolean>,
    item: @Composable (T?, Boolean) -> Unit,
) {
    val scope = androidx.compose.runtime.rememberCoroutineScope { dev.nori.music.caught }
    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
    // Straight from the finger, not through a coroutine per pointer event: those queued up on a flick
    // and landed after the settle had started, which pulled the row back mid-change. Same story as the
    // sleeve's; see SleeveCarousel.
    var offset by remember { androidx.compose.runtime.mutableFloatStateOf(0f) }
    var moving by remember { mutableStateOf<kotlinx.coroutines.Job?>(null) }
    val hasBefore by androidx.compose.runtime.rememberUpdatedState(previous != null)
    val hasAfter by androidx.compose.runtime.rememberUpdatedState(next != null)
    val nextNow by androidx.compose.runtime.rememberUpdatedState(next)
    val previousNow by androidx.compose.runtime.rememberUpdatedState(previous)
    // The neighbour that has been slid in, shown until the player has caught up with it or answered otherwise.
    var landed by remember { mutableStateOf<Pending<T?>?>(null) }
    val currentNow by androidx.compose.runtime.rememberUpdatedState(current)
    val answeredNow by androidx.compose.runtime.rememberUpdatedState(answered)
    androidx.compose.runtime.LaunchedEffect(landed) {
        val l = landed ?: return@LaunchedEffect
        androidx.compose.runtime.snapshotFlow { same(currentNow, l.asked) || l.answeredBy(answeredNow) }.first { it }
        landed = null
    }
    // A song that changes by itself (its end, a mix, the bar's own next button, the notification) comes
    // in as a swipe brings it: the one it left goes out one side, the new one in from the other. As on
    // the player's sleeve, decided while composing, so the new song is never drawn in place first; only
    // for a step to a neighbour (the one left is then the neighbour, drawn where the slide starts).
    val last = remember { Last<T>() }
    val go = when {
        !last.set || same(current, last.item) || current == null -> 0
        AppMotion.reduce || still.unwatched() || landed != null || moving?.isActive == true -> 0
        same(previous, last.item) -> 1
        same(next, last.item) -> -1
        else -> 0
    }
    /** Where the row is while it slides by itself, in rows: 1 a whole row to the right, 0 in place. */
    val natural = remember(current) { androidx.compose.animation.core.Animatable(go.toFloat()) }
    val naturalNow by androidx.compose.runtime.rememberUpdatedState(natural)
    androidx.compose.runtime.SideEffect {
        if (!last.set || !same(current, last.item)) { last.item = current; last.set = true }
    }
    androidx.compose.runtime.LaunchedEffect(natural) {
        // Counted in frames, as the sleeve's is: the new song's first frames can be slow ones.
        if (natural.value != 0f) settleByFrames(natural, stage.settleStiffness)
    }
    Box(
        modifier.clipToBounds().pointerInput(Unit) {
            val tracker = androidx.compose.ui.input.pointer.util.VelocityTracker()
            var x = 0f
            val release: (Float) -> Unit = { v ->
                val o = offset
                val w = size.width.toFloat()
                // The same gesture as the sleeve's, by the same rule (swipeTurn), with the bar's slower flick.
                val go = swipeTurn(o, v, w, hasBefore, hasAfter, bar = true)
                val running = moving
                moving = scope.launch {
                    running?.cancelAndJoin()
                    val settle = AppMotion.settle<Float>()
                    if (go == 0) {
                        androidx.compose.animation.core.animate(offset, 0f, v, settle) { value, _ -> offset = value }
                        return@launch
                    }
                    haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                    val arriving = if (go < 0) nextNow else previousNow
                    var changed = false
                    try {
                        if (AppMotion.reduce) offset = go * w
                        else androidx.compose.animation.core.animate(offset, go * w, v, settle) { value, _ -> offset = value }
                        landed = Pending(arriving, if (go < 0) onNext() else onPrevious())
                        offset = 0f
                        changed = true
                    } finally {
                        if (!changed) { offset = 0f; if (go < 0) onNext() else onPrevious() }
                    }
                }
            }
            // The bar answers an upward drag by opening the player (dragsSheet, on the surface around
            // this), so the sideways drag has to be plainly sideways or the two fight over every
            // diagonal - which is the bar changing the song when it was asked to open.
            sidewaysDrag(
                slop = 1.5f, ratio = 1.8f,
                onDragStart = {
                    tracker.resetTracking(); x = 0f; moving?.cancel()
                    // A row still sliding in by itself is taken over where it is.
                    val n = naturalNow.value
                    if (n != 0f) { offset += n * size.width; scope.launch { naturalNow.snapTo(0f) } }
                },
                onDragEnd = { release(tracker.calculateVelocity().x) },
                onDragCancel = { release(0f) },
            ) { change, d ->
                x += d
                tracker.addPosition(change.uptimeMillis, Offset(x, 0f))
                val w = size.width.toFloat()
                val moved = offset + d
                val allowed = (moved > 0f && hasBefore) || (moved < 0f && hasAfter)
                offset = if (allowed) moved.coerceIn(-w, w) else (offset + d * GIVE).coerceIn(-w * GIVE_LIMIT, w * GIVE_LIMIT)
            }
        },
    ) {
        val l = landed
        val showing = if (l == null) current else l.asked
        Box(Modifier.graphicsLayer { translationX = offset + natural.value * size.width }) { item(showing, l == null) }
        Box(Modifier.graphicsLayer { val o = offset + natural.value * size.width; alpha = if (o < 0f) 1f else 0f; translationX = o + size.width }) { item(next, false) }
        Box(Modifier.graphicsLayer { val o = offset + natural.value * size.width; alpha = if (o > 0f) 1f else 0f; translationX = o - size.width }) { item(previous, false) }
    }
}

/** What a row of records was last composed with; written after each composition, read by the next. */
private class Last<T> {
    var item: T? = null
    var set = false
}

/**
 * The gesture bar's room, the same while the bar is put away: what stands clear of it keeps its place
 * whether the bar is there or not.
 */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
val gestureBarRoom: androidx.compose.foundation.layout.WindowInsets
    @Composable get() = androidx.compose.foundation.layout.WindowInsets.navigationBarsIgnoringVisibility

/** Whether the status bar's room is kept while it is away (the core's `bar_room_kept`). */
val LocalStatusRoomKept = androidx.compose.runtime.staticCompositionLocalOf { false }

/**
 * The status bar's room: kept while the bar is away where it comes and goes in front of the page (burn-in
 * protection), given up where it goes with a turn of the phone, so the page then reaches the top edge.
 */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
val statusBarRoom: androidx.compose.foundation.layout.WindowInsets
    @Composable get() = if (LocalStatusRoomKept.current) androidx.compose.foundation.layout.WindowInsets.statusBarsIgnoringVisibility
    else androidx.compose.foundation.layout.WindowInsets.statusBars

/** The room a page keeps above itself: the status bar's ([statusBarRoom]), and on a TV the chrome's along the top. */
val pageRoom: androidx.compose.foundation.layout.WindowInsets
    @Composable get() {
        val top = LocalTopChrome.current
        return if (top == 0.dp) statusBarRoom else statusBarRoom.add(androidx.compose.foundation.layout.WindowInsets(top = top))
    }
