package dev.nori.music.app.ui

import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.focusProperties
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.add
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Surface
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.MutableIntState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import kotlin.math.roundToInt
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.withContext

/*
 * Every dialog, sheet and menu the app puts up, moving in and out on the app's own clock.
 *
 * A Compose Dialog is a window of its own, and Android animates windows by the "Window animation scale"
 * and dims behind them by the same clock: with that scale at 0 a dialog appeared and vanished on one
 * frame, whatever the app's "Animate anyway" said. The app's theme (res/values/themes.xml) gives every
 * dialog window no animation and no dim, and the dialogs here draw their own scrim and move their own
 * content, under AppMotion like the rest of the app.
 *
 * Leaving is the other half: a dialog composed as `if (open) AlertDialog(...)` is gone the frame `open`
 * turns false, so there is nothing left to animate. [NoriDialog] and [NoriSheet] take what they show
 * (or whether) and keep the last of it on screen while it leaves; only then do they drop the window.
 * Closed, each is one remembered state and an early return: no window, no effect, no frame.
 */

/** The system bars the app has put away (App, the core's `bar_hidden`). */
data class HiddenBars(val status: Boolean) {
    /** Puts the bars of [window] (drawing [view]) away or back as this says; a swipe brings them back for a moment. */
    fun applyTo(window: android.view.Window, view: android.view.View) {
        val bars = WindowCompat.getInsetsController(window, view)
        bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        if (status) bars.hide(WindowInsetsCompat.Type.statusBars()) else bars.show(WindowInsetsCompat.Type.statusBars())
    }
}

val LocalHiddenBars = staticCompositionLocalOf<State<HiddenBars>> { mutableStateOf(HiddenBars(status = false)) }

/**
 * Asks for the system bars the app asked for, from the window this is composed in. Each window asks for its
 * own and the focused one is obeyed: a dialog asking for nothing shows the bars over a sideways player, and
 * as the shade takes the focus and gives it back they come and go, moving the window's insets and
 * Material's sheet with them.
 */
@Composable
private fun AppStatusBar() {
    val hidden = LocalHiddenBars.current.value
    val view = LocalView.current
    // No system scrim behind the navigation buttons here either (MainActivity), from the first frame on.
    DisposableEffect(view) {
        if (android.os.Build.VERSION.SDK_INT >= 29) (view.parent as? DialogWindowProvider)?.window?.isNavigationBarContrastEnforced = false
        onDispose {}
    }
    LaunchedEffect(hidden) {
        val window = (view.parent as? DialogWindowProvider)?.window ?: return@LaunchedEffect
        hidden.applyTo(window, view)
    }
}

// A sheet slides inside its own window. Anchor the notice to the window
// instead of the sheet so it stays still during a drag.
private object NoticePosition : PopupPositionProvider {
    override fun calculatePosition(
        anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize,
    ) = IntOffset((windowSize.width - popupContentSize.width) / 2, 0)
}

@Composable
private fun OverlayNotice(room: MutableIntState) {
    val data = LocalSnackbar.current?.currentSnackbarData ?: return
    if (!LocalWindowInfo.current.isWindowFocused) return
    DisposableEffect(room) { onDispose { room.intValue = 0 } }
    Popup(popupPositionProvider = NoticePosition) {
        Box(Modifier.onSizeChanged { room.intValue = it.height }.padding(top = 8.dp, start = 12.dp, end = 12.dp).semantics { liveRegion = LiveRegionMode.Polite }) {
            key(data) { AppNotice(data, rememberChromeLook()) }
        }
    }
}

/**
 * How a dialog arrives: a card in the middle over a scrim, a page over the whole screen, or (Bare) a moment
 * over the whole screen that draws and moves all of itself: no scrim, it comes and goes at once.
 */
enum class DialogStyle { Card, Page, Bare }

/** [NoriDialog] with nothing to hand its content: shown while [visible]. */
@Composable
fun NoriDialog(
    visible: Boolean,
    onDismissRequest: () -> Unit,
    style: DialogStyle = DialogStyle.Card,
    scrim: Float = 0.4f,
    content: @Composable () -> Unit,
) = NoriDialog(if (visible) Unit else null, onDismissRequest, style, scrim) { content() }

/**
 * A dialog showing [value] while it is not null and its page is on top ([LocalPageOnTop]), animating in
 * when it becomes one and out when it goes back to null - showing the last value until it has left.
 * [content] is what sits on the scrim: an [AlertCard], a picture, or (as a [DialogStyle.Page]) a whole screen.
 */
@Composable
fun <T : Any> NoriDialog(
    value: T?,
    onDismissRequest: () -> Unit,
    style: DialogStyle = DialogStyle.Card,
    scrim: Float = 0.4f,
    content: @Composable (T) -> Unit,
) {
    val asked = value.takeIf { LocalPageOnTop.current }
    // Set when the value arrives, cleared once the exit has played: the only state kept while closed.
    var held by remember { mutableStateOf<T?>(null) }
    SideEffect { if (asked != null && held !== asked) held = asked }
    val shown = asked ?: held ?: return
    val open = asked != null
    val dismiss by rememberUpdatedState(onDismissRequest)
    val live by rememberUpdatedState(open)
    Dialog(
        onDismissRequest = { if (live) dismiss() },
        // Our own window over the whole screen, so the scrim is ours and fades with the card; taps on it
        // are read below rather than by the window.
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false, dismissOnClickOutside = false),
    ) {
        AppStatusBar()
        val notice = remember { mutableIntStateOf(0) }
        OverlayNotice(notice)
        // Back on a screen that was let go of, it stands there as it was left.
        var arrived by rememberSaveable { mutableStateOf(false) }
        val shownAt = remember { Animatable(if (arrived) 1f else 0f) }
        LaunchedEffect(open) {
            // The dialog's composition is the window's own; run on the app's clock whatever it inherited.
            if (open) arrived = true
            withContext(AppMotion) {
                if (style == DialogStyle.Bare) shownAt.snapTo(if (open) 1f else 0f)
                else shownAt.animateTo(if (open) 1f else 0f, if (open) AppMotion.show() else AppMotion.fadeOut())
            }
            if (!open) held = null
        }
        val plain = AppMotion.reduce
        Box(
            Modifier
                .fillMaxSize()
                .drawBehind { drawRect(Color.Black, alpha = scrim * shownAt.value) }
                .then(if (style == DialogStyle.Card) Modifier.pointerInput(Unit) { detectTapGestures { if (live) dismiss() } } else Modifier)
                // A leaving dialog takes no more taps: a second press on "Create" would create twice.
                .pointerInput(open) {
                    if (!open) awaitPointerEventScope {
                        while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            val card = when (style) {
                DialogStyle.Card -> Modifier.windowInsetsPadding(statusBarRoom.add(WindowInsets(top = notice.intValue)).union(gestureBarRoom)).imePadding().padding(horizontal = 24.dp, vertical = 24.dp).widthIn(max = 560.dp)
                    // The card's own taps stay the card's.
                    .pointerInput(Unit) { detectTapGestures { } }
                DialogStyle.Page -> Modifier.fillMaxSize().padding(top = with(androidx.compose.ui.platform.LocalDensity.current) { notice.intValue.toDp() })
                DialogStyle.Bare -> Modifier.fillMaxSize()
            }
            Box(
                card.graphicsLayer {
                    val p = shownAt.value
                    alpha = p
                    if (!plain) when (style) {
                        DialogStyle.Card -> { val s = 0.92f + 0.08f * p; scaleX = s; scaleY = s }
                        DialogStyle.Page -> translationY = (1f - p) * size.height / 24f
                        DialogStyle.Bare -> {}
                    }
                },
                propagateMinConstraints = style != DialogStyle.Card,
            ) {
                // A dialog put up from a sheet is not in it.
                CompositionLocalProvider(LocalInSheet provides false) { content(shown) }
            }
        }
    }
}


/** Asks before deleting what [named] is called (shown while it is not null): it can't be undone. */
@Composable
fun <T : Any> DeleteQuestion(named: T?, name: (T) -> String, onDelete: (T) -> Unit, onDismiss: () -> Unit) {
    NoriDialog(named, onDismiss) { it ->
        AlertCard(
            title = { androidx.compose.material3.Text(say.deleteQuestion(name(it))) },
            text = { androidx.compose.material3.Text(say.cannotBeUndone) },
            confirmButton = { TextAction(say.delete, { onDelete(it); onDismiss() }, destructive = true) },
            dismissButton = { TextAction(say.cancel, onDismiss) },
        )
    }
}

/**
 * The card of an alert dialog, drawn in place inside a [NoriDialog] rather than in a window of its own:
 * raised on the surface with a hairline edge, no shadow. 280 to 560 dp wide, [DIALOG_PAD] in on every side,
 * the title over the text over the buttons ([TextAction]s) at the end.
 */
/** A dialog's padding, the same on every side. */
internal val DIALOG_PAD = 16.dp
/** Concentric with a cover in the dialog's corner: the cover's radius plus the padding round it. */
internal val DialogShape = RoundedCornerShape(Radius.cover + DIALOG_PAD)

@Composable
fun AlertCard(
    confirmButton: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    dismissButton: (@Composable () -> Unit)? = null,
    title: (@Composable () -> Unit)? = null,
    text: (@Composable () -> Unit)? = null,
    /** An action apart from the others, at the left. */
    startButton: (@Composable () -> Unit)? = null,
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        modifier.sizeIn(minWidth = 280.dp, maxWidth = 560.dp),
        shape = DialogShape, color = scheme.surfaceContainer, contentColor = scheme.onSurface,
        border = hairlineBorder(),
    ) {
        // The buttons' words line up with the text's edge; their own padding makes up the foot's.
        Column(Modifier.padding(start = DIALOG_PAD, top = DIALOG_PAD, end = DIALOG_PAD, bottom = DIALOG_PAD - 10.dp)) {
            title?.let {
                ProvideTextStyle(MaterialTheme.typography.titleLarge.copy(fontSize = 20.sp, fontWeight = FontWeight.SemiBold)) {
                    Box(Modifier.padding(bottom = 12.dp)) { it() }
                }
            }
            text?.let {
                CompositionLocalProvider(LocalContentColor provides scheme.onSurfaceVariant) {
                    ProvideTextStyle(MaterialTheme.typography.bodyMedium) { Box(Modifier.weight(1f, fill = false).padding(bottom = 12.dp)) { it() } }
                }
            }
            if (startButton == null) {
                Row(Modifier.align(Alignment.End).offset(x = 12.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    dismissButton?.invoke()
                    confirmButton()
                }
            } else {
                // Large text or long words: the end's buttons take a line of their own.
                FlowRow(Modifier.fillMaxWidth()) {
                    Box(Modifier.offset(x = (-12).dp)) { startButton() }
                    Row(Modifier.weight(1f).offset(x = 12.dp), horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.End)) {
                        dismissButton?.invoke()
                        confirmButton()
                    }
                }
            }
        }
    }
}

// The activity content holds both Compose and the playback islands. Move their existing parent
// together. A menu and its replacement can briefly own separate Material windows.
internal class SheetDepth(private val page: android.view.View) {
    private val visible = mutableMapOf<Any, Float>()

    fun update(sheet: Any, progress: Float) {
        if (progress > 0f) visible[sheet] = progress else visible.remove(sheet)
        val scale = 1f - 0.02f * (visible.values.maxOrNull() ?: 0f)
        page.scaleX = scale
        page.scaleY = scale
    }
}

internal val LocalSheetDepth = staticCompositionLocalOf<SheetDepth?> { null }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun sheetDepth(state: androidx.compose.material3.SheetState): Modifier {
    val depth = LocalSheetDepth.current ?: return Modifier
    if (AppMotion.reduce) return Modifier
    var bottom by remember(state) { mutableIntStateOf(0) }
    var travel by remember(state) { mutableIntStateOf(0) }
    DisposableEffect(depth, state) { onDispose { depth.update(state, 0f) } }
    // Read the offset only after placement, when Material has installed its anchors.
    LaunchedEffect(depth, state) {
        androidx.compose.runtime.snapshotFlow {
            if (travel == 0) 0f else ((bottom - state.requireOffset()) / travel).coerceIn(0f, 1f)
        }.collect { depth.update(state, it) }
    }
    return Modifier.onGloballyPositioned { sheet ->
        val window = sheet.findRootCoordinates().size
        bottom = window.height
        travel = when {
            sheet.size.width < window.width -> 0
            state.hasPartiallyExpandedState -> minOf(sheet.size.height, window.height / 2)
            else -> sheet.size.height
        }
    }
}

/**
 * A bottom sheet showing [value] while it is not null and its page is on top ([LocalPageOnTop]). Material's
 * sheet slides itself in, and out when it is swiped or its scrim tapped; a sheet whose caller simply stops composing it (a menu item that
 * closes the menu) vanished instead. Here the value going null slides the sheet down first.
 *
 * Every sheet is the same paper: the surface, opaque, over a light scrim, with a
 * hairline along its top edge and a quiet bar for a handle; no shadow.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun <T : Any> NoriSheet(
    value: T?,
    onDismissRequest: () -> Unit,
    skipPartiallyExpanded: Boolean = true,
    content: @Composable ColumnScope.(T) -> Unit,
) {
    val asked = value.takeIf { LocalPageOnTop.current }
    var held by remember { mutableStateOf<T?>(null) }
    SideEffect { if (asked != null && held !== asked) held = asked }
    val shown = asked ?: held ?: return
    // The newer state changes when a short sheet can open partially.
    @Suppress("DEPRECATION")
    val state = rememberModalBottomSheetState(skipPartiallyExpanded)
    val depth = sheetDepth(state)
    val open = asked != null
    LaunchedEffect(open) {
        withContext(AppMotion) {
            if (!open) { state.hide(); held = null }
            // Opened again while it was on its way down.
            else if (state.targetValue == SheetValue.Hidden && state.currentValue != SheetValue.Hidden) state.show()
        }
    }
    val dismiss by rememberUpdatedState(onDismissRequest)
    val live by rememberUpdatedState(open)
    // Gone once closed and down, however it got there: a scrim tap or back during the slide down above runs
    // Material's own hide, which cancels that one before `held` is let go, and the sheet's window then stayed
    // on top of the app, unseen, taking every touch and back.
    LaunchedEffect(state) {
        androidx.compose.runtime.snapshotFlow { !live && state.currentValue == SheetValue.Hidden && !state.isVisible }.collect { if (it) held = null }
    }
    // In the app's own colours, its plate and its text alike, also when opened from a page dressed in a
    // cover's (the plate is Material's, and a cover's text on it may not read).
    val scheme = LocalAppScheme.current ?: MaterialTheme.colorScheme
    val look = remember(scheme) { FixedLook(plainLook(scheme)) }
    MaterialTheme(colorScheme = scheme) {
        // No stretch at a scroller's edge: pulling a sheet closed moves the sheet, not its contents as well.
        CompositionLocalProvider(LocalLook provides look, LocalInSheet provides true, androidx.compose.foundation.LocalOverscrollFactory provides null) {
            val notice = remember { mutableIntStateOf(0) }
            ModalBottomSheet(
                onDismissRequest = { if (live) dismiss() }, sheetState = state, modifier = depth,
                // A drag while it goes down could pull it back up with nothing to say it is still there.
                sheetGesturesEnabled = open,
                shape = SheetShape, containerColor = scheme.surfaceContainer, contentColor = scheme.onSurface,
                tonalElevation = 0.dp, scrimColor = Color.Black.copy(alpha = SHEET_SCRIM),
                // Material subtracts the sheet's offset from the top inset.
                // Only a sheet that reaches the notice needs the extra room.
                contentWindowInsets = { BottomSheetDefaults.modalWindowInsets.add(WindowInsets(top = notice.intValue)) },
                dragHandle = { SheetHandle(state, scheme.outlineVariant, notice.intValue) },
            ) {
                AppStatusBar()
                OverlayNotice(notice)
                // On a TV the remote starts on the sheet's first control and stays among them: above them were only
                // Material's handle and scrim, focused with nothing to show for it.
                androidx.compose.foundation.layout.Column(Modifier.nestedScroll(remember(state) { StaysDown(state) }).sheetHoldsRemote()) {
                    content(shown)
                    // Every sheet ends the same room under its last line.
                    Spacer(Modifier.height(SHEET_FOOT))
                }
            }
        }
    }
}

/** On a TV, a sheet's controls take the remote as it opens and keep it: up off the first goes nowhere. */
@Composable
private fun Modifier.sheetHoldsRemote(): Modifier {
    if (!LocalTv.current) return this
    return focusProperties {
        onExit = { if (requestedFocusDirection == androidx.compose.ui.focus.FocusDirection.Up) cancelFocusChange() }
    }.focusGroup().takesRemote()
}

/**
 * Keeps what a page has left of an upward scroll from reaching its open sheet. Pushed up under the status bar, a
 * sheet is padded down by Material, which moves where it rests, and it would never settle.
 */
@OptIn(ExperimentalMaterial3Api::class)
private class StaysDown(private val state: androidx.compose.material3.SheetState) : androidx.compose.ui.input.nestedscroll.NestedScrollConnection {
    private val open get() = state.currentValue == androidx.compose.material3.SheetValue.Expanded

    override fun onPostScroll(consumed: Offset, available: Offset, source: androidx.compose.ui.input.nestedscroll.NestedScrollSource) =
        if (open && available.y < 0f) available else Offset.Zero

    override suspend fun onPostFling(consumed: androidx.compose.ui.unit.Velocity, available: androidx.compose.ui.unit.Velocity) =
        if (open && available.y < 0f) available else androidx.compose.ui.unit.Velocity.Zero
}

private val SheetShape = RoundedCornerShape(topStart = Radius.sheet, topEnd = Radius.sheet)
private val SHEET_FOOT = 12.dp
/** How much the scrim under a sheet darkens the page. */
private const val SHEET_SCRIM = 0.32f

/**
 * A sheet's handle, a quiet bar, and the hairline along the sheet's top edge, drawn from here because the
 * handle is the sheet's first row. When the sheet reaches under the status bar Material pads its content
 * down by the part it covers, so the edge is that far above the handle.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SheetHandle(state: androidx.compose.material3.SheetState, hair: Color, notice: Int) {
    val insets = WindowInsets.safeDrawing.add(WindowInsets(top = notice))
    Box(
        Modifier.fillMaxWidth().drawWithCache {
            val stroke = HAIRLINE.toPx()
            val r = Radius.sheet.toPx()
            // The stroke's middle runs half its width in from the sheet's edge.
            val half = stroke / 2f
            val d = 2f * (r - half)
            val edge = Path().apply {
                moveTo(half, r)
                arcTo(Rect(half, half, half + d, half + d), 180f, 90f, false)
                lineTo(size.width - r, half)
                arcTo(Rect(size.width - half - d, half, size.width - half, half + d), 270f, 90f, false)
            }
            val style = Stroke(stroke)
            onDrawBehind {
                val under = (insets.getTop(this) - state.requireOffset()).coerceAtLeast(0f)
                translate(top = -under) { drawPath(edge, hair, style = style) }
            }
        }.padding(vertical = 10.dp),
        Alignment.Center,
    ) {
        Box(Modifier.size(width = 36.dp, height = 4.dp).background(hair, PillShape))
    }
}

/** A sheet's name under its handle, in Inter as a dialog's is: a sheet is not a page, which Literata names. */
@Composable
fun SheetTitle(title: String) = androidx.compose.material3.Text(
    title, Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter, top = 2.dp, bottom = 10.dp),
    style = MaterialTheme.typography.titleLarge.copy(fontSize = 19.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.2).sp).atMost(1.5f),
    maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
)

/** [NoriSheet] shown while [visible]. */
@Composable
fun NoriSheet(visible: Boolean, onDismissRequest: () -> Unit, skipPartiallyExpanded: Boolean = true, content: @Composable ColumnScope.() -> Unit) =
    NoriSheet(if (visible) Unit else null, onDismissRequest, skipPartiallyExpanded) { content() }

/**
 * A bar that takes its place in the layout while [value] is not null - the selection bar over the mini
 * player. It opens its own height and fades in, as [NoriDialog] arrives, rising from behind what is under
 * it, and closes the same way, showing the last value while it leaves; what is under it moves with the room it takes
 * rather than jumping. A leaving bar takes no taps. Closed, it is one remembered state and an early return.
 */
@Composable
fun <T : Any> NoriBar(value: T?, modifier: Modifier = Modifier, content: @Composable (T) -> Unit) {
    var held by remember { mutableStateOf<T?>(null) }
    SideEffect { if (value != null && held !== value) held = value }
    val shown = value ?: held ?: return
    val open = value != null
    var arrived by rememberSaveable { mutableStateOf(false) }
    val shownAt = remember { Animatable(if (arrived && open) 1f else 0f) }
    LaunchedEffect(open) {
        arrived = open
        withContext(AppMotion) { shownAt.animateTo(if (open) 1f else 0f, if (open) AppMotion.show() else AppMotion.fadeOut()) }
        if (!open) held = null
    }
    Box(
        modifier
            .clipToBounds()
            // As much of its height as it has opened, read at layout: the bar's top edge rises with it.
            .layout { measurable, constraints ->
                val p = measurable.measure(constraints)
                layout(p.width, (p.height * shownAt.value).roundToInt()) { p.placeRelative(0, 0) }
            }
            .graphicsLayer { alpha = shownAt.value }
            .pointerInput(open) {
                if (!open) awaitPointerEventScope {
                    while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                }
            },
    ) { content(shown) }
}
