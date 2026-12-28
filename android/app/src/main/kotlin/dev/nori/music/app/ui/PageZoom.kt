package dev.nori.music.app.ui

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.GraphicsLayerScope
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.node.CompositionLocalConsumerModifierNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.currentValueOf
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.node.requireDensity
import androidx.compose.ui.node.requireGraphicsContext
import androidx.compose.ui.node.requireLayoutCoordinates
import androidx.compose.ui.platform.InspectorInfo
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.sqrt

/**
 * A page as a card, px of the stack: where it stands, how big it is, and how far it has turned into the cover it
 * came from ([melt], 0 a page, 1 the cover). A speed is one too, a second.
 */
@Immutable
internal data class CardPose(val left: Float, val top: Float, val width: Float, val height: Float, val melt: Float) {
    constructor(r: Rect, melt: Float) : this(r.left, r.top, r.width, r.height, melt)

    /** The furthest any of it is from [other], px. */
    fun off(other: CardPose) = maxOf(
        maxOf(abs(left - other.left), abs(top - other.top)),
        maxOf(abs(width - other.width), abs(height - other.height)),
        // A step of the melt no eye sees counts as a pixel.
        abs(melt - other.melt) * 256f,
    )

    /** Without artwork, scale around the card center and let melt fade the whole card. */
    fun faded(scale: Float): CardPose {
        val inset = (1f - scale) / 2f
        return CardPose(left + width * inset, top + height * inset, width * scale, height * scale, 1f)
    }

    companion object {
        val STILL = CardPose(0f, 0f, 0f, 0f, 0f)
    }
}

/** The card [from] as a finger holds it, which took it at [down] and is at [finger], going towards [side]. */
internal fun heldPose(from: CardPose, down: Offset, finger: Offset, side: Float, page: Size, shrink: Float): CardPose {
    val along = ((finger.x - down.x) * side).coerceIn(0f, page.width)
    val scale = 1f - shrink * along / page.width
    // Up and down it follows only once it is under way: a page barely moved does not slide off its place.
    val y = down.y + (finger.y - down.y) * loose(along, page)
    return CardPose(
        down.x + side * along - (down.x - from.left) * scale, y - (down.y - from.top) * scale,
        from.width * scale, from.height * scale, from.melt,
    )
}

/** How fast that card goes, with the finger at [speed] px/s. */
internal fun heldSpeed(from: CardPose, down: Offset, finger: Offset, speed: Offset, side: Float, page: Size, shrink: Float): CardPose {
    val along = (finger.x - down.x) * side
    if (along <= 0f || along >= page.width) return CardPose.STILL
    val scaling = -shrink * speed.x * side / page.width
    // Early in a drag the vertical weight itself changes as the finger moves sideways.
    val span = page.width * VERTICAL_RAMP
    val t = (along / span).coerceAtMost(1f)
    val weightSpeed = 6f * t * (1f - t) * speed.x * side / span
    val vertical = speed.y * loose(along, page) + (finger.y - down.y) * weightSpeed
    return CardPose(
        speed.x - (down.x - from.left) * scaling, vertical - (down.y - from.top) * scaling,
        from.width * scaling, from.height * scaling, 0f,
    )
}

private const val VERTICAL_RAMP = 0.15f
private fun loose(along: Float, page: Size) = smooth(along / page.width, 0f, VERTICAL_RAMP)

/**
 * A spring without a bounce, [t] seconds after it left [from] at [speed] for [to]. The card's longer side goes
 * [ahead] times as fast: into a cover, what the page holds under its picture is cut away before the card is put
 * down, rather than showing under the cover to the last.
 */
internal class CardSpring(private val from: CardPose, private val speed: CardPose, stiffness: Float, private val tall: Boolean = true, private val ahead: Float = 1f) {
    private val w = sqrt(stiffness)

    fun at(to: CardPose, t: Float): CardPose = each(to) { d, v, end, w -> end + (d + (v + w * d) * t) * exp(-w * t) }

    fun speedAt(to: CardPose, t: Float): CardPose = each(to) { d, v, _, w -> (v - w * (v + w * d) * t) * exp(-w * t) }

    private inline fun each(to: CardPose, f: (d: Float, v: Float, end: Float, w: Float) -> Float) = CardPose(
        f(from.left - to.left, speed.left, to.left, w), f(from.top - to.top, speed.top, to.top, w),
        f(from.width - to.width, speed.width, to.width, if (tall) w else w * ahead), f(from.height - to.height, speed.height, to.height, if (tall) w * ahead else w),
        f(from.melt - to.melt, speed.melt, to.melt, w),
    )
}

/** The covers on one page that open pages of their own, and where that page is. */
@Stable
internal class ZoomSources {
    val all = ArrayList<ZoomSource>()

    /** The page these lie on, once it was placed. */
    var page: LayoutCoordinates? = null

    /** A picture runs out over the page's edges: drawn any smaller, the page would end in a visible line. */
    var bleeds = false

    /** How much taller than the page is wide its picture stands, px: that much the cover is drawn larger there. Null: no picture on top. */
    var deeper: Float? = null

    /** The cover in sight that opens [address]; of several (an album on two shelves) the one nearest [near]. */
    fun find(address: String, near: Offset?): ZoomSource? {
        val page = page?.takeIf { it.isAttached } ?: return null
        val sight = Rect(0f, 0f, page.size.width.toFloat(), page.size.height.toFloat())
        return all.filter { it.address == address && it.bounds(page)?.overlaps(sight) == true }
            .minByOrNull { s -> if (near == null) 0f else (s.bounds(page)!!.center - near).getDistanceSquared() }
    }
}

internal val LocalZoomSources = staticCompositionLocalOf<ZoomSources?> { null }

/**
 * This is the cover of the page at [address] (its route, filled in): opened, that page grows out of it, and it goes
 * back into it. [radius] is the corner the cover is drawn with. It costs nothing until such a page opens.
 */
fun Modifier.opensFrom(address: String?, radius: Dp): Modifier = if (address == null) this else this then ZoomSourceElement(address, radius)

private data class ZoomSourceElement(val address: String, val radius: Dp) : ModifierNodeElement<ZoomSource>() {
    override fun create() = ZoomSource(address, radius)
    override fun update(node: ZoomSource) { node.address = address; node.radius = radius }
    override fun InspectorInfo.inspectableProperties() { name = "opensFrom"; properties["address"] = address }
}

internal class ZoomSource(var address: String, var radius: Dp) : Modifier.Node(), DrawModifierNode, CompositionLocalConsumerModifierNode {
    private var home: ZoomSources? = null

    /** What the page takes along of this cover: drawn into it, and not here, until it is given back. */
    private var lent: GraphicsLayer? = null

    override fun onAttach() { home = currentValueOf(LocalZoomSources)?.also { it.all += this } }
    override fun onDetach() { home?.all?.remove(this); home = null; lent = null }

    /** Where it is on [page] with that page whole, in sight or not. */
    fun bounds(page: LayoutCoordinates): Rect? {
        if (!isAttached || !page.isAttached) return null
        val here = requireLayoutCoordinates()
        return if (here.isAttached) page.localBoundingBoxOf(here, clipBounds = false).takeIf { it.width > 0f && it.height > 0f } else null
    }

    fun corner(): Float = with(requireDensity()) { radius.toPx() }

    fun lend(): GraphicsLayer = requireGraphicsContext().createGraphicsLayer().also { lent = it; invalidateDraw() }

    fun giveBack(layer: GraphicsLayer) {
        if (lent === layer) lent = null
        if (isAttached) { requireGraphicsContext().releaseGraphicsLayer(layer); invalidateDraw() }
    }

    override fun ContentDrawScope.draw() {
        val layer = lent
        if (layer == null) drawContent() else layer.record { this@draw.drawContent() }
    }
}

/**
 * One page between its cover and the whole screen: a card that a finger holds by the point it took, and that a
 * spring carries on from there at the finger's speed. It can be taken hold of again at any moment. The page stays
 * live and is only drawn smaller, cut to the cover's shape on its last stretch while the cover's own picture comes
 * in over it, so the card is the cover before it is put down.
 */
@Stable
internal class PageZoom(
    private val sources: ZoomSources, private var source: ZoomSource?, private val address: String, private val page: Size,
    /** The page's own. */
    private val own: ZoomSources,
    private val opening: Boolean,
) {
    private val tall = page.height >= page.width
    private val whole = CardPose(0f, 0f, page.width, page.height, 0f)
    private var cover: CardPose = coverPose() ?: whole.faded(stage.zoom.under)
    private var corner = source?.corner() ?: 0f
    private var speed = CardPose.STILL

    /** The cover's own picture, drawn over the page by [picture]. */
    var lent: GraphicsLayer? by mutableStateOf(source?.lend())
        private set

    var pose by mutableStateOf(if (opening) cover else whole)
        private set

    /** Where its cover is, for telling it from another of the same page later. */
    val at: Offset get() = Offset(cover.left + cover.width / 2, cover.top + cover.height / 2)

    private var from = whole
    private var down = Offset.Zero
    private var finger = Offset.Zero
    private var side = 1f

    private fun coverPose() = sources.page?.let { source?.bounds(it) }?.let { CardPose(it, 1f) }

    /** The cover as it is now: its row may have been laid out anew while the page was up. */
    private fun seekCover() {
        coverPose()?.let { cover = it; return }
        val other = sources.find(address, at) ?: return
        lent?.let { source?.giveBack(it) }
        source = other
        lent = other.lend()
        corner = other.corner()
        coverPose()?.let { cover = it }
    }

    fun take(at: Offset, side: Float) {
        from = pose; down = at; finger = at; this.side = side; speed = CardPose.STILL
    }

    fun follow(at: Offset) {
        finger = at
        pose = heldPose(from, down, at, side, page, stage.zoom.shrink)
    }

    /** The finger let go at [speed] px/s. */
    fun letGo(speed: Offset) { this.speed = heldSpeed(from, down, finger, speed, side, page, stage.zoom.shrink) }

    /** The rest of the way by itself, [into] the cover or back to the whole screen. */
    suspend fun fly(into: Boolean) {
        val landing = into && source != null
        val endPose = if (into && !landing) pose.faded(stage.zoom.under) else whole
        val spring = CardSpring(pose, speed, stage.zoom.stiffness, tall, if (landing) AHEAD else 1f)
        // A page opened is drawn for the first time in this frame and the next, however long they take.
        if (opening && !into) withFrameNanos {}
        var last = withFrameNanos { it }
        var t = 0f
        while (true) {
            val there = withFrameNanos { now ->
                // No frame counts for longer than two, so a slow one slows the page down instead of skipping it.
                t += ((now - last) / 1e9f).coerceIn(0f, 1f / 30)
                last = now
                if (source != null) seekCover()
                val end = if (landing) cover else endPose
                val next = spring.at(end, t)
                speed = spring.speedAt(end, t)
                val done = next.off(end) < 1f && speed.off(CardPose.STILL) < 60f
                pose = if (done) end else next
                done
            }
            if (there) return
        }
    }

    /** The cover shows itself again. */
    fun end() {
        lent?.let { source?.giveBack(it) }
        lent = null
    }

    /** How far the page is from filling the screen, on its way to its cover's size. */
    private fun away(): Float = ((page.width - pose.width) / (page.width - cover.width).coerceAtLeast(1f)).coerceIn(0f, 1f)

    /** Draws the page as the card it is now, and the cover's picture to fit it. */
    fun card(layer: GraphicsLayerScope) = with(layer) {
        val p = pose
        // The card shows the page's top left, as wide as the card is (or as high, on a screen on its side).
        val scale = (if (tall) p.width / page.width else p.height / page.height).coerceAtLeast(0.001f)
        transformOrigin = TransformOrigin(0f, 0f)
        scaleX = scale
        scaleY = scale
        translationX = p.left
        translationY = p.top
        val lifted = smooth((page.width - p.width) / page.width, 0f, 0.06f)
        val melt = if (source == null) 0f else p.melt.coerceIn(0f, 1f)
        if (source == null) alpha = 1f - smooth(p.melt, 0f, 1f)
        val round = stage.zoom.corner.dp.toPx() * lifted * (1f - melt) + corner * melt
        clip = true
        // Never less of the page than the cover's own shape, nor more than there is of it.
        val width = (if (tall) p.width else maxOf(p.width, p.height * cover.width / cover.height)).div(scale).coerceAtMost(page.width)
        val height = (if (tall) maxOf(p.height, p.width * cover.height / cover.width) else p.height).div(scale).coerceAtMost(page.height)
        shape = PageCutout(width, height, round / scale)
        shadowElevation = LIFT.toPx() * lifted * (1f - melt) / scale
        lent?.let {
            val across = if (it.size.width > 0) it.size.width.toFloat() else cover.width
            val down = if (it.size.height > 0) it.size.height.toFloat() else cover.height
            // Over the page's own picture it comes in at that picture's size, so the two are one, and only once it
            // hides it does it take the cover's.
            val larger = 1f + (own.deeper ?: 0f) / page.width * (1f - smooth(melt, stage.zoom.meltTo, 1f))
            val fit = if (tall) width / across * larger else height / down
            it.pivotOffset = Offset.Zero
            it.scaleX = fit
            it.scaleY = fit
            it.translationX = if (tall) (width - across * fit) / 2 else 0f
            it.alpha = smooth(melt, stage.zoom.meltFrom, stage.zoom.meltTo)
        }
    }

    /** Draws the page under the card: a little smaller while the card covers it, whole once the card is in its cover. */
    fun under(layer: GraphicsLayerScope) {
        if (source == null || sources.bleeds) return
        val scale = stage.zoom.under + (1f - stage.zoom.under) * away()
        layer.scaleX = scale
        layer.scaleY = scale
    }

    private companion object {
        val LIFT = 16.dp
        const val AHEAD = 2.1f
    }
}

/** The card's part of its page, from the page's top left. */
private data class PageCutout(val width: Float, val height: Float, val corner: Float) : Shape {
    override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density): Outline =
        Outline.Rounded(RoundRect(0f, 0f, width, height, CornerRadius(minOf(corner, width / 2, height / 2))))
}
