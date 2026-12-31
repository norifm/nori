package dev.nori.music.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animate
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.zIndex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** This list with the row at [from] at [to], the rows between closing up. */
internal fun <T> List<T>.moved(from: Int, to: Int): List<T> = toMutableList().apply { add(to, removeAt(from)) }

/**
 * A list in the order this screen moved its rows to, ahead of the server or the store that is still taking
 * the moves. A row dropped is never shown back where it came from: each state the moves pass through is
 * known, so the list catching up with one changes nothing on screen, and a list that is none of them (a
 * change made elsewhere) shows as it is.
 */
@Stable
internal class RowMoves {
    private class Step(val from: Int, val to: Int, val ids: List<String>)

    /** The list before the first move not known done yet, and each move since with what it makes. */
    private var base by mutableStateOf<List<String>?>(null)
    private var steps by mutableStateOf<List<Step>>(emptyList())

    /** The moves [ids], the list as it is stored, does not have yet; null when it is none of the known states. */
    private fun after(ids: List<String>): List<Step>? {
        // The last one: a move of a song past its twin leaves the list equal.
        val at = steps.indexOfLast { it.ids == ids }
        return if (at >= 0) steps.drop(at + 1) else steps.takeIf { ids == base }
    }

    /** [now], the list as it is stored, with the moves it does not have yet. */
    fun <T> over(now: List<T>, id: (T) -> String): List<T> {
        if (steps.isEmpty()) return now
        return after(now.map(id)).orEmpty().fold(now) { rows, step -> rows.moved(step.from, step.to) }
    }

    /** The stored list is [ids] now: the moves it has are done, and one that is none of theirs ends them all. */
    fun seen(ids: List<String>) {
        if (steps.isEmpty()) return
        val left = after(ids).orEmpty()
        if (left.size == steps.size) return
        base = ids
        steps = left
    }

    /** The row at [from] was moved to [to] in the list shown, [ids]. */
    fun moved(ids: List<String>, from: Int, to: Int) {
        if ((steps.lastOrNull()?.ids ?: base) != ids) {
            base = ids
            steps = emptyList()
        }
        steps = steps + Step(from, to, ids.moved(from, to))
    }

    /** A move was refused or failed: the list shows as it is stored. */
    fun failed() {
        steps = emptyList()
    }
}

/** [now] with the moves made on this screen and not stored yet ([RowMoves.over]). */
@Composable
internal fun <T> RowMoves.shown(now: List<T>, id: (T) -> String): List<T> {
    SideEffect { seen(now.map(id)) }
    return over(now, id)
}

/**
 * Lets go of the held row over [target]: it glides into that slot, and [move] then changes the list in the
 * frame that ends the drag, so every row is laid out where it was already drawn. With [target] where it
 * began, or the list changed meanwhile ([QueueDrag.rows]), nothing moves.
 */
internal suspend fun QueueDrag.land(target: Int, move: (Int, Int) -> Unit) {
    val at = from ?: return
    val list = rows
    try {
        val rest = rest(at, target)
        // Back home from a list scrolled away, there is no way to show.
        if ((target != at || scrolled == 0f) && !AppMotion.reduce) animate(offset.floatValue, rest, animationSpec = AppMotion.settle()) { v, _ -> offset.floatValue = v }
        if (target != at && rows == list) move(at, target)
    } finally {
        // Another grip can start a drag during the layout frames below.
        clear()
    }
    settling = true
    try {
        // Until the list was laid out in its new order: its rows must not also slide there.
        repeat(2) { withFrameNanos { } }
    } finally {
        settling = false
    }
}

/** How far row [at] is drawn from its place, animated as the held one passes it; read it in a layer. */
@Composable
internal fun rowAside(drag: QueueDrag, at: Int): () -> Float {
    val step by remember(drag, at) { derivedStateOf { drag.step(at) } }
    val aside = remember(drag, at) { Animatable(0f) }
    LaunchedEffect(aside, step) { if (drag.from == null) aside.snapTo(0f) else aside.animateTo(step, AppMotion.settle()) }
    return { if (drag.from == null) 0f else aside.value }
}

/** Row [at] of a short list in a plate: it follows the finger while held, and steps aside for the one that is. */
@Composable
internal fun Modifier.reordered(drag: QueueDrag, at: Int): Modifier {
    val aside = rowAside(drag, at)
    return onPlaced { drag.heights[at] = it.size.height.toFloat() }
        .zIndex(if (drag.from == at) 1f else 0f)
        .graphicsLayer { translationY = if (drag.from == at) drag.offset.floatValue else aside() }
}

/** The grip of row [at] of a short list. With [tap], the row lifts only once the finger moves, and a tap calls it. */
@Composable
internal fun Modifier.reorderGrip(drag: QueueDrag, at: Int, scope: CoroutineScope, move: (Int, Int) -> Unit, tap: (() -> Unit)? = null): Modifier {
    val moving by rememberUpdatedState(move)
    val tapped by rememberUpdatedState(tap)
    return pointerInput(drag, at, drag.rows) {
        awaitEachGesture {
            val down = awaitFirstDown()
            if (drag.from != null) return@awaitEachGesture
            // Own the grip from the first movement, so a downward drag cannot dismiss a sheet.
            down.consume()
            var target = at
            var distance = 0f
            if (tapped == null) drag.lift(at)
            try {
                while (true) {
                    val change = awaitPointerEvent().changes.singleOrNull() ?: break
                    if (change.id != down.id || change.isConsumed) break
                    val dy = change.positionChange().y
                    change.consume()
                    if (!change.pressed) {
                        if (drag.from == null) tapped?.invoke() else target = drag.target() ?: at
                        break
                    }
                    distance += dy
                    if (drag.from != null) drag.moveBy(dy)
                    else if (kotlin.math.abs(distance) > viewConfiguration.touchSlop) {
                        drag.lift(at)
                        drag.moveBy(distance)
                    }
                }
            } finally {
                if (drag.from != null) scope.launch { drag.land(target) { from, to -> moving(from, to) } }
            }
        }
    }
}
