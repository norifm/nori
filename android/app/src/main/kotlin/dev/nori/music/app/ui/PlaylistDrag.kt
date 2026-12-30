package dev.nori.music.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.MutatePriority
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.LocalPinnableContainer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

@Composable
internal fun ReorderHandle(at: Int, size: Int, move: (Int, Int) -> Unit, modifier: Modifier) {
    val ink = MaterialTheme.colorScheme.onSurfaceVariant
    val words = say
    Canvas(modifier.size(40.dp).semantics {
        contentDescription = words.reorder
        customActions = buildList {
            if (at > 0) add(CustomAccessibilityAction(words.moveUp) { move(at, at - 1); true })
            if (at + 1 < size) add(CustomAccessibilityAction(words.moveDown) { move(at, at + 1); true })
        }
    }) {
        val x = 7.dp.toPx()
        for (i in -1..1) {
            val y = center.y + i * 4.dp.toPx()
            drawLine(ink, Offset(center.x - x, y), Offset(center.x + x, y), 1.5.dp.toPx(), StrokeCap.Round)
        }
    }
}

/** The grip owns a vertical drag. The rest of the song keeps its swipe, menu and scrolling gestures. */
internal class PlaylistDrag(private val list: LazyListState) {
    val drag = QueueDrag()
    /** Moves a row of the list as drawn; set with it. */
    var move: (Int, Int) -> Unit = { _, _ -> }

    @Composable
    fun row(motion: Modifier, at: Int): Modifier {
        val held = drag.from == at
        val aside = rowAside(drag, at)
        val layer = motion.zIndex(if (held) 1f else 0f)
            .onPlaced { if (held) drag.placedTop = it.positionInParent().y }
            .graphicsLayer { translationY = if (drag.from == at) drag.translation else aside() }
        return if (held) layer.background(MaterialTheme.colorScheme.surfaceContainerHigh) else layer
    }

    @Composable
    fun Handle(at: Int, key: String) {
        val container = LocalPinnableContainer.current
        val scope = rememberCoroutineScope()
        val haptics = LocalHapticFeedback.current
        val inset = with(LocalDensity.current) { LocalChromeInset.current.toPx() }
        ReorderHandle(at, drag.size, { from, to -> move(from, to) }, Modifier.pointerInput(drag, at, key, drag.rows, inset) {
            awaitEachGesture {
                val down = awaitFirstDown()
                if (drag.from != null || list.isScrollInProgress) return@awaitEachGesture
                val info = list.layoutInfo
                val item = info.visibleItemsInfo.firstOrNull { it.key == key } ?: return@awaitEachGesture
                down.consume()
                val pin = container?.pin()
                drag.startTop = (item.offset - info.viewportStartOffset).toFloat()
                drag.placedTop = drag.startTop
                drag.rowHeight = item.size.toFloat()
                drag.from = at
                var finger = drag.startTop + drag.rowHeight / 2
                var scrolling: Job? = null
                var target = at
                fun head(): Float {
                    val layout = list.layoutInfo
                    val header = layout.visibleItemsInfo.firstOrNull { it.key == "hero-head" } ?: return 0f
                    return (header.offset + header.size - layout.viewportStartOffset).toFloat()
                }
                fun bottom() = list.layoutInfo.viewportSize.height - inset
                fun advance() {
                    val top = head()
                    val y = (finger - drag.rowHeight / 2).coerceIn(top, maxOf(top, bottom() - drag.rowHeight))
                    if (drag.moveBy(y - drag.startTop + drag.scrolled - drag.offset.floatValue)) {
                        haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                    }
                }
                fun speed(): Float {
                    val top = head()
                    val rate = queueScrollSpeed(finger - top, bottom() - top, drag.rowHeight)
                    val slot = drag.target() ?: return 0f
                    return when {
                        rate < 0 && slot > 0 && list.canScrollBackward -> rate
                        rate > 0 && slot < drag.size - 1 && list.canScrollForward -> rate
                        else -> 0f
                    }
                }
                try {
                    while (true) {
                        val change = awaitPointerEvent().changes.singleOrNull() ?: break
                        if (change.id != down.id || change.isConsumed) break
                        finger += change.positionChange().y
                        change.consume()
                        if (!change.pressed) {
                            target = drag.target() ?: at
                            break
                        }
                        advance()
                        if (speed() != 0f && scrolling?.isActive != true) scrolling = scope.launch {
                            list.scroll(MutatePriority.UserInput) {
                                var last = withFrameNanos { it }
                                while (speed() != 0f) {
                                    val time = withFrameNanos { it }
                                    val seconds = (time - last).coerceAtMost(50_000_000L) / 1_000_000_000f
                                    last = time
                                    val consumed = scrollBy(speed() * drag.rowHeight * seconds)
                                    if (consumed == 0f) break
                                    drag.scrolled += consumed
                                    advance()
                                }
                            }
                        }
                    }
                } finally {
                    scrolling?.cancel()
                    scope.launch {
                        drag.land(target) { from, to ->
                            // The songs follow the page's head and bar.
                            val first = info.visibleItemsInfo.first { it.key == key }.index - at
                            list.landing(first + from, first + to)
                            move(from, to)
                        }
                    }.invokeOnCompletion { pin?.release() }
                }
            }
        })
    }
}
