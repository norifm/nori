package dev.nori.music.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.zIndex
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.settings.server

/** Which sections the open profile's Library page has, and in what order (Settings, Appearance). */
@Composable
fun LibrarySections(settings: SettingsViewModel) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    val offered = LocalRules.current.sections
    val chosen = prefs.server?.librarySections
    // Which are left out, and where one switched on goes, are the core's.
    val shown = remember(offered, chosen) { dev.nori.music.ffi.settings.librarySectionsShown(offered, chosen) }
    val hidden = remember(offered, chosen) { dev.nori.music.ffi.settings.librarySectionsHidden(offered, chosen) }
    RowEditor(
        say.librarySectionsTitle, shown, hidden,
        key = { it.name }, label = say::librarySection,
        onToggle = settings::showLibrarySection,
        onMove = { from, to -> settings.placeLibrarySection(shown[from], shown[to]) },
    )
}

/** Which of the full player's controls show, and in what order (Settings, Appearance). */
@Composable
fun PlayerControls(settings: SettingsViewModel) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    RowEditor(
        say.playerControlsTitle, prefs.playerControls, remember(prefs.playerControls) { dev.nori.music.ffi.settings.playerControlsHidden(prefs.playerControls) },
        key = { it.name }, label = say::playerControl,
        onToggle = settings::showPlayerControl,
        onMove = settings::movePlayerControl,
    )
}

/** Which columns the song tables show, and in what order (Settings, Appearance). */
@Composable
fun Columns(settings: SettingsViewModel) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    // Title cannot be hidden; the core puts it back where it sits among the others.
    RowEditor(
        say.columnsTitle, prefs.songColumns, remember(prefs.songColumns) { dev.nori.music.ffi.settings.songColumnsHidden(prefs.songColumns) },
        key = { it.name }, label = say::songColumn,
        onToggle = { column, on -> settings.update { p -> p.copy(songColumns = dev.nori.music.ffi.settings.songColumnsToggled(p.songColumns, column, on)) } },
        onMove = settings::moveColumn,
        onReset = { settings.set("columnReset", "") },
    )
}

/**
 * A page's rows to show, hide and order: [shown] in their order, each with its switch, then the [hidden]
 * ones. A row is picked up by holding it anywhere, not by a handle at its edge - there is nothing else
 * to do to a row here, so the whole row may as well be the grip. A long press is what starts it, because
 * the list itself scrolls and a plain drag could not mean both.
 */
@Composable
internal fun <T> RowEditor(
    title: String, shown: List<T>, hidden: List<T>, key: (T) -> String, label: (T) -> String,
    onToggle: (T, Boolean) -> Unit, onMove: (Int, Int) -> Unit, onReset: (() -> Unit)? = null,
    /** A shown row's own page, opened by a tap. */
    onOpen: ((Int) -> Unit)? = null,
    /** Under the shown rows: adding one. */
    footer: (@Composable () -> Unit)? = null,
    /** Drawn in a sheet, under its title, not as a page. */
    inSheet: Boolean = false,
) {
    // Tracked by which row is being held, never by its position: the position changes the instant the
    // list reorders, and a gesture keyed on that is cancelled mid-drag - which is why a row could only
    // be moved one place per press. The offset keeps the held row under the finger while the rest slide
    // past it, so the gap follows the finger instead of the row snapping away from it.
    var held by remember { mutableStateOf<T?>(null) }
    var dragOffset by remember { mutableFloatStateOf(0f) }
    var rowHeight by remember { mutableFloatStateOf(0f) }
    // The list as it is now, for a drag that began when it was another order.
    val order by rememberUpdatedState(shown)
    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current

    // The held row is lifted over its neighbours, so it needs the plate's own colour behind its words.
    val plate = MaterialTheme.colorScheme.surfaceContainer
    Column(if (inSheet) Modifier else Modifier.fillMaxSize()) {
        if (inSheet) SheetTitle(title) else LargeTitle(title)
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = if (inSheet) 16.dp else LocalChromeInset.current)) {
            GroupLabel(say.holdARowToMoveIt)
            GroupCard {
                shown.forEachIndexed { i, row ->
                    androidx.compose.runtime.key(key(row)) {
                        val dragged = held == row
                        GroupRow(
                            label(row),
                            onClick = onOpen?.let { open -> { open(i) } },
                            chevron = onOpen != null,
                            modifier = Modifier
                                .zIndex(if (dragged) 1f else 0f)
                                .graphicsLayer { if (dragged) { translationY = dragOffset; scaleX = 1.02f; scaleY = 1.02f } }
                                .background(if (dragged) plate else androidx.compose.ui.graphics.Color.Transparent)
                                .onGloballyPositioned { if (rowHeight == 0f) rowHeight = it.size.height.toFloat() }
                                // Keyed on the row, which never changes, so one press can carry it the whole way.
                                .pointerInput(row) {
                                    detectDragGesturesAfterLongPress(
                                        onDragStart = {
                                            held = row; dragOffset = 0f
                                            haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                                        },
                                        onDragEnd = { held = null; dragOffset = 0f },
                                        onDragCancel = { held = null; dragOffset = 0f },
                                    ) { change, drag ->
                                        change.consume()
                                        dragOffset += drag.y
                                        val h = rowHeight.takeIf { it > 0f } ?: return@detectDragGesturesAfterLongPress
                                        var at = order.indexOf(row)
                                        while (dragOffset >= h && at < order.lastIndex) {
                                            onMove(at, at + 1); at++; dragOffset -= h
                                            haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                        }
                                        while (dragOffset <= -h && at > 0) {
                                            onMove(at, at - 1); at--; dragOffset += h
                                            haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                        }
                                    }
                                },
                            divider = i < shown.lastIndex,
                        ) {
                            // Turning a row off leaves it in the list below rather than taking it away, so it is
                            // clear where it went and how to have it back.
                            NoriSwitch(true, { _ -> onToggle(row, false) })
                        }
                    }
                }
            }
            footer?.let { GroupCard(Modifier.padding(top = 12.dp)) { it() } }
            if (hidden.isNotEmpty()) {
                GroupLabel(say.notShown)
                GroupCard {
                    hidden.forEachIndexed { i, row ->
                        // It comes back at the end of the list, where it can be seen, and can be carried up from there.
                        GroupRow(label(row), divider = i < hidden.lastIndex) { NoriSwitch(false, { _ -> onToggle(row, true) }) }
                    }
                }
            }
            if (onReset != null) {
                GroupCard {
                    GroupRow(say.useDefaultColumns, divider = false) { TextAction(say.reset, onReset) }
                }
            }
        }
    }
}
