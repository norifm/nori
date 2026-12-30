package dev.nori.music.app.ui

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.nori.music.data.Pending
import kotlin.math.roundToInt

/**
 * A key for each of the queue's rows that stays with its song when songs before it come and go, so a row
 * taken out leaves and the rows under it close up (rather than every row below changing key, and so
 * content, in place). A song in the queue twice is told apart by how many times it came before.
 */
internal fun queueKeys(ids: List<String>): List<String> {
    val seen = HashMap<String, Int>()
    return ids.map { id -> "$id#${seen.merge(id, 1, Int::plus)}" }
}

/**
 * Where the row held at [from] would land [offset] pixels away, rows [rowHeight] tall, in a list of [size],
 * no higher than row [first] (the songs already played and the one playing stay where they are). A song already
 * played goes back among those to come, past the one playing with [extra] more in its row, or stays where it was.
 */
internal fun reorderTarget(from: Int, offset: Float, rowHeight: Float, size: Int, first: Int = 0, extra: Float = 0f): Int {
    if (rowHeight <= 0f) return from
    val last = (size - 1).coerceAtLeast(0)
    val now = first - 1
    if (from < now) {
        if (offset < (now - from - 0.5f) * rowHeight) return from
        // In the place of the song playing, which moves up a row: right after it.
        return (from + ((offset - extra) / rowHeight).roundToInt()).coerceIn(now, last)
    }
    return (from + (offset / rowHeight).roundToInt()).coerceIn(first.coerceIn(0, last).coerceAtMost(from), last)
}

/**
 * Whether a queue come to rest is resting on the song playing, and so follows it to its next row: the row
 * at its top ([top], a row key) is that song's ([playing]), or the list is at its end ([atEnd]), where the
 * song could not be brought any higher. A list the user left anywhere else stays where they put it.
 */
internal fun queueFollows(top: Any?, playing: Any?, atEnd: Boolean): Boolean = playing != null && (top == playing || atEnd)

/**
 * How far row [at] is drawn from its place while the row at [from] is held [offset] pixels away: the held
 * row follows the finger, and the rows it has passed step out of its way, a row each.
 */
internal fun reorderShift(at: Int, from: Int, target: Int, offset: Float, rowHeight: Float): Float = when {
    at == from -> offset
    at in (from + 1)..target -> -rowHeight
    at in target until from -> rowHeight
    else -> 0f
}

/**
 * An item at [from] is laid out at [to] in the next frame, where a drag has drawn it already. A lazy list keeps
 * its place by the item at its top, and would scroll after one that goes, or past one that comes in over it.
 */
internal fun androidx.compose.foundation.lazy.LazyListState.landing(from: Int, to: Int) {
    val top = firstVisibleItemIndex
    if (from == top || (from > top && to <= top)) requestScrollToItem(top, firstVisibleItemScrollOffset)
}

/** Rows per second at the list edge. A short viewport still has a neutral middle. */
internal fun queueScrollSpeed(y: Float, height: Float, row: Float): Float {
    val band = minOf(row, height / 4f)
    if (band <= 0f) return 0f
    val depth = when {
        y < band -> y - band
        y > height - band -> y - (height - band)
        else -> 0f
    }
    return 10f * (depth / band).coerceIn(-1f, 1f)
}

/** A normal move changes the list. A shuffled move changes only the play order. */
internal data class QueueOrder(val songs: List<*>, val order: List<Int>)

/**
 * The queue panel's drag to reorder. Written by the gesture and read where the rows are drawn
 * ([shift], from a `graphicsLayer`), so a frame of the drag moves layers and recomposes no row.
 * Nothing is reordered until the finger lifts: the drop is animated to its slot, sent, and the rows keep
 * their drawn places until the player has answered the move ([landing]) - on that frame they are laid out
 * where they were drawn, so nothing jumps.
 */
@Stable
internal class QueueDrag {
    /** The row held, by its place in the list as drawn; null while none is. */
    var from by mutableStateOf<Int?>(null)
    /** The key of the row lifted by the drag, as long as it is ([lift] above 0: it settles after the drop). */
    var liftKey by mutableStateOf<String?>(null)
    val offset = mutableFloatStateOf(0f)
    val lift = mutableFloatStateOf(0f)
    // LazyColumn can place a pinned row just outside the viewport, regardless of how far
    // we scrolled. Keep its actual placement separate from the distance through the queue.
    var startTop = 0f
    var placedTop by mutableFloatStateOf(0f)
    var scrolled by mutableFloatStateOf(0f)
    val translation: Float get() = startTop - placedTop + offset.floatValue - scrolled
    var rowHeight by mutableFloatStateOf(0f)
    var size = 0
    /** The ids of the rows as drawn: a drop into another list than the one it was picked up in moves nothing. */
    var rows: List<String> = emptyList()
    /** Each row's height where they differ (a short list in a plate); [rowHeight] elsewhere. */
    val heights = HashMap<Int, Float>()
    /** A drop was just laid out: the rows are already where they were drawn, and do not slide there. */
    var settling by mutableStateOf(false)
    /** The highest row a drop may land on: the one after the song playing. */
    var first = 0
    /** The height of the song playing's item, which has the captions around it too. */
    var nowHeight by mutableFloatStateOf(0f)
    private val extra get() = if (nowHeight > 0f) (nowHeight - rowHeight).coerceAtLeast(0f) else 0f
    /** The move a drop sent, against the queue it was drawn from: the rows hold their places until it is answered. */
    var landing by mutableStateOf<Pending<QueueOrder>?>(null)

    /** Where the row held would land; null while none is held. */
    fun target(): Int? = from?.let { reorderTarget(it, offset.floatValue, rowHeight, size, first, extra) }

    /** Picks up row [at] of a list whose [heights] are known. */
    fun lift(at: Int) {
        rowHeight = heights[at] ?: rowHeight
        from = at
    }

    /** How far from its place row [at] lies once it is at [target]: past the rows between. */
    fun rest(at: Int, target: Int): Float = when {
        target > at -> (at + 1..target).fold(if (at < first - 1) extra else 0f) { sum, i -> sum + (heights[i] ?: rowHeight) }
        else -> -(target until at).fold(0f) { sum, i -> sum + (heights[i] ?: rowHeight) }
    }

    /** How far a row other than the one held steps aside; the held row's own is [offset]. */
    fun step(at: Int): Float {
        val held = from ?: return 0f
        return if (at == held) 0f else reorderShift(at, held, target() ?: held, offset.floatValue, rowHeight)
    }

    /**
     * The held row moved [dy] pixels, kept between the first and last places it can land in. Returns
     * whether that changed where it would land.
     */
    fun moveBy(dy: Float): Boolean {
        val held = from ?: return false
        val was = target()
        val top = (first.coerceAtMost(held) - held) * rowHeight
        val bottom = (size - 1 - held).coerceAtLeast(0) * rowHeight + if (held < first - 1) extra else 0f
        offset.floatValue = (offset.floatValue + dy).coerceIn(top, bottom.coerceAtLeast(top))
        return target() != was
    }

    /**
     * Whether a drop has landed: the queue on the page is another than the one it was sent against, or the
     * player has answered the move ([answered], read in the same composition as [queue]) and left it as it was.
     */
    fun landed(queue: QueueOrder, answered: Long): Boolean = landing?.let { it.asked != queue || it.answeredBy(answered) } == true

    fun clear() {
        from = null
        scrolled = 0f
        offset.floatValue = 0f
        landing = null
    }
}

/**
 * The undo for what was taken out of the queue: the last removal only, offered for a few seconds. [T] is
 * what it took. [shown] is what the undo offers; [returning] is the row coming back, which slides in from
 * the side it left by ([Taken.side]: -1 left, 1 right, 0 it fades in, as after the × button). A removal
 * with no row of its own (a clear) has no [Taken.key] and slides nothing in.
 */
@Stable
internal class QueueUndo<T> {
    class Taken<T>(val item: T, val index: Int, val key: String?, val side: Float)

    var shown by mutableStateOf<Taken<T>?>(null)
        private set
    var returning by mutableStateOf<Taken<T>?>(null)
        private set

    /** [item], at list [index] and with row [key], was taken out; it replaces any undo still offered. */
    fun took(item: T, index: Int, key: String?, side: Float): Taken<T> = Taken(item, index, key, side).also { shown = it; returning = null }

    /** The undo pressed: what to put back, once; its row is then [returning] until it has [arrived]. */
    fun undo(): Taken<T>? {
        val t = shown ?: return null
        shown = null
        returning = t.takeIf { it.key != null }
        return t
    }

    /** The time for [t] is up; a later removal's undo stays. */
    fun expire(t: Taken<T>) {
        if (shown === t) shown = null
    }

    /** The row [key] is back on screen (or will not slide in): nothing is returning any more. */
    fun arrived(key: String) {
        if (returning?.key == key) returning = null
    }
}
