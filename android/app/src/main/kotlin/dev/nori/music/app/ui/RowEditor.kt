package dev.nori.music.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import kotlinx.coroutines.launch

/** Which shelves Home has, and in what order (Settings, Appearance). */
@Composable
fun HomeRows(settings: SettingsViewModel) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    // Which rows are left out, and where one switched on or off goes, are the core's (browse.rs).
    RowEditor(
        say.homeRowsTitle, prefs.homeRows, remember(prefs.homeRows) { dev.nori.music.ffi.settings.homeRowsHidden(prefs.homeRows) },
        key = { it.name }, label = say::homeRow,
        onToggle = { row, on -> settings.update { p -> p.copy(homeRows = dev.nori.music.ffi.settings.homeRowsToggled(p.homeRows, row, on)) } },
        onMove = settings::moveHomeRow,
    )
}

/**
 * A page's rows to show, hide and order: [shown] in their order, each with its switch, then the [hidden]
 * ones. A row is picked up by holding it anywhere, not by a handle at its edge - there is nothing else
 * to do to a row here, so the whole row may as well be the grip. A long press is what starts it, because
 * the list itself scrolls and a plain drag could not mean both.
 */
@Composable
private fun <T> RowEditor(
    title: String, shown: List<T>, hidden: List<T>, key: (T) -> String, label: (T) -> String,
    onToggle: (T, Boolean) -> Unit, onMove: (Int, Int) -> Unit,
) {
    // Moved here first: the settings take a drop a moment later, and no row may step back meanwhile.
    val moves = remember { RowMoves() }
    val rows = moves.shown(shown, key)
    val ids = remember(rows) { rows.map(key) }
    val drag = remember { QueueDrag() }.apply { size = ids.size; this.rows = ids }
    val scope = rememberCoroutineScope()
    val move by rememberUpdatedState { from: Int, to: Int -> moves.moved(ids, from, to); onMove(from, to) }
    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current

    // The held row is lifted over its neighbours, so it needs the plate's own colour behind its words.
    val plate = MaterialTheme.colorScheme.surfaceContainer
    Column(Modifier.fillMaxSize()) {
        LargeTitle(title)
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = LocalChromeInset.current)) {
            GroupLabel(say.holdARowToMoveIt)
            GroupCard {
                rows.forEachIndexed { i, row ->
                    androidx.compose.runtime.key(key(row)) {
                        val dragged = drag.from == i
                        val at by rememberUpdatedState(i)
                        fun land(target: Int?) { scope.launch { drag.land(target ?: at) { from, to -> move(from, to) } } }
                        GroupRow(
                            label(row),
                            modifier = Modifier
                                .reordered(drag, i)
                                .graphicsLayer { if (dragged) { scaleX = 1.02f; scaleY = 1.02f } }
                                .background(if (dragged) plate else androidx.compose.ui.graphics.Color.Transparent)
                                .pointerInput(row, ids) {
                                    detectDragGesturesAfterLongPress(
                                        onDragStart = {
                                            if (drag.from == null) {
                                                drag.lift(at)
                                                haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                                            }
                                        },
                                        onDragEnd = { if (drag.from == at) land(drag.target()) },
                                        onDragCancel = { if (drag.from == at) land(null) },
                                    ) { change, by ->
                                        change.consume()
                                        if (drag.from == at && drag.moveBy(by.y)) haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                    }
                                },
                            divider = i < rows.lastIndex,
                        ) {
                            // Turning a row off leaves it in the list below rather than taking it away, so it is
                            // clear where it went and how to have it back.
                            NoriSwitch(true, { _ -> onToggle(row, false) })
                        }
                    }
                }
            }
            if (hidden.isNotEmpty()) {
                GroupLabel(say.notShown)
                GroupCard {
                    hidden.forEachIndexed { i, row ->
                        // It comes back at the end of the list, where it can be seen, and can be carried up from there.
                        GroupRow(label(row), divider = i < hidden.lastIndex) { NoriSwitch(false, { _ -> onToggle(row, true) }) }
                    }
                }
            }
        }
    }
}
