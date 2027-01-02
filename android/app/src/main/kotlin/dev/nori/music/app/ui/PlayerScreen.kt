package dev.nori.music.app.ui

import dev.nori.music.data.key
import androidx.compose.animation.core.Animatable
import dev.nori.music.data.Pending
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.foundation.layout.widthIn
import dev.nori.music.ffi.model.Song
import androidx.compose.foundation.MarqueeSpacing
import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import kotlin.math.pow
import kotlin.math.roundToInt
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.LocalPinnableContainer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.text.drawText
import androidx.compose.ui.zIndex
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.platform.testTag
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.Spacer
import dev.nori.music.app.R
import dev.nori.music.ffi.JamAudio
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.focusable
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.composed
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.clip
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.isSpecified
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Rect
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.look.CoverLook
import androidx.compose.ui.draw.drawWithCache
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.of
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.playback.Repeat
import dev.nori.music.playback.isRadio
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.first

enum class Panel { ART, QUEUE, LYRICS, MIX }

/**
 * Lyrics, the queue and the mix graph take the artwork's place so the transport stays in reach.
 * Only the visible seek bar and an open graph follow the playback clock.
 */
@OptIn(androidx.compose.animation.ExperimentalSharedTransitionApi::class)
@Composable
fun PlayerScreen(vm: PlayerViewModel, actions: ActionsViewModel) {
    val state by vm.state.collectAsStateWithLifecycle()
    val sheet = LocalPlayerSheet.current
    var panel by rememberSaveable { mutableStateOf(Panel.ART) }
    // A panel's button opens it, and pressed again goes back to the artwork.
    // Each change's arriving panel goes under every panel before it (see the panels' AnimatedContent).
    var changes by remember { mutableIntStateOf(0) }
    var openingMix by remember { mutableStateOf(false) }
    val choose: (Panel) -> Unit = {
        openingMix = false
        panel = if (panel == it) Panel.ART else it
        changes++
    }
    // A radio station or live stream has no lyrics: an open lyrics panel gives way to the artwork.
    val radio = state.radio
    LaunchedEffect(radio) { if (radio && panel == Panel.LYRICS) choose(Panel.ART) }
    val autoMix by vm.autoMix.collectAsStateWithLifecycle()
    val mixHere = autoMix && !radio && state.playingOn == null && !state.jamGuest && state.onAir == null
    var mix by remember { mutableStateOf<ActionsViewModel.SongMix?>(null) }
    val toggleMix: () -> Unit = {
        if (panel == Panel.MIX) choose(Panel.ART) else openingMix = !openingMix
    }
    // Read the pair on demand. Leave the cover in place until the first graph is ready.
    if (openingMix || panel == Panel.MIX) {
        FollowPlayerMix(actions, state, mixHere && LocalPlayerShown.current) { next ->
            if (next != null) {
                mix = next
                if (openingMix) choose(Panel.MIX)
            } else if (panel == Panel.MIX) choose(Panel.ART) else openingMix = false
        }
    }
    if (panel == Panel.MIX) {
        // Register after SheetBack even when both the player and its panel are restored together.
        var ready by remember { mutableStateOf(false) }
        LaunchedEffect(Unit) { ready = true }
        if (ready) androidx.activity.compose.BackHandler(sheet.restsOpen) { choose(Panel.ART) }
    }
    val onMix = toggleMix.takeIf { mixHere }
    val mixPanel: @Composable () -> Unit = {
        // Hold the graph through the panel's exit animation, then release its waveforms.
        androidx.compose.runtime.DisposableEffect(Unit) { onDispose { if (panel != Panel.MIX) mix = null } }
        mix?.let {
            androidx.compose.runtime.CompositionLocalProvider(LocalInSheet provides true) { MixSheet(it, actions, state, close = null) }
        }
    }
    if (LocalTv.current) {
        TvPlayer(vm, actions, state, panel, choose, onMix, mixPanel)
        return
    }
    val seal by vm.seal.collectAsStateWithLifecycle()
    val menu = LocalSongMenu.current
    val playerMenu = LocalPlayerMenu.current
    // Following an artist or album link puts the player away.
    val nav = LocalNav.current
    // The sleeve as drawn, null until it is laid out: what the page behind it is lined up with and what the cover
    // flies to and from. Written on layout, read in the draw phase; it only moves when the window does.
    var sleeve by remember { mutableStateOf<Rect?>(null) }
    // The player's own coordinates, which the sleeve is measured in. Not the window's: the sheet moves the
    // whole player with a layer, and a layer moving counts as the sleeve moving, so measured against the
    // window the sleeve's bottom rode up the screen with the sheet (a frame late, too). The page's blur,
    // drawn inside the sheet, then sat a whole sheet's travel below the cover all the way up.
    val player = remember { arrayOfNulls<androidx.compose.ui.layout.LayoutCoordinates>(1) }
    // A panel asked for from outside (the lyrics widget's tap, a jam strip's): that panel once the player is
    // up and its sleeve measured, as its button there would have it. Asked for while the app was still
    // opening, the change ran before either, and its fade stopped with the cover still whole and the
    // lyrics not shown.
    LaunchedEffect(sheet.panelAsked) {
        val asked = sheet.panelAsked ?: return@LaunchedEffect
        androidx.compose.runtime.snapshotFlow { sheet.progress.value >= 1f && sleeve != null }.first { it }
        sheet.panelAsked = null
        if (panel != asked) choose(asked)
    }
    // The transport's way of asking the sleeve to change record; see SleeveSlide.
    val slide = remember { SleeveSlide() }
    // Where the page's colours are between records while one is moving; see PageShift.
    val shift = remember { PageShift() }
    // How far the panel that is arriving has arrived. One number for the whole screen, driven here
    // rather than inside AnimatedContent: a child animation started by the content that is entering
    // reads its own state as already settled and never runs, and the sleeve would be replaced by the
    // page behind it in a single frame instead of dissolving into it.
    val arrival = remember { Animatable(1f) }
    var showing by remember { mutableStateOf(panel) }
    /** The panel being left, for as long as the change lasts. */
    var leaving by remember { mutableStateOf(panel) }
    LaunchedEffect(panel) {
        if (panel == showing) return@LaunchedEffect
        leaving = showing
        // The panel that has just been asked for is composed before this runs, and an arrival still
        // sitting at 1 from the last change drew it once at full strength before it started fading up:
        // the panel blinked, whole, and then eased in from nothing.
        if (AppMotion.reduce) { arrival.snapTo(1f); showing = panel } else {
            arrival.snapTo(0f)
            showing = panel
            arrival.animateTo(1f, androidx.compose.animation.core.tween(PANEL_MS))
        }
    }
    // Read in the draw phase: nothing until the change above has begun, so the frame a panel first
    // appears on is the first frame of its fade rather than one at full strength.
    val arrived = FloatReader { if (panel != showing) 0f else arrival.value }
    // The lyrics keep a small copy of the cover in their header, so between the artwork and the lyrics
    // there is one cover and it travels, the way it does between the now playing bar and the sleeve.
    // Dissolving the sleeve into the blurred page instead is what read as a block of blur appearing at
    // the top of the screen out of nothing. The queue has no cover of its own, so that change stays a
    // plain dissolve.
    var thumb by remember { mutableStateOf(Rect.Zero) }
    LaunchedEffect(sheet) {
        androidx.compose.runtime.snapshotFlow { sheet.panelCover }.collect { if (it != Rect.Zero) thumb = it }
    }
    // Derived, so the change's own frames do not recompose the player: only the moment the flight
    // starts and the moment it ends do.
    val flying by remember {
        androidx.compose.runtime.derivedStateOf {
            arrival.value < 1f && thumb != Rect.Zero && sleeve != null &&
                (panel == Panel.LYRICS && leaving == Panel.ART || panel == Panel.ART && leaving == Panel.LYRICS)
        }
    }
    androidx.compose.runtime.DisposableEffect(flying) {
        sheet.panelFlight = flying
        onDispose { sheet.panelFlight = false }
    }

    // A plugin's sleeve for the song (the artwork slot), asked once per song while the app is in front: a
    // still picture takes the cover's place, a loop plays over it while the sleeve is at rest (SleeveMotion.kt).
    // Kept while the player is put away, so a loop coming back goes on from its last frame.
    val artwork = vm.artwork.collectAsStateWithLifecycle().value?.takeIf { it.song == state.current?.key }?.artwork
    val coverUrl = artwork?.takeIf { !it.looping }?.url ?: vm.cover(state.current?.coverArt, CoverSize.FULL)
    // A provider's song wears its cover too (it is on screen); only its neighbours' are never measured ahead.
    val rowUrl = vm.cover(state.current?.coverArt, CoverSize.ROW)
    var started by remember { mutableStateOf(false) }
    var returning by remember { mutableStateOf(false) }
    androidx.lifecycle.compose.LifecycleStartEffect(Unit) {
        started = true
        onStopOrDispose { started = false; returning = true }
    }
    // Back in front, a song that came on meanwhile is taken at once by the composition it arrives in (below), and
    // the player is live again from the frame after: not from whatever recomposes it next, which can be much later.
    LaunchedEffect(started) {
        if (!started || !returning) return@LaunchedEffect
        androidx.compose.runtime.withFrameNanos { }
        returning = false
    }
    // On screen and the app in front. Never read here as the player is composed: that recomposed all of it
    // on the first frame of every move up and the last of every move down (see unwatched).
    val visible = remember(sheet) { derivedStateOf { sheet.shown && !returning } }
    // One picture for the sleeve and for the cover in flight (see SleeveArt).
    val answered by vm.answered.collectAsStateWithLifecycle()
    val sleeveArt = rememberSleeveArt(coverUrl, rowUrl, answered, visible)
    // Nothing of the loop exists until a song has had one: no player, no surface, no touch watcher. Once
    // made it stays, so a loop leaving with its song fades out rather than vanishing.
    val loop = artwork?.takeIf { it.looping }?.url
    var looped by remember { mutableStateOf(false) }
    if (loop != null) looped = true
    val motion = if (looped) remember { SleeveMotion(vm::motionView) } else null
    // The loop's first frame, if its plugin gives one: drawn under it before it plays.
    if (motion != null) {
        val poster = rememberCover(artwork?.takeIf { it.looping }?.poster?.replace("{size}", CoverSize.FULL.toString()), CoverSize.FULL)
        androidx.compose.runtime.SideEffect { motion.poster = poster.takeIf { it.url != null } }
    }
    // The next song's sleeve is asked for and warmed while the player is in view and the app in front,
    // so its poster and loop are there when it comes; never further ahead, and nothing while hidden.
    WhileInView(vm, state.queue.getOrNull(state.nextIndex))
    if (motion != null) MotionDirector(vm, motion, loop, state.current?.id, sheet, onArtwork = panel == Panel.ART && showing == Panel.ART && !flying)
    // The player wears the cover's colours except in Midnight (the core's rule).
    val tinted = LocalPapers.current.coversTint
    val tint = if (tinted) rememberCoverTint(rowUrl) else CoverTint(rowUrl, null)
    val found = tint.palette
    // The colours of the record on its way in, already worked out by the time it is asked for (the now
    // playing bar measures both neighbours ahead; see warmCoverPalette). Only as they were when the record
    // set off: colours worked out while it was already on its way would be brought up at however far it
    // had got, in one frame. Those come after it instead, the page cross-fading to them once it is in.
    val arrivingNowMeasured = if (tinted) rememberCoverPalette(shift.towards) else null
    val arriving = remember(shift.towards, tinted) { arrivingNowMeasured }
    val previousTintUrl = remember(state.queue, state.previousIndex) {
        state.queue.getOrNull(state.previousIndex)?.let { vm.cover(it.coverArt, CoverSize.ROW)?.takeUnless(::isProviderCover) }
    }
    val nextTintUrl = remember(state.queue, state.nextIndex) {
        state.queue.getOrNull(state.nextIndex)?.let { vm.cover(it.coverArt, CoverSize.ROW)?.takeUnless(::isProviderCover) }
    }
    // Both neighbours' colours are worked out while nothing is happening, so that a record swiped to has
    // them the moment it starts moving. The now playing bar does this too, but the bar is not on screen
    // while the player is, and without it the page had nothing to cross-fade to: it wore the last
    // record's colours for the whole swipe and changed to the new one in a single frame at the end,
    // which is the old colour sitting under a cover that had already changed.
    val warmContext = LocalContext.current
    LaunchedEffect(previousTintUrl, nextTintUrl, tinted) {
        if (!tinted) return@LaunchedEffect
        warmCoverPalette(warmContext, nextTintUrl)
        warmCoverPalette(warmContext, previousTintUrl)
    }
    // The page's colours change with the song by cross-fading, not in one frame. A song whose colours are
    // not worked out yet keeps the last song's for a moment (the same grace the sleeve's picture has, so
    // colours measured from the disk go straight from the one song's to the other's), and then the page
    // fades to the theme's own plain page, no song's colour, under the sleeve's placeholder; when its
    // colours come it fades from there to them. A song with no artwork stays on the plain page.
    var palette by remember { mutableStateOf(found) }
    var fadingFrom by remember { mutableStateOf<PagePalette?>(null) }
    val washFade = remember { androidx.compose.animation.core.Animatable(1f) }
    // The plain page as a page's colours, to fade from: the theme's own look with no picture in its wash.
    val baseTable = LocalLook.current.let { l -> remember(l) { (l as? FixedLook)?.table ?: IntArray(dev.nori.music.look.CoverLook.LEN) { l.argb(it) } } }
    val neutral = remember(baseTable) { PagePalette(baseTable) }
    val colourTurn = remember { CoverTurn(stage.colourWaitMs) }
    // See below, where it is latched.
    var held by remember { mutableStateOf<PagePalette?>(null) }
    val arrivingNow by androidx.compose.runtime.rememberUpdatedState(arriving)
    // Returning from the background (first composition after ON_START) or hidden behind the app: take the new
    // song's colors on this frame instead of flashing the old ones and fading after opening.
    if (!visible.unwatched() && tint.url == rowUrl && found != null && found != palette) {
        palette = found
        fadingFrom = null
        shift.adopted = rowUrl
    }
    LaunchedEffect(tint) {
        // Still the last song's colours, which the song after it must not be given: colours worked out
        // for a song skipped past are dropped.
        if (tint.url != rowUrl) return@LaunchedEffect
        val now = android.os.SystemClock.uptimeMillis()
        colourTurn.song(rowUrl, now, ready = found != null)
        // A fade this change cut short is finished first, from where it had got to: starting the next
        // one from its end would put the page there in one frame.
        if (fadingFrom != null) {
            if (washFade.value < 1f) {
                if (!AppMotion.reduce && visible.value) washFade.fadeByFrames(1f, stage.colourFadeMs * (1f - washFade.value)) else washFade.snapTo(1f)
            }
            fadingFrom = null
        }
        if (found == palette) { shift.adopted = rowUrl; return@LaunchedEffect }
        // The grace, counted from the change of song.
        if (found == null) delay(colourTurn.holdLeft(now))
        // A record that carried its colours in with it has them on screen already, so the page takes
        // them over underneath rather than fading to them a second time; anything else - a song tapped
        // in the queue, the notification, the queue running on by itself, colours that came after the
        // record - cross-fades. Or the page has this record's colours already, because the record handed
        // them over when it landed (see PageShift.arrived). Fading from the record before it then would
        // be the page going back to the old colour and coming forward again, the blink at the end of a
        // change. Only colours really on screen count: a record that came in with none carried none, and
        // taking its colours over "underneath" then was the page changing in one frame.
        val carried = found != null && (held == found ||
            shift.amount > 0.9f && shift.towards == rowUrl && arrivingNow == found)
        val from = if (carried) null else (palette ?: neutral)
        // Behind the app or returning from background, the page takes the new colours at once.
        val fades = from != null && !AppMotion.reduce && visible.value
        // Back to its start before the colours change under it, not after. Taking the fade over from one
        // still running can wait a frame for it to let go, and on that frame the new colours were drawn
        // at the old fade's strength over the old ones: the page changed, went back, and changed again.
        if (fades) washFade.snapTo(0f)
        fadingFrom = from
        palette = found
        // In the same breath as the colours themselves, so the sleeve lets go of them on a frame where
        // the page is already drawing them.
        shift.adopted = rowUrl
        // As long as the record takes to slide across, so the page and the sleeve arrive together: a
        // song that changes by itself slides its record in over the same stretch (see SleeveCarousel).
        // Theme colours (text, Play, heart) travel with the wash via mixPalette - snapping the theme
        // while only the wash faded left the controls jumping a frame ahead of the page.
        // Counted in frames: this runs on the frames that compose the new song, and timed by the clock
        // a slow one of those carried the page most of the way to its new colour in one step.
        if (fades) washFade.fadeByFrames(1f, stage.colourFadeMs.toFloat())
        fadingFrom = null
    }

    // The colours of a record that has fully arrived, kept until the page itself is wearing them (`held`,
    // declared above). The sleeve lets go of the record one or two frames before the page takes them
    // on: dropped then, the page would go back to the record before for those frames, and the record
    // growing back into place would sweep its own soft bottom down over that - a frame of the previous
    // cover as the sleeve zooms in. Latched on a boolean, so it
    // cannot be missed when two changes land in the same frame.
    LaunchedEffect(shift) {
        androidx.compose.runtime.snapshotFlow { shift.amount >= 0.999f }.collect { full ->
            if (full) arrivingNow?.let { held = it }
        }
    }
    // And let go of once the page is wearing them. Held on to, it went on being painted over the page
    // for every song after it - which is a song that ends by itself leaving the page in the colours of
    // whatever was last swiped to.
    LaunchedEffect(palette) { if (held == palette) held = null }

    // A record that has arrived hands its colours over there and then. The page is already drawing them
    // - they came across with the record - so nothing changes on screen; what it prevents is the page
    // ever having to go back to the record before while the song catches up.
    val landedColours by androidx.compose.runtime.rememberUpdatedState(arriving)
    LaunchedEffect(shift) {
        androidx.compose.runtime.snapshotFlow { shift.arrived }.collect { url ->
            if (url == null) return@collect
            val p = landedColours ?: return@collect
            if (p != palette) { fadingFrom = null; palette = p }
            shift.adopted = url
        }
    }

    // Theme follows the same progress as the wash: with the sleeve while it scrolls, then with the
    // post-skip fade when the song changes without a swipe. A hard light/dark cut on the buttons used
    // to fire near the end of a white↔colour cross-fade and look like a snap.
    //
    // Two looks worked out by nori-look, and how far between them the page is, read where each colour
    // is drawn: a fade or a drag redraws what shows the colours and recomposes nothing, where a palette
    // mixed and a colour scheme built here on every frame would recompose the player.
    val live = remember {
        LiveLook { mode ->
            when (mode) {
                MIX_FADE -> washFade.value
                MIX_SLIDE -> shift.amount.let { if (it > 0.001f) it else 0f }
                else -> 1f
            }
        }
    }
    // Colours on their way from one song's to the next are read as they are drawn; an island would not follow them.
    val liveSettled by remember(live) { derivedStateOf { live.settled } }
    HoldIslands(!liveSettled)
    val baseLook = LocalLook.current
    // The sleeve's placeholder and its sheen are in the theme's own colours, never the song's.
    androidx.compose.runtime.SideEffect { if (sleeveArt.neutral !== baseLook) sleeveArt.neutral = baseLook }
    val heldWash = held?.takeIf { it != palette }
    // The plain page (no palette) is the theme's own look, and the page fades to it and from it like to
    // and from any song's colours: the text, the buttons and the wash all at once.
    val settledLook = palette?.look ?: baseTable
    val fromLook = fadingFrom?.look
    val arrivingLook = arriving?.takeIf { it != palette }?.look
    androidx.compose.runtime.SideEffect {
        when {
            heldWash != null -> live.set(null, heldWash.look, MIX_NONE)
            fromLook != null -> live.set(fromLook, settledLook, MIX_FADE)
            arrivingLook != null -> live.set(settledLook, arrivingLook, MIX_SLIDE)
            else -> live.set(null, settledLook, MIX_NONE)
        }
    }

    TintedTheme(palette) {
      androidx.compose.runtime.CompositionLocalProvider(LocalLook provides live) {
        val scheme = MaterialTheme.colorScheme
        // White over the sleeve, which is shaded for it. The queue and the lyrics stand on the bare page: their icons
        // turn half way through the change, when the one side shows more than the other.
        val upright = !LocalWide.current
        PlayerBarIcons(live) { upright && (if (arrival.value < 0.5f) leaving else showing) == Panel.ART }
        val across = LocalWide.current
        val flies = !across && sheet.miniCover != Rect.Zero &&
            (panel == Panel.ART && sleeve != null || panel == Panel.LYRICS && sheet.panelCover != Rect.Zero)
        androidx.compose.runtime.SideEffect { sheet.fliesCover = flies }
        val density = androidx.compose.ui.platform.LocalDensity.current
        val sheetRadius = with(density) { 14.dp.toPx() }
        val sheetCorners = remember { CornerShapes() }
        // The player shelf (wash and controls) slides up from the mini player's edge with rounded leading
        // corners, covering the bottom UI immediately and never appearing above the cover.
        fun Modifier.sheetBody(): Modifier = graphicsLayer {
            val t = sheet.progress.value.coerceIn(0f, 1f)
            val at = sheet.offset()
            translationX = at.x
            translationY = at.y
            alpha = (t / 0.1f).coerceIn(0f, 1f)
            shape = sheetCorners.of((sheetRadius * (1f - t) * 4f).coerceAtMost(sheetRadius))
            clip = t < 1f
        }
        Box(
            // Pull down from anywhere on the artwork page and the whole player follows the finger down;
            // the lyrics and queue need a vertical drag to scroll, so there only the handle does. On its side
            // a drag towards the mini player's edge anywhere does it (what scrolls or slides takes its own first).
            Modifier.fillMaxSize()
                .then(if (motion != null) Modifier.watchTouches(motion) else Modifier)
                .dragsSheet(sheet, enabled = panel == Panel.ART || LocalWide.current),
        ) {
            // The page is the cover itself, enlarged and smoothed, lined up with the sleeve. No seam
            // gradient over it: the sleeve carries its own dissolve at its bottom edge, and a gradient
            // anchored to the top of the screen only laid a flat slab over the wash above the sleeve.
            // Built once per page and sleeve place (drawWithCache), then drawn as it is.
            val page = scheme.background
            // The cover at the end: the wash is drawn turned round, from the sleeve's edge measured from the right.
            val washTurned = across && LocalCoverAtEnd.current
            fun Modifier.wash(p: PagePalette?): Modifier = (if (washTurned) graphicsLayer { scaleX = -1f } else this).drawWithCache {
                if (p == null) onDrawBehind { drawRect(page) } else {
                    // Lyrics and queue have no sleeve on screen, and a player opened straight into
                    // one of them has never measured it: use where it would be, so those panels get
                    // the same picture behind them rather than one stretched row from the very top.
                    val drawn = sleeve
                    if (across) {
                        // On its side the sleeve's soft edge is its right one, measured from the right when turned.
                        val resting = minOf(size.height, size.width / 2f)
                        val right = drawn?.let { if (washTurned) size.width - it.left else it.right } ?: resting
                        return@drawWithCache sleeveWashAcross(p, right, drawn?.width ?: resting)
                    }
                    // At the sleeve's size and place whatever the record is doing. A record picked up is
                    // whole above the sleeve's soft band; only in that band does it give way to this,
                    // and the band does not move (see rubOutBottom): a copy shrinking with the
                    // record would move the page's colours about, which catches the eye.
                    val resting = size.width / SLEEVE
                    sleeveWash(p, drawn?.bottom ?: resting, drawn?.height ?: resting)
                }
            }
            // Layer 0: the rising tinted wash, clipped to the shelf's leading corners.
            Box(Modifier.matchParentSize().sheetBody()) {
                // While the colours change, the old page stays underneath and the new one fades in over it.
                // The page does not travel with the record: it is where the record is going, not a second
                // thing sliding about behind it.
                Box(Modifier.matchParentSize().wash(fadingFrom ?: palette))
                if (fadingFrom != null) Box(Modifier.matchParentSize().graphicsLayer { alpha = washFade.value }.wash(palette))
                // The arriving record's page, brought up as the record itself crosses. Only while there is
                // something to bring up: with no colours worked out yet this would be the plain page sliding
                // in, which is worse than the page simply waiting.
                val over = held?.takeIf { it != palette }
                if (over != null) Box(Modifier.matchParentSize().wash(over))
                else if (arriving != null && arriving != palette) Box(
                    Modifier.matchParentSize().graphicsLayer { alpha = shift.amount }.wash(arriving),
                )
            }
            // Layer 1: the single cover in flight at full opacity, moving with the shelf so SoftSleeve's
            // blur band stays aligned behind the sliding title while the mini player hides its own copy.
            if (panel == Panel.ART && !across) FlyingCover(sheet, vm.cover(state.current?.coverArt, CoverSize.ROW), sleeveArt, sleeve, motion)
            else if (panel == Panel.LYRICS && !across) FlyingThumb(sheet, vm.cover(state.current?.coverArt, CoverSize.ROW))
            // Layer 2: panels and controls, sliding with the shelf above the cover so the title stays
            // sharp over the sleeve's soft bottom.
            Box(Modifier.matchParentSize().sheetBody().onGloballyPositioned { player[0] = it }) {
            if (flying && !across) sleeve?.let { PanelFlight(sleeveArt, thumb, it, toThumb = panel == Panel.LYRICS, motion) { arrival.value } }
            // Artwork, lyrics and queue dissolve into each other rather than cutting. The fade is on the
            // panel itself and not on the whole screen: the transport is the same in all three and is
            // shared across the change, and fading the content it sits in dimmed it half-way. Fading only
            // the incoming panel, with the outgoing one held at full strength until the end, is what left
            // the cover sitting there under the lyrics and then vanishing in a single frame.
            androidx.compose.animation.SharedTransitionLayout {
            androidx.compose.animation.AnimatedContent(
                targetState = panel,
                // The one that is leaving fades out where it stands, which is also what keeps it on
                // screen while it does; the one arriving is brought up by [arrival] instead, so the
                // controls they share are not faded twice over.
                // The one leaving is drawn over the one arriving. AnimatedContent draws the arriving one on
                // top unless told: with the artwork arriving on top, its sleeve covered the queue at once,
                // and closing the queue was a cut instead of a dissolve. Each arrival lower than the last,
                // since a panel keeps the depth it arrived at and the one leaving came in a change before.
                transitionSpec = {
                    (androidx.compose.animation.EnterTransition.None togetherWith
                        androidx.compose.animation.fadeOut(androidx.compose.animation.core.tween(PANEL_MS)))
                        .apply { targetContentZIndex = -changes.toFloat() }
                },
                label = "panel",
            ) { page ->
            // Dissolving into the next panel, with the controls shared across and moving between them.
            HoldIslands(transition.currentState != transition.targetState)
            // 1 for the panel that is leaving - it has the transition's own fade on top of it - and the
            // arrival for the one coming in, read in the draw phase so a dissolve recomposes nothing.
            val panelFade = FloatReader { if (page == panel) arrived.read() else 1f }
            // The seek bar, the transport, the volume and the icons are in every panel but not at the same
            // height. Shared, only one copy of each is drawn during the dissolve, and it moves from where it
            // was to where it goes; dissolved like the rest, both copies showed and the controls doubled.
            @Composable fun kept(key: String) = Modifier.sharedElement(rememberSharedContentState(key), this@AnimatedContent)
            // The page's text colour, read while the transport draws.
            val ink = androidx.compose.ui.graphics.ColorProducer { live.color(CoverLook.ON) }
            PlayerHalves(LocalWide.current, panel = {
                // The artwork bleeds to all three edges like the sleeve it is - up under the status bar
                // as well, which is the whole point: Apple's has no top edge, and giving it one drew a
                // line across the screen. The handle and the close button float over it instead.
                // Queue keeps the screen's side margin, lyrics lay out their own.
                //
                // The sleeve takes exactly its square and no more. Giving it the column's spare height
                // instead left a band of empty wash under it twice as deep as Apple's, because the
                // controls below are shorter than the space left over; the spare height sits above
                // the volume slider, which is where Apple's is.
                // The sleeve draws further down than it takes up: the title and artist are laid out over
                // its last stretch, which is already going soft, the way Apple's are. Measured on `w4`,
                // their cover is sharp to about 53 % of the screen and still leaves a faint trace behind
                // the title at 56.5 % and the artist at 59-61 %. A sleeve that ended above the text left
                // the text sitting on bare page, which is what read as the cover being out of place.
                if (page == Panel.ART) Box(
                    // There or not there, never half there. The panel being left is drawn over this one
                    // and fades out, which is the dissolve; bringing the sleeve up from nothing
                    // underneath it as well means a half-there cover over a page that is already a
                    // blurred copy of the same cover, and a cover that is half there has no soft bottom -
                    // its last rows are rubbed out, so what is left there is the page. But it must stay
                    // away until the change has actually begun: the panel is composed a frame before the
                    // flight starts, and at full strength that frame is the whole sleeve appearing for an
                    // instant before it flies.
                    Modifier.fillMaxWidth()
                        .then(if (across) Modifier.fillMaxHeight() else Modifier.layout { measurable, constraints ->
                            val placeable = measurable.measure(constraints)
                            val takes = placeable.height - PLAYER_RISE.roundToPx()
                            layout(placeable.width, takes) { placeable.place(0, 0) }
                        })
                        // Away for the whole of a flight as well. `sheet.panelFlight` is written by an
                        // effect, which runs after the frame that started the flight: on that frame the
                        // sleeve was drawn at full size while the cover in flight was drawn too, which
                        // is the two covers that show up together for an instant - one the whole square,
                        // one the square cropped to the sleeve.
                        // The panel being left keeps its sleeve until the flight is really under way:
                        // held back from the frame the panel changed, it went out on that frame while
                        // the flight, which is started by an effect, had not begun - one frame with no
                        // cover on screen at all.
                        // Back from the queue or the mix, which cover nothing (rows over the page), the sleeve comes up
                        // under it as the rows fade: at full strength at once it would be a cut under a fade.
                        // After the layout above, so that its layer is the whole sleeve: the sleeve draws on past what it
                        // takes (under the title), and a layer cut to what it takes showed the cover with a hard edge
                        // until the fade was over.
                        .graphicsLayer {
                            alpha = when {
                                (page == panel && panel != showing) || flying -> 0f
                                page == panel && (leaving == Panel.QUEUE || leaving == Panel.MIX) -> arrived.read()
                                else -> 1f
                            }
                        },
                ) {
                    // While the sheet moves, the cover on screen is FlyingCover's; this one takes over
                    // the moment the sheet arrives, in exactly the same place.
                    Box(Modifier.graphicsLayer { alpha = if (across || !sheet.panelFlight && (sheet.progress.value >= 1f || sheet.miniCover == Rect.Zero)) 1f else 0f }) {
                        val previousSong = state.queue.getOrNull(state.previousIndex)
                        val nextSong = state.queue.getOrNull(state.nextIndex)
                        Artwork(
                            vm, sleeveArt, coverUrl,
                            previousSong?.let { vm.cover(it.coverArt, CoverSize.FULL) },
                            nextSong?.let { vm.cover(it.coverArt, CoverSize.FULL) },
                            previousTintUrl, nextTintUrl,
                            Songs(state.current?.id, previousSong?.id, nextSong?.id),
                            slide, shift, motion, visible,
                        ) { drawn ->
                            val at = player[0]?.takeIf { it.isAttached }?.localPositionOf(drawn, Offset.Zero) ?: drawn.placeInRoot()
                            sleeve = Rect(at.x, at.y, at.x + drawn.size.width, at.y + drawn.size.height)
                        }
                    }
                } else {
                    // No handle or close button: a pull anywhere on the artwork already puts the player
                    // away, so only the drag is here, over the strip the lyrics and the queue cannot have
                    // (they need their own vertical drag to scroll).
                    Spacer(Modifier.fillMaxWidth().windowInsetsPadding(statusBarRoom).height(22.dp).dragsSheet(sheet))
                    Box(
                        Modifier.weight(1f).graphicsLayer { alpha = panelFade.read() }
                            // On its side the lyrics and the queue start clear of the punch hole and the navigation buttons,
                            // as the pages do; only the cover runs under them.
                            .then(
                                if (!across) Modifier
                                else if (LocalCoverAtEnd.current) Modifier.windowInsetsPadding(sideRoom(androidx.compose.foundation.layout.WindowInsetsSides.End)).padding(start = LocalUnderControls.current)
                                else Modifier.windowInsetsPadding(sideRoom(androidx.compose.foundation.layout.WindowInsetsSides.Start)).padding(end = LocalUnderControls.current),
                            ),
                    ) {
                        when (page) {
                            Panel.QUEUE -> Queue(vm, actions) { choose(Panel.ART) }
                            Panel.MIX -> mixPanel()
                            else -> LyricsView(vm, actions, state.advancing) { choose(Panel.ART) }
                        }
                    }
                }

            }, controls = {
                // The column's spare height. Measured off `w4` by row profile, Apple put the transport
                // 10.6 % of the screen above the volume slider and the bottom icons 7.7 % clear of the
                // home indicator. The three controls at the bottom are deliberately closer together than
                // that here - the owner found Apple's own spacing too loose on a 20:9 screen, which is
                // taller than the 19.5:9 those percentages were taken from - and the space that frees
                // up goes underneath them rather than between them.
                if (page == Panel.ART && !across) Spacer(Modifier.weight(0.02f))
                // The lyrics view carries its own header - a thumbnail with the title, the favourite and
                // the menu beside it, the way Apple's does - so this block would be the second copy of it.
                // Shared between the artwork and the queue, where it stands at another height: one copy moves
                // from one place to the other, as the transport does, instead of one blinking out where it
                // was and another fading in where it goes. The lyrics have none (their header is their own),
                // so between those it fades with the panel. On its side the title stays beside the cover for
                // lyrics too, since the lyrics view's own header is portrait-only.
                val titleRow = rememberSharedContentState("title")
                // On its side the controls are one column beside every panel, laid out the same whichever it is:
                // the art's spacing is left out (the compact one lyrics and the queue have reads better there), so
                // nothing in the column moves as the panel changes.
                if (page != Panel.LYRICS || across) Row(
                    Modifier.fillMaxWidth().sharedElement(titleRow, this@AnimatedContent)
                        .graphicsLayer { alpha = if (titleRow.isMatchFound) 1f else panelFade.read() }
                        .padding(start = PLAYER_GUTTER, end = PLAYER_GUTTER, top = 2.dp),
                    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        // Title and artist change with the record; a hard swap while the sleeve is still
                        // sliding reads as a pop. Cross-fade the block on the song id.
                        val meta = remember(state.current) { playerTitleMeta(state.current) }
                        androidx.compose.animation.AnimatedContent(
                            targetState = meta,
                            transitionSpec = {
                                AppMotion.appear() togetherWith AppMotion.vanish()
                            },
                            contentKey = { it.key },
                            label = "player title",
                        ) { m ->
                            Column {
                                LookText(
                                    m.title, { live.color(CoverLook.ON) },
                                    Modifier.readable(key = m.key), style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 26.sp)),
                                    maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis,
                                )
                                // Artist and album, each on its own line and each a way there: on one line they
                                // run two ellipses into each other as soon as the album has a long name.
                                //
                                // Apple holds these lines back from the title rather than colouring them: a
                                // saturated accent here is the one thing that made the screen read as Material.
                                // Each keeps its line when empty, so the seek bar and the transport stay put.
                                LookText(
                                    m.artist, { live.color(CoverLook.ON_60) },
                                    Modifier.clickable(enabled = m.artistId != null) {
                                        m.song?.let { s -> s.artistId?.let { id -> nav.artist(id, s.artistHint(id, s.artists.firstOrNull { it.id == id }?.name ?: s.artist)) } }
                                    },
                                    style = MaterialTheme.typography.titleMedium.copy(fontSize = 16.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium),
                                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                                )
                                LookText(
                                    m.album, { live.color(CoverLook.ON_45) },
                                    Modifier.clickable(enabled = m.albumId != null) {
                                        m.song?.let { s -> s.albumId?.let { nav.album(it, s.albumHint(), s.source) } }
                                    },
                                    style = MaterialTheme.typography.bodyMedium.copy(fontSize = 14.sp),
                                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                    state.current?.let { s ->
                        val starred = seal.of(s)
                        // Out by the glyph's inset in its hit box, so the last glyph ends where the seek bar does.
                        Row(Modifier.offset(x = 8.dp), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) {
                            // The seal, as on an album, an artist and a playlist. A song being "starred" while
                            // everything else is "favourited" is a distinction the server makes and nobody else does.
                            // A jam guest's seals would be the host's; a provider may have them signed in.
                            val tap = LocalSealTap.current
                            NoiseTitleButton(vm)
                            if (LocalRules.current.stars && state.starrable) TitleButton(
                                if (starred) Kanji.Sealed else Kanji.Seal,
                                say.favourite, starred, rememberStamp(),
                            ) { tap(s, !starred) }
                            TitleButton(Iconoir.MoreHoriz, say.more, false) { playerMenu(s) }
                        }
                    }
                }
                // The seek bar's times say an error or a wait in their centre slot, so nothing above the bar moves;
                // a live stream has no times, so it says them here.
                if (radio) state.error?.let { Text(say.playbackError(it), Modifier.padding(horizontal = PLAYER_GUTTER), color = scheme.error, style = MaterialTheme.typography.bodySmall) }
                if (radio && (state.bridging || state.waiting)) LookText(
                    if (state.bridging) say.bridging else say.waitingForServer, { live.color(CoverLook.ON_55) },
                    Modifier.padding(horizontal = PLAYER_GUTTER, vertical = 2.dp),
                    style = MaterialTheme.typography.bodySmall,
                )

                Box(kept("seek")) {
                    if (radio) LookText(
                        say.playerLive, { live.color(CoverLook.ACCENT) },
                        Modifier.fillMaxWidth().padding(horizontal = PLAYER_GUTTER, vertical = 12.dp),
                        style = MaterialTheme.typography.labelLarge.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center),
                    ) else SeekBar(vm, state.advancing, state.durationMs, seekable = state.offersSeek, mixOpen = page == Panel.MIX, onMix = onMix)
                }

                // One row of bare glyphs: Lyrics, rewind, play, fast-forward, Up next. Shuffle and repeat live in
                // the queue header. The panels' glyphs are quiet and lit only while their panel is open.
                // Regular guests control local audio here. Admins control the Jam.
                val audio = state.guestAudio
                Row(kept("transport").fillMaxWidth().padding(start = 18.dp, end = 18.dp, top = 18.dp), Arrangement.SpaceBetween, Alignment.CenterVertically) {
                    PanelButton(Iconoir.QuoteMessage, say.lyrics, page == Panel.LYRICS, enabled = !radio, lower = 2.dp) { choose(Panel.LYRICS) }
                    // The buttons send the record across exactly as a swipe does, so the two ways of
                    // changing song look like the same thing happening. A previous that only rewinds
                    // this song is not a record change and gets no slide - there is nothing to slide
                    // to. The rule for which one it is has to match the player's (media3 rewinds
                    // within the first three seconds), so the sleeve and the sound agree.
                    if (state.offersSkip) IconButton(
                        {
                            // The player's own rule (`queue_previous_restarts`), so the sleeve and the sound agree.
                            val rewinds = vm.previousRestarts(vm.positionMs, state.previousIndex >= 0)
                            if (rewinds || !slide.ask(1)) vm.previous()
                        },
                        Modifier.size(56.dp),
                    ) { LookIcon(Iconoir.RewindSolid, say.previous, Modifier.size(38.dp), ink) }
                    val play = Modifier.size(68.dp).focusRequester(sheet.play)
                    if (audio != null) JamAudioButton(audio, 60.dp, ink, play)
                    else if (state.offersPlayPause) IconButton(vm::toggle, play) {
                        PlayPauseGlyph(state.playing, state.buffering, 60.dp, 26.dp, ink)
                    }
                    if (state.offersSkip) IconButton({ if (!slide.ask(-1)) vm.next() }, Modifier.size(56.dp)) { LookIcon(Iconoir.ForwardSolid, say.next, Modifier.size(38.dp), ink) }
                    PanelButton(Iconoir.Playlist, say.queue, page == Panel.QUEUE) { choose(Panel.QUEUE) }
                }
                // What a guest's button does, or why nothing sounds. Paused here while the jam plays on: play joins it
                // again where it is.
                val paused = when {
                    audio == JamAudio.HOST_PAUSED -> words(R.string.jam_host_paused)
                    audio == JamAudio.MUTED -> words(R.string.jam_listen_here)
                    audio == JamAudio.PAUSED || (audio == null && state.jam?.pausedHere == true) -> say.jamPausedHere
                    else -> null
                }
                if (paused != null) LookText(
                    paused, { live.color(CoverLook.ON_60) },
                    Modifier.fillMaxWidth().padding(top = 8.dp), style = MaterialTheme.typography.bodyMedium.copy(textAlign = androidx.compose.ui.text.style.TextAlign.Center),
                )

                if (page == Panel.ART && !across) Spacer(Modifier.weight(0.1f))
                // A watching guest can still open the devices sheet to reach the Jam.
                val jamOn = vm.jamStrip.collectAsStateWithLifecycle().value != null
                if (state.offersVolume || jamOn) Box(kept("output")) { OutputRow(vm) }
                if (page == Panel.ART && !across) Spacer(Modifier.weight(0.25f))
            })
            }
            }
            }
        }
      }
    }
}

/**
 * On its side, the room at the screen's [side] edge: the camera's punch hole and the navigation buttons, which stand
 * on a side edge then (gesture navigation keeps nothing there).
 */
@Composable
private fun sideRoom(side: androidx.compose.foundation.layout.WindowInsetsSides): androidx.compose.foundation.layout.WindowInsets =
    androidx.compose.foundation.layout.WindowInsets.displayCutout.union(gestureBarRoom).only(side)

/** The larger of the status bar's and the gesture bar's heights, for room kept alike above and below. */
@Composable
private fun barRoom(): androidx.compose.ui.unit.Dp {
    val d = androidx.compose.ui.platform.LocalDensity.current
    val top = statusBarRoom.getTop(d)
    val bottom = gestureBarRoom.getBottom(d)
    return with(d) { maxOf(top, bottom).toDp() }
}

/**
 * On its side: how far a cover reaches in under the words and controls beside it (the player's, a page's), and
 * its soft edge (`Stage.acrossMelt`) is short and has its own curves.
 */
internal val UNDER_TEXT = 28.dp

/** How much of the sleeve's panel lies under the controls on its side ([PlayerHalves]): the lyrics and queue keep off it. */
private val LocalUnderControls = androidx.compose.runtime.compositionLocalOf { 0.dp }

/**
 * The player's two parts: [panel] - the sleeve, the lyrics or the queue - and [controls] - the title, the seek
 * bar, the transport, the volume and the icons. One above the other on a phone held upright, as they always
 * were. On its side ([LocalWide]) the screen has no height for that - the sleeve alone filled it and pushed
 * everything else off - so they stand side by side: the panel on the left, as wide as the screen is tall
 * (the sleeve its whole square), the controls down the rest.
 */
@Composable
private fun PlayerHalves(wide: Boolean, panel: @Composable ColumnScope.() -> Unit, controls: @Composable ColumnScope.() -> Unit) {
    if (!wide) Column(Modifier.fillMaxSize().windowInsetsPadding(gestureBarRoom).footOnScreen()) { panel(); controls() }
    else androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxSize()) {
        // Wider than it is tall: the sleeve is a band across the cover, cropped above and below rather than at
        // the sides. The controls keep their place (the square's edge) and stand over the sleeve's soft edge,
        // which runs on under them towards the middle; the lyrics and the queue stop where the controls start.
        val controlsAt = minOf(maxHeight, maxWidth * 0.5f)
        // Clearly wider than tall, reaching [UNDER_TEXT] in under the controls, which keep their place.
        val side = minOf(controlsAt + UNDER_TEXT, maxWidth * 0.7f)
        // The cover at the end (LocalCoverAtEnd): the same two halves, the other way round.
        val atEnd = LocalCoverAtEnd.current
        Box(Modifier.fillMaxSize()) {
            androidx.compose.runtime.CompositionLocalProvider(LocalUnderControls provides (side - controlsAt).coerceAtLeast(0.dp)) {
                Column(Modifier.width(side).fillMaxHeight().align(if (atEnd) Alignment.TopEnd else Alignment.TopStart)) { panel() }
            }
            Column(
                // Clear of what stands at this edge: the navigation buttons, or the camera's punch hole with the phone turned the other way.
                // The same room kept above as below (the gesture bar's, or the status bar's if it is shown), so the
                // controls stand in the middle of the screen's height rather than of what is above the gesture bar.
                Modifier.padding(start = if (atEnd) 0.dp else controlsAt, end = if (atEnd) controlsAt else 0.dp).fillMaxSize().padding(vertical = barRoom())
                    .windowInsetsPadding(sideRoom(if (atEnd) androidx.compose.foundation.layout.WindowInsetsSides.Start else androidx.compose.foundation.layout.WindowInsetsSides.End))
                    .padding(start = if (atEnd) 0.dp else 8.dp, end = if (atEnd) 8.dp else 0.dp),
                verticalArrangement = Arrangement.Center,
            ) { controls() }
        }
    }
}

/**
 * The upright player's column, its foot kept on screen. The sleeve is as tall as the screen's width makes it, so
 * on a short screen (16:9 with the navigation buttons, a large display size) the column is taller than the
 * screen. Measured without a height limit, the column shares out only the screen's height among its weights,
 * which is the same layout wherever it fits; where it doesn't, it rises by the difference: the sleeve's top goes
 * off the top edge rather than the times and the transport off the bottom.
 */
private fun Modifier.footOnScreen(): Modifier = layout { measurable, constraints ->
    val column = measurable.measure(constraints.copy(minHeight = constraints.maxHeight, maxHeight = androidx.compose.ui.unit.Constraints.Infinity))
    layout(column.width, constraints.maxHeight) { column.place(0, minOf(0, constraints.maxHeight - column.height)) }
}

internal data class PlayerTitleMeta(
    val key: String?, val title: String, val artist: String, val album: String,
    val artistId: String?, val albumId: String?,
    /** The song, whose artist and album open in the source it comes from; null while nothing plays. */
    val song: dev.nori.music.ffi.model.Song?,
)

/** A station's own title is what it announces, so what it plays next changes the block as the next song does. */
internal fun playerTitleMeta(song: dev.nori.music.ffi.model.Song?) = song?.let {
    PlayerTitleMeta(if (it.isRadio) "${it.id} ${it.title}" else it.id, say.title(it.title), it.artist, say.album(it.album, it.albumId != null), it.artistId, it.albumId, it)
} ?: PlayerTitleMeta(null, say.playerIdle, "", "", null, null, null)

/**
 * Where the sound is going, and one tap to change it: the glyph is what plays - another device of
 * [otherDevice]'s kind named [otherName] (the core's `Remote::active`), lit, or this phone's own output
 * (its speaker, headphones, Bluetooth).
 *
 * The picker itself is Android's own: `Settings.Panel.ACTION_MEDIA_OUTPUT` is the documented way in
 * and lists Bluetooth, wired, USB and any Cast target the system knows about - far more than this app
 * could offer on its own, and the same sheet the media notification opens. Some builds do not carry
 * that panel; they get SystemUI's dialog, and a device with neither is simply told what it is playing
 * through rather than being left with a button that does nothing.
 */
@Composable
internal fun OutputButton(
    otherDevice: dev.nori.music.ffi.remote.DeviceKind?, otherName: String?, size: androidx.compose.ui.unit.Dp,
    idle: androidx.compose.ui.graphics.ColorProducer, lit: androidx.compose.ui.graphics.ColorProducer,
    modifier: Modifier = Modifier,
) {
    val settings: SettingsViewModel = appViewModel()
    val o = outputShown()
    // Where a plugin casts is where the music plays, whatever this phone's own output is.
    val cast by settings.pluginCast.collectAsStateWithLifecycle()
    val playingOn = otherName ?: cast?.device
    val icon = otherDevice?.let(::kindIcon) ?: cast?.let { castIcon(it.look) } ?: outputIcon(o.glyph, LocalTv.current)
    val description = remember(o, playingOn, say) { playingOn?.let(say::devicePlayingOn) ?: say.outputDescription(o.port, o.name) }
    // Headphones a plugin controls: their battery beside their name, and the button opens nori's devices.
    val here = outputHeadphones()
    val open = LocalDevices.current
    val color = if (otherDevice != null) lit else idle
    // The device's name beside the glyph, both one target.
    Row(
        modifier.clip(RoundedCornerShape(Radius.pill)).clickable(onClick = open).heightIn(min = 48.dp).padding(horizontal = 14.dp),
        Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
    ) {
        LookIcon(icon, description, Modifier.size(size), color)
        LookText(
            playingOn ?: say.outputName(o.port, o.name).let { name -> here?.level?.let { say.withLevel(name, it) } ?: name }, color, Modifier.weight(1f, fill = false),
            style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp),
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
    }
}

internal fun openOutputPicker(context: android.content.Context, output: dev.nori.music.ffi.devices.OutputLook, tell: (String) -> Unit) {
    // Android 14 and later have a public call for exactly this, and it is the one that works on a
    // current phone: the same output switcher the media controls open, listing Bluetooth, wired, USB
    // and any Cast target the system knows about.
    if (android.os.Build.VERSION.SDK_INT >= 34 &&
        runCatching { android.media.MediaRouter2.getInstance(context).showSystemOutputSwitcher() }.getOrDefault(false)
    ) return
    // Android 11 to 13: SystemUI opens the same dialog on a *broadcast*, not an activity. The first
    // version of this started it as an activity, which can never resolve - on a phone the button did
    // nothing but name the output.
    if (android.os.Build.VERSION.SDK_INT >= 30) {
        val sent = runCatching {
            context.sendBroadcast(
                android.content.Intent("com.android.systemui.action.LAUNCH_MEDIA_OUTPUT_DIALOG")
                    .setPackage("com.android.systemui")
                    .putExtra("package_name", context.packageName),
            )
        }.isSuccess
        if (sent && android.os.Build.VERSION.SDK_INT < 34) return
    }
    // Android 10: the Settings panel.
    if (android.os.Build.VERSION.SDK_INT >= 29 && runCatching {
            context.startActivity(
                android.content.Intent("android.settings.panel.action.MEDIA_OUTPUT")
                    .putExtra("com.android.settings.panel.extra.PACKAGE_NAME", context.packageName)
                    .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK),
            )
        }.isSuccess
    ) return
    tell(say.playingThrough(say.outputLabel(output.port, output.name)))
}

/**
 * The player's side margin. Apple keeps its title, seek bar and title-row buttons 8.2 % of the
 * screen's width in from each edge - measured on `w4` - which on a 411 dp wide phone is 33 dp; ours sat
 * at 26 and 16, so everything read as pushed against the sides.
 */
internal val PLAYER_GUTTER = 33.dp

/** How long the artwork, the lyrics and the queue take to dissolve into one another: a move's, as the cover travels between them. */
private val PANEL_MS: Int get() = stage.moveMs

// Which clock the player's [LiveLook] is on: none (one look), the post-skip fade, or the sleeve's slide.
private const val MIX_NONE = 0
private const val MIX_FADE = 1
private const val MIX_SLIDE = 2

/**
 * Width over height of the player's sleeve. Album art is square - Apple's too - so theirs is the
 * square scaled up and cropped at the left and right edges to fill a taller box. Crop the region of
 * `w4` that spans where a full-width square would have ended and the flowers below that line are as
 * sharp as the ones above it, with a strip of red tape running across it unbroken: it is the picture,
 * not the blur behind it. That is the whole trick, and it is why their sleeve can touch the top edge
 * and still reach down behind the title, which no square can do. A phone's box: a desktop window
 * lays its player out otherwise, so the ratio is the phone's layout and not the core's. At 0.56 the sleeve
 * is about 80 % of a 20:9 screen's height; the title block rises [PLAYER_RISE] into it.
 */
private const val SLEEVE = 0.56f

/**
 * The most of the window's height the sleeve may take: what [SLEEVE] makes of a 19.5:9 phone, the widest
 * common one. [SLEEVE] alone is a share of the width, so on a wider screen (16:9, a foldable's inner or cover
 * screen, a tablet held upright) the sleeve grew taller than the controls left room for, and the column
 * rose (footOnScreen) until only the bottom of the cover was on screen. Capped here, a wider screen gets
 * a squarer sleeve that shows the cover whole instead; 19.5:9 and taller are unchanged.
 */
private const val SLEEVE_SHARE = 9f / 19.5f / SLEEVE

/**
 * The upright sleeve's height for a [width] wide sleeve in a [window] tall window, in pixels: [SLEEVE] of the
 * width, at most [SLEEVE_SHARE] of the window and never less than the width - the sleeve is the square
 * cropped at the sides, never above and below, which the cover's flight to it relies on (FlyingCover).
 */
internal fun sleeveHeight(width: Int, window: Int): Int {
    val tall = (width / SLEEVE).roundToInt()
    if (window <= 0) return tall
    return minOf(tall, (window * SLEEVE_SHARE).roundToInt()).coerceAtLeast(width)
}

/** How far the title block rises into the sleeve: the cover runs on a good way behind the words. */
private val PLAYER_RISE = Space.titleRise + 98.dp

/** A soft sleeve's own box as the sleeve: its bottom (its right edge, on its side) and its whole height (width). */
private val SLEEVE_ALL: (Size) -> Pair<Float, Float> = { it.height to it.height }

/**
 * The artwork full-bleed: edge to edge, square corners, no shadow - the sleeve it is. Its bottom
 * third melts into the page wash (transparent to the wash colour at that height), so there is no
 * line where the picture ends - the same dissolve the album page uses.
 */
@Composable
private fun Artwork(
    vm: PlayerViewModel, art: SleeveArt, currentUrl: String?,
    previousUrl: String?, nextUrl: String?,
    /** The same two records at the size the colours are worked out from; see PageShift. */
    previousTint: String?, nextTint: String?,
    songs: Songs,
    slide: SleeveSlide, shift: PageShift,
    /** A plugin's looping sleeve, or null when the song has none. */
    motion: SleeveMotion?,
    /** On screen and the app in front. */
    live: State<Boolean>,
    /**
     * Where the sleeve is drawn: the whole picture, under the title as well, raised with its column off a short
     * screen and past the screen's edges where it bleeds.
     */
    placed: (androidx.compose.ui.layout.LayoutCoordinates) -> Unit,
) {
    val window = androidx.compose.ui.platform.LocalWindowInfo.current.containerSize.height
    Box(Modifier.fillMaxWidth(), Alignment.TopCenter) {
        Box(
            // Not square. Measure `w4` and Apple's sleeve runs from the very top edge of the screen down
            // to about half of it - 977 wide by roughly 1050 tall - so it is the cover scaled to fill and
            // cropped a little at the sides. That is how it manages to have no top edge *and* reach down
            // behind the title; a full-width square can only do one or the other. Cover crops already.
            Modifier.bleed().then(if (LocalWide.current) Modifier.fillMaxSize() else Modifier.fillMaxWidth().layout { measurable, constraints ->
                val w = constraints.maxWidth
                val h = sleeveHeight(w, window)
                val placeable = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(w, h))
                layout(w, h) { placeable.place(0, 0) }
            })
                .onGloballyPositioned(placed),
        ) {
            val answered by vm.answered.collectAsStateWithLifecycle()
            SleeveCarousel(
                art, currentUrl, previousUrl, nextUrl, previousTint, nextTint, songs,
                onPrevious = vm::previousItem, onNext = vm::next, answered = answered, slide = slide, shift = shift, motion = motion, live = live,
            )
            // Just enough shade under the status bar for its icons to read on a pale cover; the same
            // amount the album page uses, and invisible against anything darker.
            // On its side the sleeve's right edge goes soft (SoftSleeve), and the shade goes with it: stopping
            // where the sleeve does, it would be a darker block with a hard edge across the top of the soft band.
            val across = LocalWide.current
            val turned = across && LocalCoverAtEnd.current
            Box(
                Modifier.fillMaxWidth().fillMaxHeight(stage.statusShadeTo)
                    .then(if (across) Modifier.graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen; if (turned) scaleX = -1f }
                        .rubOutBottom(across = true) { (size.width - size.width * stage.acrossMelt) to size.width } else Modifier)
                    .background(remember { Brush.verticalGradient(0f to Color.Black.copy(alpha = stage.statusShade), 1f to Color.Transparent) }),
            )
            // Nothing is drawn here to soften the sleeve's bottom. There is one blurred copy of the
            // cover on this screen - the page's - and it sits still behind everything at the sleeve's
            // own size. The records are rubbed out over the sleeve's last rows (see SleeveCarousel), a
            // band that stays put whatever the records do, so the page's blur shows through it.
        }
    }
}

/**
 * The sleeve's soft bottom: a band of rows at the sleeve's bottom edge rubbed out of whatever is drawn
 * over them, so that a record ends by going soft into the page instead of on a line. What shows
 * through is the page's own blurred copy of the cover, drawn at the sleeve's size and place.
 *
 * The band belongs to the sleeve, not to the records: it is the same rows of the screen whether a
 * record is lying flat, lifted and small, sliding past or flying in from the now playing bar. A record
 * picked up is a whole square above the band; put down, it grows back into it and goes soft where it
 * always did. Every version of this that gave each record its own soft bottom had that softness
 * travel and change size with the record - a blur moving about the screen - and, with two records
 * side by side, a seam between two blurs.
 */
private fun rubOutBrush(top: Float, bottom: Float, across: Boolean = false): Brush =
    // The melt's own easing, in stops, and why its tail finishes by 70 %: nori_look::sleeve::RUB_OUT.
    alphaGradient(if (across) stage.acrossRubOut else stage.rubOut, Color.Black, top, bottom, across)

/**
 * Rubs the band from [top] to [bottom] out of what [content] drew; the brush is made once per place.
 * [across]: the band runs down the right edge instead, from x [top] to [bottom].
 */
private fun Modifier.rubOutBottom(across: Boolean = false, band: androidx.compose.ui.draw.CacheDrawScope.() -> Pair<Float, Float>): Modifier = drawWithCache {
    val (top, bottom) = band()
    val brush = if (bottom > top) rubOutBrush(top, bottom, across) else null
    val at = if (across) Offset(top, 0f) else Offset(0f, top)
    val area = if (across) Size(bottom - top, size.height) else Size(size.width, bottom - top)
    onDrawWithContent {
        drawContent()
        if (brush != null) drawRect(brush, topLeft = at, size = area, blendMode = androidx.compose.ui.graphics.BlendMode.DstOut)
    }
}

/**
 * The same flight as [FlyingCover] between two thumbnails: the lyrics header's and the now playing
 * bar's. One picture moving and changing size in root coordinates, never one swapped for another,
 * and the corners round off from the one to the other on the way.
 */
@Composable
private fun FlyingThumb(sheet: PlayerSheet, url: String?) {
    val flying by remember { androidx.compose.runtime.derivedStateOf { sheet.progress.value > 0f && sheet.progress.value < 1f } }
    val to = sheet.panelCover
    if (!flying || sheet.miniCover == Rect.Zero || to == Rect.Zero) return
    val density = androidx.compose.ui.platform.LocalDensity.current
    val side = with(density) { to.height.toDp() }
    val fromRadius = with(density) { MINI_COVER_CORNER.toPx() }
    val toRadius = with(density) { 9.dp.toPx() }
    val shapes = remember { CornerShapes() }
    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier.requiredSize(side).align(Alignment.TopStart)
                .graphicsLayer {
                    val t = sheet.progress.value.coerceIn(0f, 1f)
                    val from = sheet.miniCover
                    fun mix(a: Float, b: Float) = a + (b - a) * t
                    val k = (mix(from.height, to.height) / to.height).coerceAtLeast(0.01f)
                    transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
                    scaleX = k; scaleY = k
                    translationX = mix(from.left, to.left)
                    translationY = mix(from.top, to.top)
                    shape = shapes.of(mix(fromRadius, toRadius) / k)
                    clip = true
                },
        ) { Cover(url, side, radius = 0.dp) }
    }
}

/**
 * The cover between the artwork and the lyrics: the sleeve shrinks into the lyrics header's thumbnail
 * and grows back out of it, one picture the whole way. Both ends stand their own copy down while this
 * runs (PlayerSheet.panelFlight), so there is never a second cover on screen.
 *
 * It is the same trick as the flight out of the now playing bar below: the square is laid out once at
 * the sleeve's size and only moved and scaled by a layer, so nothing is measured or decoded again
 * while it travels. [progress] is the panel change's own 0..1, read in the draw phase.
 */
@Composable
private fun PanelFlight(
    art: SleeveArt, thumb: Rect, sleeve: Rect, toThumb: Boolean,
    motion: SleeveMotion?, progress: FloatReader,
) {
    val density = androidx.compose.ui.platform.LocalDensity.current
    val side = with(density) { sleeve.height.toDp() }
    val thumbRadius = with(density) { 9.dp.toPx() }
    val sleeveRadius = with(density) { 2.dp.toPx() }
    val shapes = remember { CornerShapes() }
    // 0 at the sleeve, 1 at the thumbnail, whichever way the change is going.
    val away = FloatReader { progress.read().coerceIn(0f, 1f).let { if (toThumb) it else 1f - it } }
    // How much of the sleeve's own dressing the cover still has: all of it in the sleeve, none by the
    // time it is under half way to the thumbnail.
    val dressed = FloatReader { smooth(1f - away.read(), 0.55f, 1f) }
    Box(Modifier.fillMaxSize()) {
        // The sleeve's soft bottom stays where the sleeve's is (see SoftSleeve): the record flying through
        // those rows goes soft there and is whole everywhere else, and its blur leaves with the record and
        // comes back as it lands. The cover never leaves the sleeve's box on the way (the thumbnail is in the
        // header above its bottom), so the layer is that box rather than the screen.
        SoftSleeve(Modifier.over(sleeve), blur = dressed) {
            Box(
                Modifier.requiredSize(side).align(Alignment.TopStart)
                    .graphicsLayer {
                        val t = away.read()
                        val eased = t * t * (3f - 2f * t)
                        fun mix(a: Float, b: Float) = a + (b - a) * eased
                        val k = (mix(sleeve.height, thumb.height) / sleeve.height).coerceAtLeast(0.01f)
                        transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
                        scaleX = k; scaleY = k
                        // The sleeve is the square cropped at its sides, so the square starts wider than it and
                        // centered on it; layout has already put it there, which `overhang` takes back out, with
                        // the sleeve's own place, before the travel is applied.
                        val overhang = (sleeve.width - size.width) / 2f
                        translationX = mix(sleeve.center.x - sleeve.height / 2f, thumb.left) - sleeve.left - overhang
                        translationY = mix(sleeve.top, thumb.top) - sleeve.top
                        shape = shapes.of(mix(sleeveRadius, thumbRadius) / k)
                        clip = true
                    },
            ) {
                SleeveImage(art, Modifier.fillMaxSize())
                // The loop's still leaves the sleeve with it and comes back as it lands.
                motion?.let { MotionStill(it, dressed::read) }
                SleeveShade(dressed)
            }
        }
    }
}

/**
 * The sleeve's soft bottom round whatever [content] draws in it - the records at rest or in the hand, the
 * cover flying up from the now playing bar, the cover shrinking into the lyrics. There is one of these
 * wherever the sleeve is drawn, so its bottom is the same thing in all of them and nothing about it
 * changes on the frame one hands over to the next.
 *
 * Two parts, both in [content]'s own layer, or the erase would take the page behind it too. Rubbing out
 * only fades: a sharp line in the picture inside the band - a frame, a black strip - stays a sharp line,
 * fainter. So a blurred copy of the content is faded in over it just above the band, and the band is
 * rubbed out of both (see rubOutBottom): sharp, then soft, then the page's own blur, with no step
 * between. The blurred copy is Android 12 and later; a switch in Appearance turns it off. [content] is
 * composed a second time as that copy and told so, for anything that can only be drawn once.
 *
 * [sleeve] is the sleeve's bottom and height in this box's own pixels. [blur] is how much of the blurred
 * copy is drawn, read in the draw phase: 1 for a sleeve at rest, less as the picture leaves it. Only the
 * resting sleeve had the blur at first, so it vanished on the first frame of every move away from it and
 * came back on the last frame of every move into it - when a record was put down, when the player
 * opened, when the lyrics closed. Now it leaves and comes back with the move itself.
 */
@Composable
internal fun SoftSleeve(
    modifier: Modifier,
    sleeve: (Size) -> Pair<Float, Float> = SLEEVE_ALL,
    blur: FloatReader = FloatReader { 1f },
    content: @Composable androidx.compose.foundation.layout.BoxScope.(blurred: Boolean) -> Unit,
) {
    val soft = android.os.Build.VERSION.SDK_INT >= 31
    val blurPx = with(androidx.compose.ui.platform.LocalDensity.current) { BAND_BLUR.toPx() }
    // A white, cream or black page has a wash in its own tint only (nori_look's wash), and the blurred band
    // has to arrive at the same thing: blurred as it is, A Beautiful Lie's red lettering spread across its
    // white bottom as a pink haze over a grey page. So on such a page the band keeps its light and dark
    // but takes the page's tint - grey on white, cream on cream, whatever the page is, nothing fixed. A
    // coloured page keeps the band's colours, as its wash does. Which it is, and the tint, are the look's
    // (nori_look::dress); read in the draw phase.
    val band = if (android.os.Build.VERSION.SDK_INT >= 31) remember(blurPx) { BandEffect(blurPx / BAND_SCALE) } else null
    val look = LocalLook.current
    // On its side the sleeve's soft edge is its right one, towards the controls: the same band and blur,
    // turned. [sleeve] is then its right edge and width.
    val across = LocalWide.current
    val edge: (Size) -> Pair<Float, Float> = if (across && sleeve === SLEEVE_ALL) { { it.width to it.width } } else sleeve
    // With the cover at the end (a car's driver on the left) the sleeve is turned round whole, soft edge and
    // blur with it, and the picture turned back inside it: the soft edge faces the controls, never the picture.
    val mirror = across && LocalCoverAtEnd.current
    // Upright over the whole sleeve, the blurred copy can show only from its mask's top down: it is laid out,
    // and blurred, over those rows alone (and the blur's reach above them), about half the sleeve, rather than
    // over the whole of it on every frame. The rows it leaves out are the ones it shows nothing in.
    val cropped = !across && sleeve === SLEEVE_ALL
    val cut = remember { IntArray(1) }
    // Upright, the sleeve fades into its page itself (SleeveFade), into the wash or Midnight's black alike:
    // a gradient ending at full slope shows a line where the picture stops.
    val fade = if (!across && android.os.Build.VERSION.SDK_INT >= 33) remember { SleeveFade() } else null
    Box(
        modifier
            .graphicsLayer {
                compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen; if (mirror) scaleX = -1f
                renderEffect = fade?.let { f -> val (bottom, height) = edge(size); f.effect(bottom - height * stage.fadeMelt, bottom) }
            }
            .then(if (fade != null) Modifier else Modifier.rubOutBottom(across) { val (bottom, height) = edge(size); (bottom - height * (if (across) stage.acrossMelt else MELT)) to bottom }),
    ) {
        // The sharp picture gives way to the blurred copy by the same mask, so the two always add up to one. Laid
        // under it instead, the sharp picture showed through wherever the blur is thin: at the edge of a record
        // shrinking past the title on a pull down, a hard line across the soft band.
        Box(
            if (!soft || band == null) Modifier.fillMaxSize() else Modifier.fillMaxSize().drawWithCache {
                val (bottom, height) = edge(size)
                val top = bottom - height
                val mask = if (across) alphaGradient(stage.acrossSoft, Color.Black, top + height * (1f - stage.acrossMelt), top + height, true)
                else alphaGradient(stage.soft, Color.Black, top + height * stage.softFrom, top + height * stage.softTo, false)
                onDrawWithContent {
                    drawContent()
                    val shown = blur.read().coerceIn(0f, 1f)
                    if (shown > 0f) drawRect(mask, alpha = shown, blendMode = androidx.compose.ui.graphics.BlendMode.DstOut)
                }
            },
        ) { Unturned(mirror) { content(false) } }
        if (soft && band != null) Box(
            Modifier.fillMaxSize()
                .then(if (!cropped) Modifier else Modifier.layout { measurable, constraints ->
                    val full = constraints.maxHeight
                    cut[0] = (full * stage.softFrom - BAND_REACH * blurPx).toInt().coerceIn(0, full)
                    val placeable = measurable.measure(constraints.copy(minHeight = full - cut[0], maxHeight = full - cut[0]))
                    layout(constraints.maxWidth, full) { placeable.place(0, cut[0]) }
                }),
        ) {
            // The blurred copy is drawn, blurred and masked at a [BAND_SCALE]th of the screen's resolution and
            // stretched back over its box: a blur this wide leaves no detail that needs the pixels. At full size
            // its two layers and the blur's output were among a frame's largest textures, made again on every
            // frame the picture moves (the player opening), and with the sharp sleeve's they outgrew the GPU's
            // cache, so every frame of the flight allocated its textures anew.
            var whole by remember { mutableStateOf(androidx.compose.ui.unit.IntSize.Zero) }
            Box(
                Modifier
                    .layout { measurable, constraints ->
                        val w = constraints.maxWidth
                        val h = constraints.maxHeight
                        if (whole.width != w || whole.height != h) whole = androidx.compose.ui.unit.IntSize(w, h)
                        val small = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(reduced(w), reduced(h)))
                        layout(w, h) {
                            // At nought the layer is skipped whole, blur and all.
                            small.placeWithLayer(0, 0) {
                                transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
                                scaleX = w / small.width.toFloat()
                                scaleY = h / small.height.toFloat()
                                compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen
                                alpha = blur.read().coerceIn(0f, 1f)
                                // Added to the sharp picture's share, not laid over it, which would take that share away twice.
                                blendMode = androidx.compose.ui.graphics.BlendMode.Plus
                            }
                        }
                    }
                    .drawWithCache {
                        // Where the blurred copy shows: nowhere above the band's upper reach, all of it by the
                        // time the rub-out is under way. Eased, so its own start is no line. One brush per
                        // size and place, not one per frame. Worked out on the box's whole size and drawn shrunk.
                        // Cropped, this box starts `cut` rows down the sleeve.
                        val full = Size(whole.width.toFloat(), whole.height.toFloat())
                        val (bottom, height) = if (cropped) (full.height + cut[0]).let { (it - cut[0]) to it } else edge(full)
                        val top = bottom - height
                        val mask = if (across) alphaGradient(stage.acrossSoft, Color.Black, top + height * (1f - stage.acrossMelt), top + height, true)
                        else alphaGradient(stage.soft, Color.Black, top + height * stage.softFrom, top + height * stage.softTo, false)
                        onDrawWithContent {
                            drawContent()
                            if (full.width > 0f && full.height > 0f) {
                                scale(size.width / full.width, size.height / full.height, Offset.Zero) {
                                    drawRect(mask, size = full, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn)
                                }
                            }
                        }
                    },
            ) {
                Box(Modifier.fillMaxSize().graphicsLayer { renderEffect = band.of(look) }) {
                    // The whole sleeve's picture at its own size, shrunk, and moved up by the rows the box leaves out.
                    Box(Modifier.layout { measurable, constraints ->
                        val w = whole.width.coerceAtLeast(1)
                        val h = whole.height.coerceAtLeast(1)
                        val shift = if (cropped) cut[0] else 0
                        val placeable = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(w, h + shift))
                        layout(constraints.maxWidth, constraints.maxHeight) {
                            placeable.placeWithLayer(0, 0) {
                                transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
                                scaleX = constraints.maxWidth / w.toFloat()
                                scaleY = constraints.maxHeight / h.toFloat()
                                translationY = -shift * scaleY
                            }
                        }
                    }) { Unturned(mirror) { content(true) } }
                }
            }
        }
    }
}

/**
 * The sleeve's fade into its page, from y `top` to `bottom` of its layer: what is kept falls as nori_look's
 * `sleeve_keep`, worked out at full precision and dithered once, as it is rounded to the screen's eight
 * bits. Faded in the layer instead, every level is rounded first, and the last few stood as bands with a
 * line where the last one met the page. Nothing is lit where the fade leaves nothing of the picture.
 */
@androidx.annotation.RequiresApi(33)
private class SleeveFade {
    private val shader = android.graphics.RuntimeShader(
        """
        uniform shader content;
        uniform float top;
        uniform float bottom;
        uniform float power;
        half4 main(float2 p) {
            half4 c = content.eval(p);
            float t = clamp((p.y - top) / (bottom - top), 0.0, 1.0);
            c *= pow(1.0 - t, power) * (1.0 + power * t);
            float n = fract(sin(dot(floor(p), float2(12.9898, 78.233))) * 43758.5453);
            c.rgb = max(c.rgb + (n - 0.5) / 255.0, 0.0);
            c.a = max(c.a, max(c.r, max(c.g, c.b)));
            return c;
        }
        """,
    ).apply { setFloatUniform("power", stage.fadePower) }
    private var made: Triple<Float, Float, androidx.compose.ui.graphics.RenderEffect>? = null

    /** The effect for a band from [top] to [bottom]; made again only when the band moves. */
    fun effect(top: Float, bottom: Float): androidx.compose.ui.graphics.RenderEffect =
        made?.takeIf { it.first == top && it.second == bottom }?.third ?: run {
            shader.setFloatUniform("top", top)
            shader.setFloatUniform("bottom", bottom)
            android.graphics.RenderEffect.createRuntimeShaderEffect(shader, "content").asComposeRenderEffect().also { made = Triple(top, bottom, it) }
        }
}

/** The sleeve band's blur, and how many of it reach above the band (past that a blur adds next to nothing). */
private val BAND_BLUR = 22.dp
private const val BAND_REACH = 3f

/** How many times smaller the band's blurred copy is drawn and blurred than the screen shows it. */
private const val BAND_SCALE = 4

/** A side of [BAND_SCALE] times fewer pixels, rounded up so the stretched copy covers its box. */
private fun reduced(side: Int): Int = ((side + BAND_SCALE - 1) / BAND_SCALE).coerceAtLeast(1)

/** [content] turned back the right way round inside something turned round ([turned]), or as it is. */
@Composable
private fun Unturned(turned: Boolean, content: @Composable androidx.compose.foundation.layout.BoxScope.() -> Unit) {
    if (!turned) Box(Modifier.fillMaxSize(), content = content)
    else Box(Modifier.fillMaxSize().graphicsLayer { scaleX = -1f }, content = content)
}

/**
 * The shade under the status bar, on a picture travelling into or out of the sleeve: just enough for the
 * status bar's icons to read on a pale cover, as the sleeve has. It belongs to the sleeve, so it arrives
 * with the picture - at [strength] - rather than being there from the thumbnail on, or missing until the
 * sleeve takes over and then there in one frame.
 */
@Composable
private fun SleeveShade(strength: FloatReader) {
    Box(
        // One rect: its alpha needs no offscreen copy of the whole square, which on every frame of a flight
        // was a texture the size of the cover.
        Modifier.fillMaxSize().graphicsLayer { alpha = strength.read(); compositingStrategy = CompositingStrategy.ModulateAlpha }.drawWithCache {
            val shade = Brush.verticalGradient(
                0f to Color.Black.copy(alpha = stage.statusShade), 1f to Color.Transparent,
                startY = 0f, endY = size.height * stage.statusShadeTo,
            )
            val area = androidx.compose.ui.geometry.Size(size.width, size.height * stage.statusShadeTo)
            onDrawBehind { drawRect(shade, size = area) }
        },
    )
}

/**
 * The square of the cover in flight, [t] of the way from the mini player's cover [from] to the [sleeve] as drawn,
 * all in the sheet's coordinates. It lands on the sleeve's own square, centered in it, wherever the sleeve is: at the
 * sheet's top, or above it (a column taller than a short screen, the bleed).
 */
internal fun coverFlight(t: Float, from: Rect, sleeve: Rect): Rect {
    // Ease size and horizontal travel so the cover shrinks and tucks into the mini cover slot alongside the
    // sheet instead of lingering oversized while the last few percent of a close finish.
    val scale = t.pow(1.35f)
    val side = from.height + (sleeve.height - from.height) * scale
    val across = smooth(t, 0f, 0.75f)
    val x = from.center.x + (sleeve.center.x - from.center.x) * across
    // Onto the sheet's top early, so the shelf is never seen above the cover. The sheet's top edge cuts off what
    // goes over it, so the cover rises to a sleeve above that edge with the square of its growth, and never faster
    // than it grows: what shows of it only grows.
    val over = -sleeve.top
    val rise = if (over > 0f) over * scale.pow(minOf(2f, (sleeve.height - from.height) / over)) else 0f
    val y = from.top * (1f - smooth(t, 0f, 0.35f)) - rise
    return Rect(x - side / 2f, y, x + side / 2f, y + side)
}

/** Laid out as [sleeve], in its parent's coordinates: the soft band, the crop and the picture a flight lands on are the sleeve's own. */
private fun Modifier.over(sleeve: Rect): Modifier = layout { measurable, constraints ->
    val placeable = measurable.measure(androidx.compose.ui.unit.Constraints.fixed(sleeve.width.roundToInt(), sleeve.height.roundToInt()))
    layout(constraints.maxWidth, constraints.maxHeight) { placeable.place(sleeve.left.roundToInt(), sleeve.top.roundToInt()) }
}

/** 0 up to [from], 1 from [to] on, and a smooth step in between. */
internal fun smooth(x: Float, from: Float, to: Float): Float {
    val t = ((x - from) / (to - from)).coerceIn(0f, 1f)
    return t * t * (3f - 2f * t)
}

/**
 * The cover in flight: from the mini player's thumbnail to the sleeve, one picture changing size and
 * place with the rising shelf. Because it renders at full opacity while the mini player hides its own
 * copy, the small and large covers are one continuous element with no ghosting behind it.
 *
 * It is the whole square the entire way, never a cropped window on it: as it grows it simply runs off
 * both sides of the sleeve's box, which crops it at the end to exactly what the sleeve shows (the sleeve
 * is the square cropped at the sides), so the last frame is the real sleeve pixel for pixel and the
 * hand-over cannot be seen. The box is where the sleeve is drawn, not the screen's top: a column taller
 * than a short screen raises the sleeve above it (footOnScreen), and the sleeve bleeds past the edges while
 * the screen drifts. A window narrowing from square to the sleeve's shape read as the picture being cut
 * while it moved.
 *
 * The picture is laid out once, as the full square at the sleeve's height, and moved and grown only
 * by a layer transform. Growing it by layout
 * instead gave the image a new size every frame, and each new size was a new decode and a new texture:
 * the flight stalled for a third of a second at a time.
 *
 * The small rendition the mini player already has sits under the large one, so the first frame of a
 * flight shows the picture even before the large one has come out of the cache.
 */
@Composable
private fun FlyingCover(sheet: PlayerSheet, rowUrl: String?, art: SleeveArt, sleeve: Rect?, motion: SleeveMotion?) {
    val flying by remember { androidx.compose.runtime.derivedStateOf { sheet.progress.value > 0f && sheet.progress.value < 1f } }
    if (sleeve == null || sheet.miniCover == Rect.Zero) return
    val density = androidx.compose.ui.platform.LocalDensity.current
    val thumbRadius = with(density) { MINI_COVER_CORNER.toPx() }
    val sheetRadius = with(density) { 14.dp.toPx() }
    val shapes = remember { CornerShapes() }
    val sheetCorners = remember { CornerShapes() }
    val dressed = FloatReader { smooth(sheet.progress.value, 0.5f, 1f) }
    Box(
        Modifier.fillMaxSize()
            .graphicsLayer {
                val t = sheet.progress.value.coerceIn(0f, 1f)
                val at = sheet.offset()
                translationX = at.x
                translationY = at.y
                // Clip full-bleed overhang to the shelf's own leading corners while keeping alpha at 1f.
                shape = sheetCorners.of((sheetRadius * (1f - t) * 4f).coerceAtMost(sheetRadius))
                clip = t < 1f
            }
            .drawWithContent { if (flying) drawContent() },
    ) {
        val side = with(density) { sleeve.height.toDp() }
        fun flown() = coverFlight(sheet.progress.value.coerceIn(0f, 1f), sheet.miniCover.translate(-sheet.closed()), sleeve)
        // SoftSleeve stays anchored to the sliding shelf's rows: while the cover is small it sits
        // completely above the soft band and stays sharp; as it grows into the sleeve its bottom
        // glides naturally through the blur and fade right behind the sliding title.
        val reach = with(density) { BAND_BLUR.toPx() } * BAND_REACH
        val blurred = FloatReader { if (flown().bottom - sleeve.top + reach >= sleeve.height * stage.softFrom) 1f else 0f }
        SoftSleeve(Modifier.over(sleeve), blur = blurred) {
            Box(
                Modifier.requiredSize(side).align(Alignment.TopStart)
                    .graphicsLayer {
                        val t = sheet.progress.value.coerceIn(0f, 1f)
                        val cover = flown()
                        val k = (cover.height / sleeve.height).coerceAtLeast(0.01f)
                        transformOrigin = androidx.compose.ui.graphics.TransformOrigin(0f, 0f)
                        scaleX = k; scaleY = k
                        // Layout has centered the square on the sleeve, which `overhang` takes back out, with the
                        // sleeve's own place, before the flight's is applied.
                        val overhang = (sleeve.width - size.width) / 2f
                        translationX = cover.left - sleeve.left - overhang
                        translationY = cover.top - sleeve.top
                        val midRadius = thumbRadius + (sheetRadius - thumbRadius) * smooth(t, 0.05f, 0.45f)
                        val visualRadius = midRadius * (1f - smooth(t, 0.75f, 1f))
                        shape = shapes.of(visualRadius / k)
                        clip = true
                    },
            ) {
                Box(Modifier.fillMaxSize().drawBehind { drawRect(art.plate) })
                if (art.current == null) Cover(rowUrl, 0.dp, Modifier.fillMaxSize(), radius = 0.dp, plate = false)
                SleeveImage(art, Modifier.fillMaxSize(), plate = false)
                motion?.let { MotionStill(it, dressed::read) }
                SleeveShade(dressed)
            }
        }
    }
}

/**
 * The sleeve's picture across songs. A picture at hand changes with the song, cross-fading over the
 * last one. One that still has to be read or fetched gets a moment ([HOLD_MS], so a cover on the disk
 * comes without the placeholder blinking in first); after that the last song's picture fades out to the
 * placeholder - a plate in the theme's own surface colour, no song's colour, with the loading sheen over
 * it - and the new one fades in from there when it comes. Never the last song's cover under the new
 * song's title for longer than that moment, and never a picture that came back for a song skipped past
 * (see [CoverTurn]). The very first picture fades in from the plate too, unless it came straight from
 * memory, where a fade would only be a delay.
 *
 * One of these feeds both the sleeve and the cover in flight: two requests for the same picture in the
 * same frame each decoded their own bitmap, and the second was uploaded to the GPU on the frame the
 * sleeve took over - a stall exactly at the landing.
 */
@androidx.compose.runtime.Stable
private class SleeveArt {
    /** What is showing, fading in over [previous] at [fade]. */
    var current by mutableStateOf<androidx.compose.ui.graphics.painter.Painter?>(null)
    val fade = androidx.compose.animation.core.Animatable(1f)
    /** Drawn at full strength immediately (set during composition when snapping while hidden or returning). */
    var snapped by mutableStateOf(false)
    /** The picture being left, at [previousAlpha]. */
    var previous by mutableStateOf<androidx.compose.ui.graphics.painter.Painter?>(null)
    val previousAlpha = androidx.compose.animation.core.Animatable(1f)
    var loading by mutableStateOf(true)
    /** The address of [current]. */
    var shownUrl by mutableStateOf<String?>(null)
    /** The song the sleeve has finished changing to, its picture shown or none to show: what a swipe waits for before it hands the sleeve back. */
    var settledUrl by mutableStateOf<String?>(null)
    /** The next picture goes straight in: a swipe has already slid it into place. */
    var snapNext = false
    /**
     * The cover of the song on the page, as the sleeve was last composed with it: what a record that
     * slides in by itself shows while the sleeve underneath is still changing (see SleeveCarousel).
     */
    var cover: CoverImage? = null
    /**
     * The theme's own look, no song's colours in it: the placeholder under the picture is its surface and
     * the sheen over the placeholder its ink, whatever song is playing. Read while drawing.
     */
    var neutral by mutableStateOf<Look>(FixedLook(IntArray(CoverLook.LEN)))
    /** The placeholder's colour. */
    val plate: Color get() = neutral.color(CoverLook.SURFACE_VARIANT)
    /** Which song's picture is wanted, and when the placeholder is due. */
    val turn = CoverTurn(HOLD_MS)
    /**
     * A record slid in for this address with no picture on it, or with its picture only part way in, and
     * the skip that asked for it: the sleeve is at the plate for it already, and the old picture is not to
     * come back while the player catches up with the change.
     */
    var clearedFor by mutableStateOf<Pending<String?>?>(null)
    /** Where the next picture's fade starts: how far in the record that slid in had it; below 0 for no such record. */
    var fadeFrom = -1f

    /**
     * A record has slid in over the sleeve for [url]'s address without its whole picture ([level] of it, 0
     * for none): the sleeve under it becomes the plate at once, since the picture that was on it has slid
     * away, and the new one carries on from [level] when the sleeve has it.
     */
    fun clearFor(url: Pending<String?>, level: Float) {
        current = null
        previous = null
        shownUrl = null
        settledUrl = null
        loading = level <= 0f
        fadeFrom = level.coerceIn(0f, 1f)
        clearedFor = url
    }

    /** Lets the current picture go, fading it out to the plate. */
    suspend fun letGo() {
        val leaving = current ?: return
        previous = leaving; current = null
        if (AppMotion.reduce) previousAlpha.snapTo(0f)
        else { previousAlpha.snapTo(1f); previousAlpha.animateTo(0f, androidx.compose.animation.core.tween(PLATE_OUT_MS)) }
        previous = null
    }
}

/** How long a song whose cover is not at hand keeps the last picture before the placeholder: nori-core's `stage`. */
private val HOLD_MS: Long get() = stage.sleeveHoldMs

/** The last picture fading out to the placeholder. */
private const val PLATE_OUT_MS = 360

/** A picture fading in over the placeholder. */
private const val PICTURE_IN_MS = 320

/** A picture fading in over the last song's. */
private const val PICTURE_OVER_MS = 480

/**
 * The sleeve as one record in a row of them: a sideways drag slides it and brings the next (or the
 * last) record in from the other edge, already drawn, the way Apple's does. Let go past a third of the
 * way, or flicked, the old one goes all the way off and the new one all the way in, and only then does
 * the song change. The new record then stays drawn over the sleeve until the sleeve has the same
 * picture, so there is no second change: no fade, no plate, no old cover coming back for a frame.
 *
 * The neighbours' pictures come from the cache the player keeps warm (PlayerViewModel's covers ahead),
 * so they are normally there before the finger is. Nothing here runs until a finger is down.
 */
@Composable
private fun SleeveCarousel(
    art: SleeveArt, currentUrl: String?, previousUrl: String?, nextUrl: String?,
    previousTint: String?, nextTint: String?, songs: Songs,
    onPrevious: () -> Long, onNext: () -> Long,
    /** The last skip's ticket the player's state answers ([PlayerViewModel.answered]). */
    answered: Long,
    slide: SleeveSlide, shift: PageShift,
    motion: SleeveMotion?,
    live: State<Boolean>,
) {
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val across = LocalWide.current
    // Where the record is, in pixels, written straight from the finger. Not an Animatable snapped to from
    // a coroutine per pointer event: on a flick several of those would still be queued when the finger
    // left, land on top of the animation already started and drag the record back.
    //
    // Every write also moves the page's colours with it (see `sync` below), there and then: the page used
    // to follow through a flow that made a list and boxed the offset on every frame of a drag.
    val offsetBox = remember { OffsetBox() }
    var offset by offsetBox
    // The one animation allowed to be running: a settle, or a record landing. A new gesture or a
    // button press takes it over.
    var moving by remember { mutableStateOf<Job?>(null) }
    // Bumped whenever a finger takes the record over. A landing that is cancelled half way still changes
    // the song, but it must not put the record back in the middle if a new drag is already moving it -
    // doing that wiped the new drag's first half, and the swipe that followed a swipe went nowhere.
    var gesture by remember { mutableIntStateOf(0) }
    // Bumped by every press on the transport's buttons, so a slide can tell whether it was cut short
    // by the next press (then its change still happens, and the record stays where it is for the next
    // slide to carry on) or by something else. See land.
    var presses by remember { mutableIntStateOf(0) }
    // How fast the record was moving, in pixels a second, the last time a slide moved it: the slide
    // that interrupts one starts from this rather than from rest.
    var speed by remember { mutableFloatStateOf(0f) }
    /** A finger is on the record. While it is, the record stays lifted whatever else finishes. */
    var holding by remember { mutableStateOf(false) }
    // 0 at rest, 1 while a finger holds the record: it lifts off the page - a little smaller, rounded,
    // with a shadow - and the cover's own blur shows round it. It goes back down once the song is in.
    val lift = remember { Animatable(0f) }
    val density = androidx.compose.ui.platform.LocalDensity.current
    val gap = with(density) { 18.dp.toPx() }
    val radius = with(density) { 22.dp.toPx() }
    val before = rememberCover(previousUrl, CoverSize.FULL)
    val after = rememberCover(nextUrl, CoverSize.FULL)
    val beforeFade = rememberPictureFade(before)
    val afterFade = rememberPictureFade(after)
    // A pointerInput block keyed on Unit is created once and never replaced, so anything it closes over
    // is whatever it was on the first composition - back then there was no queue, so the addresses were
    // null. That is what left a record landing under a name the sleeve could never match: the picture
    // of the song just left sat in the middle, at its lifted size, over the whole change until the
    // four-second timeout let go of it. Everything the gesture and the button queue read goes through
    // these instead, which are read at the moment they are used.
    val hasBefore by androidx.compose.runtime.rememberUpdatedState(previousUrl != null)
    val hasAfter by androidx.compose.runtime.rememberUpdatedState(nextUrl != null)
    // The covers too: one is made per address, so the one a gesture caught on the first composition is
    // a cover of nothing, with no picture in it - which is why a record could land with nothing to draw,
    // and the cover of the song being left stayed in the middle until the sleeve caught up.
    val afterNow by androidx.compose.runtime.rememberUpdatedState(after)
    val beforeNow by androidx.compose.runtime.rememberUpdatedState(before)
    val afterFadeNow by androidx.compose.runtime.rememberUpdatedState(afterFade)
    val beforeFadeNow by androidx.compose.runtime.rememberUpdatedState(beforeFade)
    val nextUrlNow by androidx.compose.runtime.rememberUpdatedState(nextUrl)
    val previousUrlNow by androidx.compose.runtime.rememberUpdatedState(previousUrl)
    val currentUrlNow by androidx.compose.runtime.rememberUpdatedState(currentUrl)
    val nextTintNow by androidx.compose.runtime.rememberUpdatedState(nextTint)
    val previousTintNow by androidx.compose.runtime.rememberUpdatedState(previousTint)
    /** The colours the last change asked for, held until the page is showing them. */
    var committedTint by remember { mutableStateOf<String?>(null) }
    val onNextNow by androidx.compose.runtime.rememberUpdatedState(onNext)
    val onPreviousNow by androidx.compose.runtime.rememberUpdatedState(onPrevious)
    // Taken from the composition, as the song is: an answer is never read ahead of the state it answers.
    val answeredNow by androidx.compose.runtime.rememberUpdatedState(answered)
    // The record that has been slid in, drawn over the sleeve until the sleeve shows it too. The drawn
    // picture itself, not the painter: the painter is handed the following song's address next.
    var landed by remember { mutableStateOf<androidx.compose.ui.graphics.painter.Painter?>(null) }
    /** The address [landed] is the picture of, and the skip that asked for it. */
    var landing by remember { mutableStateOf<Pending<String>?>(null) }
    /** The address of the song the last change asked the player for; see land. */
    var committed by remember { mutableStateOf<Pending<String?>?>(null) }
    LaunchedEffect(landing) {
        val l = landing ?: return@LaunchedEffect
        // Until the sleeve has finished changing to it (its picture shown, or none to show), or the player
        // answered the skip with another song.
        androidx.compose.runtime.snapshotFlow { art.settledUrl == l.asked || (l.answeredBy(answeredNow) && currentUrlNow != l.asked) }.first { it }
        landed = null; landing = null
    }
    // A song that changes by itself - the end of one, gapless, a crossfade, an AutoMix switch, a skip
    // from the notification - changes record the way a skip does: the record it left goes out one side
    // and the new one comes in from the other, lifted, and settles into the sleeve: a dissolve in place
    // next to a skip reads as the player snapping. The song on the page only moves when
    // the ear does (for a mix, where the incoming song becomes the louder), so the slide starts there.
    //
    // Decided while composing, so the first frame the new song is drawn on already has its record off
    // the edge and the one it left in the middle: an effect would run after that frame, and the new
    // cover would sit in the middle for it, then jump out and slide back in. Only a step to the song
    // either side (the one left is now the neighbour, so its picture is already there) and only with
    // both pictures in hand; anything else - a new queue, a song tapped far down the list, a cover not
    // loaded yet, reduced motion, the player out of sight - changes as it did.
    val passing = remember { Passing() }
    var askedId by remember { mutableStateOf<String?>(null) }
    val incoming = art.cover?.takeIf { it.url == currentUrl }?.painter
    val go = when {
        songs.current == null || passing.id == null || songs.current == passing.id -> 0
        AppMotion.reduce || !live.unwatched() || holding || moving?.isActive == true || landing != null || songs.current == askedId -> 0
        incoming == null -> 0
        songs.previous == passing.id && before.image != null -> 1
        songs.next == passing.id && after.image != null -> -1
        else -> 0
    }
    /** Where a record sliding in by itself is, in records: 1 a whole record to the right, 0 in place. */
    val natural = remember(songs.current) { Animatable(go.toFloat()) }
    val naturalUrl = remember(songs.current) { currentUrl.takeIf { go != 0 } }
    val naturalPicture = remember(songs.current) { incoming.takeIf { go != 0 } }
    /** Which side the record left goes out to: the `go` this song's slide started with. */
    val naturalGo = remember(songs.current) { go }
    androidx.compose.runtime.SideEffect {
        if (passing.id != songs.current) { passing.id = songs.current; askedId = null }
    }
    // The record that came in is drawn from its own picture until the sleeve underneath has finished
    // changing to it (its dissolve runs out of sight meanwhile), then the sleeve takes over in the same
    // place with the same picture.
    val naturalHere by remember(natural, naturalUrl) {
        androidx.compose.runtime.derivedStateOf { naturalUrl != null && (natural.value != 0f || art.shownUrl != naturalUrl) }
    }
    val naturalNow by androidx.compose.runtime.rememberUpdatedState(natural)
    val nextIdNow by androidx.compose.runtime.rememberUpdatedState(songs.next)
    val previousIdNow by androidx.compose.runtime.rememberUpdatedState(songs.previous)
    var naturalJob by remember { mutableStateOf<Job?>(null) }
    LaunchedEffect(natural) {
        if (natural.value == 0f) return@LaunchedEffect
        // The same lift, slide and settle as a press on the transport (see the buttons' `run` below).
        val job = launch {
            launch { lift.animateTo(1f, spring(dampingRatio = 1f, stiffness = 1200f, visibilityThreshold = 0.001f)) }
            settleByFrames(natural, BUTTON_STIFFNESS)
            lift.animateTo(0f, spring(dampingRatio = 1f, stiffness = 600f, visibilityThreshold = 0.001f))
        }
        naturalJob = job
        try { job.join() } finally { if (naturalJob === job) naturalJob = null }
    }

    // The loop plays only on a record at rest: none held, lifted, sliding (a skip or a song changing by itself) or waiting to land.
    if (motion != null) LaunchedEffect(motion) {
        androidx.compose.runtime.snapshotFlow { !holding && offset == 0f && lift.value == 0f && landing == null && !naturalHere }
            .collect { motion.resting = it }
    }
    // The plate a record waits on: the same placeholder as the sleeve's, the theme's own surface, not
    // the page's, which is the colour of the song being left.
    val plate = Modifier.drawBehind { drawRect(art.plate) }
    val shapes = remember { CornerShapes() }
    androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxSize()) {
    val widthPx = constraints.maxWidth.toFloat()
    // Each record is the cover's square, as tall as the sleeve - or, on a sleeve wider than it is tall (a phone
    // on its side), as wide, so the picture fills it and is cropped above and below instead of at the sides.
    val heightPx = maxOf(constraints.maxHeight, constraints.maxWidth).toFloat()
    val sideDp = with(density) { heightPx.toDp() }
    val down = spring<Float>(dampingRatio = 1f, stiffness = 300f, visibilityThreshold = 0.001f)
    // The page's colours follow the record across (see PageShift). Once a record has arrived the song
    // takes a frame or two to catch up, and the offset is back at nought by then, so the colours are
    // held at the arriving record until the player has it - otherwise the page fell back to the old
    // song's colour for those frames and then changed again.
    val travel = heightPx * liftedScale(if (AppMotion.reduce) 0f else 1f, widthPx, heightPx) + gap
    val travelNow by androidx.compose.runtime.rememberUpdatedState(travel)
    fun sync(at: Float) {
        val waiting = committed?.asked
        val showing = currentUrlNow
        val taken = shift.adopted
        // Held from the moment a record is sent until the page is drawing its colours, and taken
        // from the record's own position the rest of the time.
        // Let go of the record a swipe sent the moment the player is on it and the page is wearing
        // its colours. Kept, it made every later change look like that record arriving again: a song
        // that ends by itself moves the player off what was committed, which read as a record still
        // on its way in, and the page went back to its colours and stayed there.
        if (committedTint != null && waiting == showing && taken == committedTint) {
            committed = null
            committedTint = null
        }
        if (committedTint != null && (waiting != showing || taken != committedTint)) {
            shift.towards = committedTint
            shift.amount = 1f
            shift.arrived = committedTint
        } else {
            shift.arrived = null
            shift.towards = if (at < 0f) nextTintNow else if (at > 0f) previousTintNow else null
            shift.amount = (kotlin.math.abs(at) / travelNow).coerceIn(0f, 1f)
        }
    }
    offsetBox.onSet = FloatSink { sync(it) }
    LaunchedEffect(shift, travel) {
        // The rest of what the page's colours depend on changes once a song, not once a frame.
        androidx.compose.runtime.snapshotFlow { Triple(committed, currentUrlNow, shift.adopted) }.collect { sync(offset) }
    }
    androidx.compose.runtime.DisposableEffect(shift) {
        onDispose { shift.towards = null; shift.amount = 0f; shift.arrived = null }
    }

    /**
     * A record still sliding in by itself is taken over where it is, by a finger or a press: its place
     * goes into [offset], so what moves it next starts from where it can be seen.
     */
    suspend fun takeOver() {
        naturalJob?.cancelAndJoin()
        val n = naturalNow.value
        if (n == 0f) return
        naturalNow.snapTo(0f)
        offset += n * (heightPx * liftedScale(lift.value, widthPx, heightPx) + gap)
    }

    /**
     * The record goes [go] (-1 for the next one, 1 for the one before), the song changes as it arrives,
     * and the new record settles into the sleeve. Cancelled half way - a second button press, a new
     * gesture - it still changes the song, so nothing asked for is quietly dropped.
     */
    suspend fun land(go: Int, velocity: Float, stiffness: Float, liftDown: Float = 240f) {
        val turn = gesture
        val press = presses
        // One change at a time. The song a record has just landed on is only the song the player is
        // playing a frame or two later, and until it is, the record waiting off the edge is still the
        // one that is showing: starting now would slide in a copy of the cover already in the middle,
        // which is the press that seems to change the cover first and then animate from it to itself.
        //
        // Until the player has answered that change: then either it is on the song, or it went elsewhere.
        val waitingFor = committed
        val stale = waitingFor != null && currentUrlNow != waitingFor.asked && run {
            androidx.compose.runtime.snapshotFlow { currentUrlNow == waitingFor.asked || waitingFor.answeredBy(answeredNow) }.first { it }
            currentUrlNow != waitingFor.asked
        }
        val painter = if (go < 0) afterNow else beforeNow
        val url = if (go < 0) nextUrlNow else previousUrlNow
        // The player never caught up with the last change, so the record waiting off the edge is the one
        // already in the middle and there is nothing to slide. Change the song plainly rather than send
        // the same record across the screen - and put the record back down, since it was picked up for a
        // move that is not going to happen. Leaving it up here is what left the cover sitting at its
        // small size after a button press.
        //
        // Only that, though - not "the next record has the same picture as this one". Every song of an
        // album has the album's cover, so that test was true for every swipe within an album, and the
        // record was left wherever the finger dropped it: half off the screen, with the empty plate of
        // the record after it showing beside it. Two records with the same picture still slide.
        if (stale) {
            committed = null
            askedId = if (go < 0) nextIdNow else previousIdNow
            if (go < 0) onNextNow() else onPreviousNow()
            lift.animateTo(0f, spring(dampingRatio = 1f, stiffness = liftDown, visibilityThreshold = 0.001f))
            return
        }
        // Where the neighbour sits once the record is lifted, which is where it will be when it arrives.
        // A record is the whole square, as tall as the sleeve.
        //
        // The lift it is going to have, not the one it has: a button press starts the lift in a
        // coroutine of its own and comes straight here, so the lift had not begun yet and the record
        // was sent a full unlifted span - the gap between two records that have not shrunk. It shrank
        // on the way, and arrived that much too far over, which is a record ending up with its edge in
        // the middle of the screen instead of its middle. A swipe was right only because the lift had
        // already started under the finger.
        val span = heightPx * liftedScale(if (AppMotion.reduce) 0f else 1f, widthPx, heightPx) + gap

        /**
         * The record has arrived, wherever it got to: the song changes, and the picture that came in is
         * held over the sleeve until the sleeve has it too. [rest] is where the record is left - the
         * middle when nothing else has hold of it, and the arriving record's own place when a finger
         * has, so the drag carries on from the record it can see instead of jumping.
         */
        fun arrive(rest: Float) {
            // Only hold the picture over if it is really there, whole: as a bare plate it is a grey square,
            // and a picture still fading in over its plate would come up to full strength in one frame.
            val picture = painter.painter
            val level = if (picture == null) 0f else (if (go < 0) afterFadeNow else beforeFadeNow).value
            val whole = picture != null && level >= 1f
            // The skip first: what is drawn for it waits for its answer.
            askedId = if (go < 0) nextIdNow else previousIdNow
            val ticket = if (go < 0) onNextNow() else onPreviousNow()
            landed = picture.takeIf { whole }
            landing = url?.takeIf { whole }?.let { Pending(it, ticket) }
            // Otherwise the record that came in is a plate, or a picture part way in, and the sleeve going
            // back under it has to be the same: not the picture of the song just left, which has slid off
            // the other side. That was the same cover twice in a row - out one side, back in the middle
            // for the length of the load. The sleeve goes to the plate at once and fades this song's
            // picture in from where the record had it when it comes (SleeveArt.clearFor).
            if (!whole && url != art.shownUrl) art.clearFor(Pending(url, ticket), level)
            // What the player has been asked for, whether or not there was a picture to hold over. The
            // next change waits for this, not for the picture, so a cover that failed to load does not let
            // the one after it start against a queue that has not moved yet.
            committed = Pending(url, ticket)
            committedTint = if (go < 0) nextTintNow else previousTintNow
            // Unless the sleeve already shows this picture (the next song of the same album): then no
            // picture is coming, and a snap left waiting here would cut the fade of the next real change.
            art.snapNext = whole && url != art.shownUrl
            offset = rest
        }

        var changed = false
        try {
            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
            // A tenth of a pixel is not worth animating to: the default threshold kept the spring
            // running long after the record had arrived, which is what made a button press take half a
            // second to do a quarter of a second's work.
            val settle = spring(dampingRatio = 1f, stiffness = stiffness, visibilityThreshold = 1f)
            if (AppMotion.reduce) offset = go * span
            else androidx.compose.animation.core.animate(offset, go * span, velocity, settle) { v, vel -> offset = v; speed = vel }
            speed = 0f
            changed = true
            // Same frame: the incoming record takes the middle, the sleeve goes back under it.
            arrive(0f)
            // A new press or drag cancels the put-down with this move and lifts from the current size.
            lift.animateTo(0f, spring(dampingRatio = 1f, stiffness = liftDown, visibilityThreshold = 0.001f))
        } finally {
            if (!changed) {
                val caught = gesture != turn
                when {
                    // Another press on the buttons. The change happens now, however far the record has
                    // got, and the record that was coming in keeps the place it is in: the press that
                    // cancelled this one slides on from there, so a run of presses is one continuous
                    // scroll of records rather than a queue of full slides (see the transport below).
                    presses != press -> arrive(offset - go * span)
                    // Cancelled by something that is not a finger - the screen going away. Honour it.
                    !caught -> arrive(0f)
                    // A finger caught the record after it had all but gone: the change has happened as
                    // far as the eye is concerned, so it counts, and the record that was coming in keeps
                    // the place it is already in - a span along - so the drag carries straight on from
                    // the cover it can see. Putting the offset back to nought instead dropped the old
                    // cover into the middle for a frame, which is the jump with no slide.
                    kotlin.math.abs(offset) > span / 2f -> arrive(offset - go * span)
                    // Caught early, before the record had really left: the song does not change at all,
                    // and the record stays under the finger where it was. Committing it here would have
                    // left the finger dragging a record that is no longer the one playing.
                    else -> Unit
                }
            }
        }
    }

    // The transport's own skips make the same move a thumb does - the record lifts off the page, goes
    // out one side and the next one settles into the sleeve - only quicker, since there is no finger to
    // follow. A previous press that only rewinds the song never gets here: there is no other record to
    // show. See the buttons in PlayerScreen.
    //
    // One slide in flight, never a queue. A press while a record is still on its way commits that
    // change at once (the song moves on now, see land's cancel path) and the record that was coming
    // in carries straight on from wherever it is to become the one going out - so five quick presses
    // are five songs and one continuous scroll of records, and the motion stops within a slide of the
    // last press. Queued, each waiting for the slide before it, the records would go on scrolling for a
    // second after the thumb had stopped, which reads as the player lagging.
    // The interrupting slide starts with the speed the record already had, so nothing jolts.
    LaunchedEffect(moving, holding) {
        // Whatever happened - a move that turned out to have nothing to move to, a landing cancelled
        // by a finger that then went nowhere - a record with nobody holding it and nothing to do
        // belongs centered and flat in its sleeve. Run as `moving` so any new drag or press cancels it.
        if (!awaitCurrentSleeveMove(moving) { moving }) return@LaunchedEffect
        if (!holding && (offset != 0f || lift.value != 0f)) {
            moving = scope.launch {
                if (!live.value || AppMotion.reduce) {
                    offset = 0f
                    if (lift.value != 0f) lift.snapTo(0f)
                } else {
                    if (offset != 0f) launch {
                        androidx.compose.animation.core.animate(offset, 0f, 0f, spring(dampingRatio = 1f, stiffness = 520f, visibilityThreshold = 1f)) { value, _ -> offset = value }
                    }
                    if (lift.value != 0f) launch { lift.animateTo(0f, down) }
                }
            }
        }
    }
    LaunchedEffect(live) {
        androidx.compose.runtime.snapshotFlow { live.value }.collect { shown ->
            if (shown) return@collect
            naturalJob?.cancelAndJoin()
            if (naturalNow.value != 0f) naturalNow.snapTo(0f)
            if (!holding && moving?.isActive != true) {
                offset = 0f
                if (lift.value != 0f) lift.snapTo(0f)
            }
        }
    }
    androidx.compose.runtime.DisposableEffect(slide) {
        val run: (Int) -> Boolean = { go ->
            if ((go < 0 && hasAfter) || (go > 0 && hasBefore)) {
                val running = moving?.takeIf { it.isActive }
                presses++
                moving = scope.launch {
                    running?.cancelAndJoin()
                    takeOver()
                    // No bounce in the lift, and quicker than the slide. A record that is still being
                    // picked up is still shrinking, and the gap the next one waits in shrinks with it;
                    // a lift that sprang past its mark pulled the arriving record past the middle and
                    // back, which is the overshoot you see when a button sends it across.
                    if (!AppMotion.reduce) launch { lift.animateTo(1f, spring(dampingRatio = 1f, stiffness = 1200f, visibilityThreshold = 0.001f)) }
                    // A press on top of a slide has further to go (the record it moves is part way in)
                    // and a thumb that is in a hurry: half again as stiff.
                    land(go, speed, if (running != null) BUTTON_STIFFNESS * 1.5f else BUTTON_STIFFNESS, liftDown = 600f)
                }
                true
            } else false
        }
        slide.run = run
        onDispose { if (slide.run === run) slide.run = null }
    }
    Box(
        Modifier.fillMaxSize().pointerInput(across) {
            // On its side the cover takes no drag: a sideways one puts the player away (dragsSheet).
            if (across) return@pointerInput
            val tracker = androidx.compose.ui.input.pointer.util.VelocityTracker()
            var x = 0f
            val release: (Float) -> Unit = { v ->
                holding = false
                val o = offset
                val w = size.width.toFloat()
                // Past a third of the way or flicked (swipeTurn, shared with the bar).
                val go = swipeTurn(o, v, w, hasBefore, hasAfter, bar = false)
                val running = moving
                moving = scope.launch {
                    running?.cancelAndJoin()
                    takeOver()
                    if (go == 0) {
                        launch { lift.animateTo(0f, down) }
                        androidx.compose.animation.core.animate(offset, 0f, v, spring(dampingRatio = 1f, stiffness = 520f, visibilityThreshold = 1f)) { value, _ -> offset = value }
                    } else land(go, v, 520f)
                }
            }
            // Sideways only, and plainly so: the sleeve sits inside the sheet that is pulled down to
            // put the player away, and a dismissal with any slant at all must not change the song.
            sidewaysDrag(
                slop = 1.5f, ratio = 1.8f,
                onDragStart = {
                    tracker.resetTracking(); x = 0f
                    holding = true
                    // A finger beats the buttons: a record still on its way is cancelled - it changes
                    // the song on its way out if it had all but arrived (see land).
                    gesture++
                    moving?.cancel()
                    scope.launch { takeOver() }
                    if (!AppMotion.reduce) scope.launch { lift.animateTo(1f, spring(dampingRatio = 1f, stiffness = 420f, visibilityThreshold = 0.001f)) }
                },
                onDragEnd = { release(tracker.calculateVelocity().x) },
                onDragCancel = { release(0f) },
            ) { change, d ->
                x += d
                tracker.addPosition(change.uptimeMillis, Offset(x, 0f))
                val w = size.width.toFloat()
                val next = offset + d
                // Towards a record that is not there it gives a little and no more.
                val allowed = (next > 0f && hasBefore) || (next < 0f && hasAfter)
                offset = if (allowed) next.coerceIn(-w, w) else (offset + d * GIVE).coerceIn(-w * GIVE_LIMIT, w * GIVE_LIMIT)
            }
        },
    ) {
        // One record, lifted by [lift] and moved by [dx]; [fade] is its brightness against the page. All
        // of it read in the draw phase: a drag moves layers and recomposes nothing.
        // Each record is the cover's whole square, as tall as the sleeve and so wider than the screen: at
        // rest the screen's edges crop it to exactly the sleeve, and lifted it shrinks until all of it is
        // on screen - the sides the sleeve hides come into view as the record is picked up.
        fun Modifier.record(dx: RecordDx, fade: RecordFade) = align(Alignment.Center).requiredSize(sideDp).graphicsLayer {
            val l = lift.value
            val s = liftedScale(l, widthPx, size.height)
            scaleX = s; scaleY = s
            val span = size.width * s + gap
            val o = offset + natural.value * span
            translationX = dx.at(o, span)
            alpha = fade.at(o, (kotlin.math.abs(o) / span).coerceIn(0f, 1f))
            if (l > 0f) {
                shape = shapes.of(radius * l / s)
                clip = true
                // No shadow. A shadow is drawn from the layer's outline, which is the whole record -
                // including the last rows, which are rubbed out so that the record can dissolve into
                // its own blur. So the shadow showed straight through that transparency: a dark band
                // sitting at the record's bottom, travelling with it while it was lifted and gone the
                // moment it settled, which is the line that runs ahead of a cover as it grows and is
                // nowhere to be found once it has. A record that is picked up is already smaller and
                // rounded; it does not need one.
            }
        }
        // Each neighbour waits just off its edge and is drawn only while it is being pulled in, coming up
        // from a little dimmer as it arrives. One whose picture has not arrived is still a record - the
        // same square, the same corners - with the sheen the rest of the app uses while it waits, rather
        // than a flat grey card: the covers are fetched ahead (PlayerViewModel) but a cold queue, or a
        // slow server, can still be reached before they land.
        // Until the picture has faded all the way in over it, so the sheen goes away under a whole picture.
        val afterHere by remember(afterFade) { androidx.compose.runtime.derivedStateOf { afterFade.value >= 1f } }
        val beforeHere by remember(beforeFade) { androidx.compose.runtime.derivedStateOf { beforeFade.value >= 1f } }
        // A neighbour only shows while a finger pulls it in; waiting for its picture it shimmers then and
        // only then. With nothing either side, or a picture that never comes, a sheen on the unseen
        // record ran for ever - and redrew the whole app every frame, on every screen, the player being
        // composed underneath them all.
        val afterShown by remember { androidx.compose.runtime.derivedStateOf { offsetBox.state.floatValue < 0f } }
        val beforeShown by remember { androidx.compose.runtime.derivedStateOf { offsetBox.state.floatValue > 0f } }

        /** The records themselves. */
        @Composable
        fun androidx.compose.foundation.layout.BoxScope.records(blurred: Boolean) {
            // Not while a record that has landed is held over it: the two sit in the same place, and
            // the one on top is the whole record.
            if (landing == null && !naturalHere) Box(Modifier.fillMaxSize().record({ o, _ -> o }, { _, f -> 1f - 0.35f * f })) {
                SleeveImage(art, Modifier.fillMaxSize())
            }
            if (landing == null && naturalHere) Box(Modifier.fillMaxSize().record({ o, _ -> o }, { _, f -> 1f - 0.35f * f }).then(plate)) {
                naturalPicture?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize(), contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
            }
            // The sheen under the picture, which fades in over it when it comes (rememberPictureFade).
            Box(Modifier.fillMaxSize().record({ o, span -> o + span }, { o, f -> if (o < 0f) 0.55f + 0.45f * f else 0f }).then(plate)) {
                PlateSheen(art, !afterHere && afterShown)
                after.painter?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize().graphicsLayer { alpha = afterFade.value }, contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
            }
            Box(Modifier.fillMaxSize().record({ o, span -> o - span }, { o, f -> if (o > 0f) 0.55f + 0.45f * f else 0f }).then(plate)) {
                PlateSheen(art, !beforeHere && beforeShown)
                before.painter?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize().graphicsLayer { alpha = beforeFade.value }, contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
            }
            // The loop, in the same square as the still one and cropped by the same edges, so the
            // fade between them shows no shift; it moves with the record, too. The sharp copy only: a
            // surface is drawn once, so the blurred band at the sleeve's foot stays the still cover's, which
            // is also what the page's wash is made of. When the song changes by itself it goes out with the
            // record it was playing on, fading as it goes (that record is the neighbour by then) rather than
            // vanishing on the slide's first frame and leaving the still cover in its place.
            // Composed here, after the records, whatever happens to them, so its surface is never made
            // again in the middle of a move.
            // Only over its own song's record: once a slide has brought another record to the middle (the
            // player asked for that song and not there yet, or there), the loop's still is not this record's.
            val loopRecord = motion != null && (naturalHere || motion.shownSong == songs.current && (askedId == null || askedId == songs.current))
            if (!blurred && motion != null && motion.present && landing == null && loopRecord) Box(
                Modifier.fillMaxSize().record(
                    { o, span -> if (naturalHere) o - naturalGo * span else o },
                    { o, f ->
                        when {
                            !naturalHere -> 1f - 0.35f * f
                            naturalGo > 0 -> if (o > 0f) 0.55f + 0.45f * f else 0f
                            else -> if (o < 0f) 0.55f + 0.45f * f else 0f
                        }
                    },
                ),
            ) { MotionCover(motion) }
            // It is the record that is showing, so it moves with the record: held still in the middle it
            // covered the next change from on top, which is the "cover stuck over the animation".
            if (landing != null) Box(Modifier.fillMaxSize().record({ o, _ -> o }, { _, f -> 1f - 0.35f * f }).then(plate)) {
                landed?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize(), contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
            }
        }

        // All the records in one layer, and the sleeve's soft bottom made of that layer once (SoftSleeve):
        // the band is the sleeve's, and a record lifted, sliding or growing back is whole above it and soft
        // inside it.
        //
        // The blurred half of that bottom goes as the record is picked up and comes back as it settles, on
        // the lift's own spring. A record in the hand is a card, and a card has no blur at its foot: at full
        // strength the blurred copy, which starts well above the band, smeared the lower part of the lifted
        // record and hazed round its rounded corners - a blur that came and went as the record shrank and
        // grew under it. Now the zoom out takes the blur with it and the zoom in brings it back, one move.
        SoftSleeve(Modifier.fillMaxSize(), blur = FloatReader { smooth(1f - lift.value, 0f, 1f) }) { blurred -> records(blurred) }
    }
}
}

/**
 * The soft band's blur, and on a white, cream or black page the page's tint over it: the band's
 * luminance scaled per channel by the page's colour relative to its brightest channel (grey for white,
 * the same shading warmed for cream). The last two tints' effects are kept, as a cross-fade asks for both
 * every frame; a page cross-fading between a tinted page and a coloured one mixes the two matrices rather
 * than switching in one frame.
 */
@androidx.annotation.RequiresApi(31)
private class BandEffect(blurPx: Float) {
    private val blur = android.graphics.RenderEffect.createBlurEffect(blurPx, blurPx, android.graphics.Shader.TileMode.CLAMP)
    private val plain = blur.asComposeRenderEffect()
    private var lastKey = -1L
    private var last = plain
    private var priorKey = -1L
    private var prior = plain

    fun of(look: Look): androidx.compose.ui.graphics.RenderEffect {
        val s = Float.fromBits(look.argb(CoverLook.BAND_TINT))
        if (s <= 0f) return plain
        val kr = Float.fromBits(look.argb(CoverLook.BAND_KR))
        val kg = Float.fromBits(look.argb(CoverLook.BAND_KG))
        val kb = Float.fromBits(look.argb(CoverLook.BAND_KB))
        // Kept by the tint to a 1/256th, which is finer than the blurred band can show.
        fun q(x: Float) = (x * 256f).toLong().coerceIn(0, 1023)
        val key = (q(s) shl 30) or (q(kr) shl 20) or (q(kg) shl 10) or q(kb)
        if (key == lastKey) return last
        val effect = if (key == priorKey) prior else {
            // The matrix is nori-look's (`sleeve::band_matrix`).
            val m = android.graphics.ColorMatrix(dev.nori.music.ffi.look.bandMatrix(s, kr, kg, kb).toFloatArray())
            android.graphics.RenderEffect.createColorFilterEffect(android.graphics.ColorMatrixColorFilter(m), blur).asComposeRenderEffect()
        }
        priorKey = lastKey; prior = last
        lastKey = key; last = effect
        return effect
    }
}

/** Takes a Float where it is written, without boxing it. */
internal fun interface FloatSink { fun put(v: Float) }

/** The sleeve's offset: a float state that also tells [onSet] each time it is written. */
@Stable
internal class OffsetBox {
    val state = androidx.compose.runtime.mutableFloatStateOf(0f)
    var onSet: FloatSink? = null
    @Suppress("NOTHING_TO_INLINE")
    inline operator fun getValue(thisRef: Any?, property: kotlin.reflect.KProperty<*>): Float = state.floatValue
    @Suppress("NOTHING_TO_INLINE")
    inline operator fun setValue(thisRef: Any?, property: kotlin.reflect.KProperty<*>, value: Float) {
        state.floatValue = value
        onSet?.put(value)
    }
}

/** A record's sideways place for an offset and a span, and its brightness at an offset for how far across it is. */
private fun interface RecordDx { fun at(offset: Float, span: Float): Float }
private fun interface RecordFade { fun at(offset: Float, across: Float): Float }

/** The songs on the page and either side of it, by id: the sleeve tells a song that changed by itself from its own skips by them. */
@androidx.compose.runtime.Immutable
internal data class Songs(val current: String?, val previous: String?, val next: String?)

/** The song the sleeve was last composed with; written after each composition, read by the next. */
private class Passing { var id: String? = null }

/**
 * How far the page's colour has travelled towards the record coming in, and which record that is.
 * Written by the sleeve as it moves and read in the draw phase, so the page's colours cross over with
 * the record rather than waiting for it to land: the song itself only changes when the record arrives,
 * and until this existed so did its colour, a whole slide late.
 */
@Stable
internal class PageShift {
    /** The cover coming in, or null when nothing is on its way. */
    var towards by mutableStateOf<String?>(null)
    /** 0 at the record showing, 1 at the one arriving. */
    var amount by mutableFloatStateOf(0f)

    /**
     * The cover of a record that has arrived and is waiting for the song to catch up, or null. The page
     * takes its colours on as soon as this says so, rather than waiting for the song: while it waited,
     * anything that let go of [towards] first - a second swipe, a queue that moved underneath - dropped
     * the page back to the record before for the frames in between, which is the old colour flashing up
     * as the animation ended.
     */
    var arrived by mutableStateOf<String?>(null)

    /**
     * The cover whose colours the page itself is now drawing. The sleeve holds a landed record's
     * colours up until this says the page has them: the song changes a frame or two before its colours
     * are looked up, and letting go in between dropped the page back to the last song for those frames.
     */
    var adopted by mutableStateOf<String?>(null)
}

/**
 * The transport's way of asking the sleeve to change record the way a swipe does. It answers false
 * when there is no record that way, or when there is no sleeve on screen at all (the queue or the
 * lyrics are showing), and the caller just changes the song.
 */
@Stable
internal class SleeveSlide {
    internal var run: ((Int) -> Boolean)? = null

    /** [go] is -1 for the next record, 1 for the one before. */
    fun ask(go: Int): Boolean = run?.invoke(go) ?: false
}

/** A canceled move can wake its cleanup before composition sees the move that took over. */
internal suspend fun awaitCurrentSleeveMove(move: Job?, current: () -> Job?): Boolean {
    move?.join()
    return move === current()
}

/**
 * Brings [a] to rest at 0 as a critically damped spring of [stiffness] would, a frame at a time, with no
 * frame counted as longer than [MAX_STEP_S]. A song that changes by itself starts its slide on the
 * frames that compose the whole new song, and the first of those can take a tenth of a second or more:
 * a spring timed by the clock had done most of its travel by the next frame, and the record jumped most
 * of the way in. Counted like this, a slow frame slows the slide down instead of skipping it.
 */
internal suspend fun settleByFrames(a: Animatable<Float, androidx.compose.animation.core.AnimationVector1D>, stiffness: Float) {
    val from = a.value
    val w = kotlin.math.sqrt(stiffness)
    var t = 0f
    var last = androidx.compose.runtime.withFrameNanos { it }
    while (true) {
        val now = androidx.compose.runtime.withFrameNanos { it }
        t += ((now - last) / 1e9f).coerceAtMost(MAX_STEP_S)
        last = now
        val x = from * (1f + w * t) * kotlin.math.exp(-w * t)
        if (kotlin.math.abs(x) < 0.001f) break
        a.snapTo(x)
    }
    a.snapTo(0f)
}

/** The longest a frame counts for in [settleByFrames]: two frames at sixty a second. */
private const val MAX_STEP_S = 0.033f

/** A record sent across by a button rather than a thumb: the same move, a little quicker. */
private const val BUTTON_STIFFNESS = 950f

/** How much of the screen's width a record held by a finger takes: it lifts off the page, smaller. */
private const val LIFTED_WIDTH = 0.86f

/** A slow drag changes the record past this share of the width; the same share arms a row's swipe. */
internal const val TURN = 0.3f
/** A release faster than this, in pixels a second, changes the record whatever the distance: on the player's sleeve... */
private const val FLICK_PX_S = 1_000f
/** ...and on the now playing bar, a small strip under the thumb, where a flick is shorter and slower. */
private const val BAR_FLICK_PX_S = 900f
/** Towards a record that is not there a drag gives this much of the finger's travel, and no more than [GIVE_LIMIT] of the width. */
internal const val GIVE = 0.2f
internal const val GIVE_LIMIT = 0.06f

/**
 * Where a sideways drag on a row of records goes when the finger lifts at [offset] pixels (negative:
 * towards the next) with [velocity] pixels a second, on a row [width] wide: -1 to the next record, 1 to
 * the one before, 0 back where it was. Past [TURN] of the width, or flicked; never towards a record that
 * is not there. [bar] is the now playing bar, which takes a slower flick than the sleeve. How a touch
 * feels is the platform's own, and this is a few comparisons Compose makes on the release itself.
 */
internal fun swipeTurn(offset: Float, velocity: Float, width: Float, hasBefore: Boolean, hasAfter: Boolean, bar: Boolean): Int {
    val flick = if (bar) BAR_FLICK_PX_S else FLICK_PX_S
    return if (offset < 0f && hasAfter && (velocity < -flick || offset < -width * TURN)) -1
    else if (offset > 0f && hasBefore && (velocity > flick || offset > width * TURN)) 1
    else 0
}

/** The scale of a record [side] tall at lift [l], on a sleeve [width] wide: 1 at rest, the whole square at 86 % of the width held. */
private fun liftedScale(l: Float, width: Float, side: Float): Float {
    val held = if (side > 0f) (LIFTED_WIDTH * width / side).coerceAtMost(1f) else 1f
    // Never past either end. A spring settling back to nought dips below it for a few frames, which
    // would make the record a shade bigger than the sleeve - enough for the page's wash, which is drawn
    // to the sleeve's own size, to stop short of the bottom edge and leave a line there.
    return 1f - (1f - held) * l.coerceIn(0f, 1f)
}


@Composable
private fun rememberSleeveArt(url: String?, standInUrl: String?, answered: Long, live: State<Boolean>): SleeveArt {
    val art = remember { SleeveArt() }
    // Taken from the composition, as [url] is: an answer is never read ahead of the song it answers with.
    val answeredNow by androidx.compose.runtime.rememberUpdatedState(answered)
    val cover = rememberCover(url, CoverSize.FULL, standIns = listOf(standInUrl))
    art.cover = cover
    val picture = cover.painter
    // While hidden or on the first composition after returning from background, switch during composition
    // so the first rendered frame already has the current song's cover (or its stand-in) and never
    // flashes the old song's cover and animates it away.
    if (!live.unwatched() && art.clearedFor == null) {
        if (picture != null && (picture !== art.current || art.shownUrl != url)) {
            art.current = picture
            art.previous = null
            art.shownUrl = url
            art.settledUrl = url
            art.loading = false
            art.snapped = true
            art.snapNext = false
            art.fadeFrom = -1f
        } else if (picture == null && art.shownUrl != url) {
            art.current = null
            art.previous = null
            art.shownUrl = null
            art.settledUrl = null
            art.loading = cover.state == CoverImage.LOADING
            art.snapped = false
            art.snapNext = false
            art.fadeFrom = -1f
        }
    }
    // Run again when a record slides in for another song without its picture (see clearFor), and not when
    // the song it slid in for arrives and takes that over: this song's own fade is not to be cut short.
    val elsewhere = art.clearedFor?.takeIf { it.asked != url }
    LaunchedEffect(cover, cover.state, picture, elsewhere) {
        val now = android.os.SystemClock.uptimeMillis()
        val cleared = art.clearedFor
        if (cleared != null && cleared.asked != url) {
            // A record slid in for a song the player has not moved to yet: the plate stays for it. Should
            // the player answer the skip with another song, the picture of the song it is on comes back,
            // faded in.
            androidx.compose.runtime.snapshotFlow { cleared.answeredBy(answeredNow) }.first { it }
            art.fadeFrom = 0f
            art.clearedFor = null
            return@LaunchedEffect
        }
        // The song it slid in for is here: taken once, so a later change of song is not held up by it.
        if (cleared != null) art.clearedFor = null
        art.turn.song(url, now, ready = picture != null, cleared = cleared != null)
        when {
            picture != null -> if (picture !== art.current) {
                // Only this song's picture: one for a song skipped past never gets here (each cover is
                // its own request, let go of with its song), and the turn says so as well.
                if (!art.turn.arrived(url)) return@LaunchedEffect
                art.loading = false
                val swiped = art.snapNext.also { art.snapNext = false }
                val from = art.fadeFrom.also { art.fadeFrom = -1f }
                val upgraded = art.shownUrl == url
                val instant = !live.value || swiped || upgraded || from < 0f && art.current == null && art.previous == null && cover.fromMemory
                // The picture on screen stays underneath at full strength while the new one covers it; one
                // already fading out to the plate carries on from where it is.
                art.current?.let { art.previous = it; art.previousAlpha.snapTo(1f) }
                art.current = picture
                if (instant || AppMotion.reduce) {
                    art.snapped = true
                    art.fade.snapTo(1f)
                } else {
                    // A record that slid in with the picture part way in hands the sleeve that much of it.
                    val start = from.coerceAtLeast(0f)
                    art.fade.snapTo(start)
                    art.snapped = false
                    val ms = if (art.previous == null) PICTURE_IN_MS else PICTURE_OVER_MS
                    art.fade.animateTo(1f, androidx.compose.animation.core.tween((ms * (1f - start)).toInt().coerceAtLeast(1)))
                }
                art.previous = null
                // Last, once the picture is really the one on screen. Said before the swap - and there
                // is a suspension between the two - this let the record held over the sleeve be taken
                // away while the sleeve underneath was still showing the cover before it, which is the
                // frame of the previous cover that appeared as the record grew back.
                art.shownUrl = url
                art.settledUrl = url
            } else if (art.shownUrl != url) {
                // This picture's fade was cut short (the effect ran again for the same song: a record slid
                // in for another one and was not taken up, the cover's state moved): it finishes from where
                // it got to. Left there, the picture stayed faint over the plate for the rest of the song.
                art.loading = false
                if (!live.value || AppMotion.reduce) {
                    art.snapped = true
                    art.fade.snapTo(1f)
                } else {
                    art.snapped = false
                    art.fade.animateTo(1f, androidx.compose.animation.core.tween(((1f - art.fade.value) * PICTURE_IN_MS).toInt().coerceAtLeast(1)))
                }
                art.previous = null
                art.shownUrl = url
                art.settledUrl = url
            } else if (art.fade.value < 1f) {
                art.fade.snapTo(1f)
                art.snapped = false
            }
            cover.state == CoverImage.LOADING -> {
                if (art.current == null) art.loading = true
                else {
                    // The grace, counted from the change of song rather than from this run of the effect.
                    delay(art.turn.holdLeft(now))
                    art.loading = true
                    art.letGo()
                }
            }
            // Nothing to show for this song: back to the plate rather than keep the last cover.
            else -> { art.loading = false; art.settledUrl = url; art.letGo() }
        }
    }
    return art
}

/** The sleeve's picture over its placeholder; [plate] false leaves the placeholder to the caller. */
@Composable
private fun SleeveImage(art: SleeveArt, modifier: Modifier, plate: Boolean = true) {
    // The sheen outlives the load by the picture's fade and is drawn under it, so it goes away behind a
    // picture that already covers it instead of vanishing from on top of one that has only begun to come.
    var sheen by remember { mutableStateOf(art.loading) }
    LaunchedEffect(art.loading) { if (!art.loading) delay(PICTURE_IN_MS.toLong()); sheen = art.loading }
    Box(if (plate) modifier.drawBehind { drawRect(art.plate) } else modifier) {
        PlateSheen(art, sheen)
        art.previous?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize().graphicsLayer { alpha = art.previousAlpha.value }, contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
        art.current?.let { androidx.compose.foundation.Image(it, null, Modifier.fillMaxSize().graphicsLayer { alpha = if (art.snapped) 1f else art.fade.value }, contentScale = androidx.compose.ui.layout.ContentScale.Crop) }
    }
}

/** The loading sheen over a placeholder, in the theme's own ink rather than the song's. */
@Composable
private fun androidx.compose.foundation.layout.BoxScope.PlateSheen(art: SleeveArt, active: Boolean) {
    if (!active) return
    androidx.compose.runtime.CompositionLocalProvider(LocalLook provides art.neutral) {
        Box(Modifier.matchParentSize().loadingSheen(true))
    }
}

/**
 * How far a neighbour record's picture has faded in over its plate: whole at once for one that was in
 * memory when the record was made, over [PICTURE_IN_MS] for one that came while it waited - a record
 * being pulled in never swaps its plate for its picture in one frame.
 */
@Composable
private fun rememberPictureFade(cover: CoverImage): Animatable<Float, androidx.compose.animation.core.AnimationVector1D> {
    val a = remember(cover) { Animatable(if (cover.image != null) 1f else 0f) }
    val here = cover.image != null
    LaunchedEffect(cover, here) {
        if (!here || a.value >= 1f) return@LaunchedEffect
        if (AppMotion.reduce) a.snapTo(1f) else a.animateTo(1f, androidx.compose.animation.core.tween(PICTURE_IN_MS))
    }
    return a
}

/** A title-row button: the bare glyph in the page's ink (the accent when [selected]), 28 dp, with a 48 dp hit region. */
@Composable
internal fun TitleButton(icon: ImageVector, label: String, selected: Boolean, stamp: Stamp? = null, onClick: () -> Unit) {
    // The page's ink, as the title beside it: read while drawing, so a page changing colour redraws it.
    val look = LocalLook.current
    Box(
        Modifier.size(44.dp)
            .minimumInteractiveComponentSize()
            .clip(CircleShape)
            .clickable(role = androidx.compose.ui.semantics.Role.Button) { if (!selected) stamp?.down(); onClick() },
        Alignment.Center,
    ) {
        LookIcon(icon, label, Modifier.size(28.dp).then(if (stamp != null) Modifier.graphicsLayer { scaleX = stamp.scale.value; scaleY = stamp.scale.value } else Modifier)) {
            look.color(if (selected) CoverLook.ACCENT else CoverLook.ON)
        }
    }
}

/** Keep the same way into the devices sheet even when the queue belongs to a Jam. */
@Composable
private fun OutputRow(vm: PlayerViewModel) {
    val state by vm.state.collectAsStateWithLifecycle()
    Column {
        Row(Modifier.fillMaxWidth().padding(horizontal = PLAYER_GUTTER, vertical = 2.dp), Arrangement.Center, Alignment.CenterVertically) {
            OutputChoice(vm)
        }
        PluginStatus(vm, state.current?.id)
    }
}

@Composable
internal fun OutputChoice(vm: PlayerViewModel, modifier: Modifier = Modifier) {
    val look = LocalLook.current
    val state by vm.state.collectAsStateWithLifecycle()
    Row(verticalAlignment = Alignment.CenterVertically) {
        OutputButton(
            state.playingOnKind, state.playingOn, 22.dp,
            idle = { look.color(CoverLook.ON_VARIANT) }, lit = { look.color(CoverLook.ON) }, modifier.weight(1f, fill = false),
        )
        state.adminSpeaker?.let { JamAudioButton(it, 22.dp, { look.color(CoverLook.ON) }, modifier, speaker = true) }
    }
}

/** How far the status lines sit up into the output row's touch target, which is taller than its name. */
private val STATUS_TUCK = 10.dp

/**
 * What the player asks for only while it is in view and the app in front: the next song's sleeve, warmed so
 * its poster and loop are there when it comes (never further ahead, nothing while hidden), and the plugins
 * told it is shown. A scope of its own, so coming into view recomposes this and not the player.
 */
@Composable
private fun WhileInView(vm: PlayerViewModel, ahead: Song?) {
    val inView = LocalPlayerShown.current
    androidx.lifecycle.compose.LifecycleResumeEffect(inView, ahead?.id) {
        val job = if (inView && ahead != null) vm.warmArtwork(ahead, CoverSize.FULL) else null
        onPauseOrDispose { job?.cancel() }
    }
    androidx.lifecycle.compose.LifecycleResumeEffect(inView) {
        vm.playerShown(inView)
        onPauseOrDispose { vm.playerShown(false) }
    }
}

/** The status bar's icons in the player's colors while it is in view, from a scope of its own as above. */
@Composable
private fun PlayerBarIcons(look: Look, overCover: () -> Boolean) {
    if (LocalPlayerShown.current) SystemBarIcons(look, overCover)
}

/**
 * The lines plugins say under the output row, asked when the player comes into view and when the song
 * changes. They hang below the row in the room under it and take none of the column's height: the
 * portrait player has no height to spare, and taking some pushed them off the screen's foot. They fade
 * in and out where they are, so nothing else moves.
 */
@Composable
private fun PluginStatus(vm: PlayerViewModel, songId: String?) {
    val shown = LocalPlayerShown.current
    LaunchedEffect(shown, songId) { if (shown) vm.askPluginStatus() }
    val lines by vm.pluginStatus.collectAsStateWithLifecycle()
    androidx.compose.animation.AnimatedVisibility(
        lines.isNotEmpty(),
        Modifier.layout { measurable, constraints ->
            val p = measurable.measure(constraints.copy(minHeight = 0, maxHeight = androidx.compose.ui.unit.Constraints.Infinity))
            // Into the output row's own room below its name, clear of the gesture bar.
            layout(p.width, 0) { p.place(0, -STATUS_TUCK.roundToPx()) }
        },
        enter = AppMotion.appear(),
        exit = AppMotion.vanish(),
    ) {
        val look = LocalLook.current
        Column(Modifier.fillMaxWidth().padding(horizontal = PLAYER_GUTTER), horizontalAlignment = Alignment.CenterHorizontally) {
            lines.forEach { l ->
                LookText(l, { look.color(CoverLook.ON_VARIANT) }, style = MaterialTheme.typography.bodySmall, maxLines = 1)
            }
        }
    }
}

/**
 * A line too long for its width reads itself out: it sits still for a moment, so the start can be
 * read, then walks slowly sideways and comes back round, the way the title does in Apple's player.
 * A line that fits is left alone - the modifier only animates while the text overflows.
 *
 * It reads itself out [iterations] times when the song comes on or the player comes into view, then
 * settles at its start with the soft edge. A walking line is a new frame of the whole screen every
 * vsync - the blurred sleeve and wash behind it included - and one left walking for as long as the
 * player was open held a 120 Hz phone at fifty frames a second and two thirds of a core. Only while
 * the player is on screen: it stays composed behind the rest of the app (see LocalPlayerShown). 0
 * holds the line still, soft edge and all, so a row can stop walking without changing how it looks;
 * so does [AppMotion.reduce] (e-ink screens pay for every redrawn frame).
 */
@Composable
internal fun Modifier.readable(iterations: Int = READ_OUT, key: String? = null): Modifier {
    // Put away, the line holds still and reads itself out again the next time the player comes into view. Laid
    // out the same either way: a chain without the marquee laid the title out afresh, unbounded, on the first
    // frame of every opening, and once more for its soft edge on the next.
    val shown = LocalPlayerShown.current
    // [key]: the line is the same one wherever it is drawn (the player's title, in each panel). It remembers
    // what it measured and that it has begun reading itself out, so a panel change - which draws the title
    // anew - does not lay it out once without its soft edge and then again with it, and does not walk it from
    // the start again, which would flash the title and jump it back each time the lyrics or queue open.
    val seen = key?.let(ReadOut::of)
    if (!shown) seen?.started = false
    // What the line needs and what it has. The first size is this element's own - the width the row
    // gives the title - and the second is the text's, measured inside the marquee, which lays it out
    // with no width limit at all. A line that fits is left alone entirely: no walk, and no soft edge
    // either, which would otherwise dim the last letters of a title that merely came close.
    var room by remember { mutableIntStateOf(seen?.room ?: 0) }
    var needs by remember { mutableIntStateOf(seen?.needs ?: 0) }
    val over = needs > room + 1
    // Only the first copy of the line reads it out; one drawn after it (another panel) holds still at the start,
    // as the line settles, rather than walking it from the beginning again.
    val still = AppMotion.reduce
    val walks = remember(seen, still, iterations, shown) { if (!shown || seen?.started == true || still) 0 else iterations }
    if (seen != null && over && walks > 0) LaunchedEffect(seen) { seen.started = true }
    return onSizeChanged { room = it.width; seen?.room = it.width }
        .then(
            // A marquee lays its text out unbounded, so there is no ellipsis to fall back on and the
            // line would otherwise end on a half-drawn letter at the edge. It goes soft over the last
            // 20 dp instead, both while it walks and once it has settled back at the start.
            if (!over) Modifier else Modifier
                .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen)
                .drawWithCache {
                    // Made once per size: the marquee redraws this every frame it walks.
                    val fade = 20.dp.toPx()
                    val edge = Brush.horizontalGradient(
                        listOf(Color.Black, Color.Transparent),
                        startX = size.width - fade, endX = size.width,
                    )
                    onDrawWithContent {
                        drawContent()
                        drawRect(edge, blendMode = BlendMode.DstIn)
                    }
                },
        )
        .basicMarquee(
            iterations = walks,
            repeatDelayMillis = 2600,
            initialDelayMillis = 2600,
            spacing = MarqueeSpacing(46.dp),
            velocity = 26.dp,
        )
        .onSizeChanged { needs = it.width; seen?.needs = it.width }
}

/** What a [readable] line with a key has measured and whether it has begun reading itself out, for its next copy. */
private class ReadOut(val key: String) {
    var room = 0
    var needs = 0
    var started = false

    companion object {
        // One line at a time: the song's title. A new song is a new key and starts over.
        private var last: ReadOut? = null
        fun of(key: String): ReadOut = last?.takeIf { it.key == key } ?: ReadOut(key).also { last = it }
    }
}

/** How many times a line too long for its width reads itself out before it settles; see [readable]. */
internal const val READ_OUT = 2

/**
 * On a TV, the transport's focused glyph stands on a faint rounded plate, as a focused tab stands on its pill;
 * elsewhere nothing (a touch focuses nothing).
 */
@Composable
internal fun Modifier.remoteFocus(): Modifier {
    if (!LocalTv.current) return this
    val look = LocalLook.current
    var focused by remember { mutableStateOf(false) }
    return onFocusChanged { focused = it.hasFocus }
        .drawBehind { if (focused) drawRoundRect(look.color(CoverLook.ON), alpha = REMOTE_FOCUS_WASH, cornerRadius = CornerRadius(Radius.tile.toPx())) }
}

/** The plate under a glyph a remote has focused: its share of the player's ink. */
private const val REMOTE_FOCUS_WASH = 0.14f

@Composable
internal fun PanelButton(icon: ImageVector, label: String, on: Boolean, enabled: Boolean = true, lower: androidx.compose.ui.unit.Dp = 0.dp, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val look = LocalLook.current
    IconButton(onClick, modifier, enabled = enabled) {
        // [lower]: a glyph whose weight sits high in its box (Lyrics) is set down to read level with its neighbor.
        LookIcon(icon, label, Modifier.offset(y = lower).size(24.dp)) { look.color(if (!enabled) CoverLook.ON_22 else if (on) CoverLook.ACCENT else CoverLook.IDLE_ICON) }
    }
}

/**
 * A hairline seek bar, drawn rather than assembled: two rounded rectangles and a dot, which is both
 * what it should look like and cheaper than a Slider with its own layers and ripples.
 *
 * The bar shows one of three places. The finger, while it is down. The place a released scrub asked
 * for, until the player is really there (the connection watches the seek and says so through
 * [PlayerViewModel.pendingSeek]; a slow seek thus reads as one held place, never a snap-back and a
 * glide). Otherwise the music, paced by nori-look ([SeekPace]): drawn where the song is while it plays,
 * a pixel at a time, and gliding over a third of a second when the song's place jumps - a new song, a
 * mix handing over, a seek from the notification, a queue replaced - while the times under it cross-fade.
 * Nothing teleports.
 *
 * The only ticking thing in the app, and only while this screen is on screen and resumed and the music
 * plays; a paused bar settles and stops. Put away, it does nothing at all, and the song moves on without
 * it: so the moment it is on screen again (the player opened, the app come back) it is set straight to
 * the song's real place, on the first frame drawn, rather than gliding there from wherever it was left -
 * which, opened in the middle of a song change, was the middle of the last song.
 */
@Composable
internal fun SeekBar(
    vm: PlayerViewModel, playing: Boolean, durationMs: Long, seekable: Boolean,
    waveform: ByteArray? = null, onScrub: (() -> Unit)? = null,
    mixOpen: Boolean = false, onMix: (() -> Unit)? = null,
) {
    val state by vm.state.collectAsStateWithLifecycle()
    val look = LocalLook.current
    // Read through the gesture rather than keyed: a track that learns its real length mid-scrub
    // would otherwise restart the pointer detector under the finger.
    val d by rememberUpdatedState(durationMs.coerceAtLeast(1).toFloat())
    val length by rememberUpdatedState(durationMs)
    val dragging = remember { mutableStateOf(false) }
    val drag = remember { mutableFloatStateOf(0f) }
    val held = remember { mutableStateOf<Long?>(null) }
    // The watch clears the flow when the seek has landed or been given up. The collected state lags
    // the flow by a frame, so the flow's own value is what is checked: right after a release the
    // collected value is still the old null while the flow already holds the seek. Keyed on the hold
    // too: a seek the connection applies outright (one sent to the song still being heard through a
    // crossfade) never enters the flow at all, and a hold waiting for that flow to change would wait
    // for ever - the bar stuck where the finger left it, whatever the song did.
    val watched by vm.pendingSeek.collectAsStateWithLifecycle()
    LaunchedEffect(watched, held.value) { if (held.value != null && vm.pendingSeek.value == null) held.value = null }

    val reduced = AppMotion.reduce
    val dp = androidx.compose.ui.platform.LocalDensity.current.density
    val pace = remember(reduced, dp) { dev.nori.music.look.SeekPace(reduced, dp) }
    androidx.compose.runtime.DisposableEffect(pace) { onDispose { pace.close() } }
    // What the pace says, as the draw phase reads it: written only when it changes.
    val bar = remember { mutableFloatStateOf(0f) }
    val times = remember { mutableLongStateOf(0L) }
    val fadingFrom = remember { mutableLongStateOf(-1L) }
    val fade = remember { mutableFloatStateOf(1f) }
    val publish = remember(pace) {
        {
            val b = pace.bar
            if (b != bar.floatValue) bar.floatValue = b
            val t = pace.times
            if (t != times.longValue) times.longValue = t
            val from = pace.fadingFrom
            if (from != fadingFrom.longValue) fadingFrom.longValue = from
            val f = pace.fade
            if (f != fade.floatValue) fade.floatValue = f
        }
    }
    /** The bar's length on screen, in pixels, for how often it needs drawing. */
    val barWidth = remember { mutableFloatStateOf(1000f) }
    // On a TV the bar is a stop for the remote: focused it is held as under a finger, and Left and Right move the
    // song back and on by the core's step (`remote_seek`), each press from where the last one asked for.
    val tv = LocalTv.current
    val keyFocus = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val focused by keyFocus.collectIsFocusedAsState()
    val free = !dragging.value && held.value == null && !focused
    // As the screen is now, not false until the effect below runs: a bar made while the player is up (a
    // panel changing builds the controls again) is live on its first frame, not drawn once at 0:00.
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    var resumed by remember { mutableStateOf(lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED)) }
    LifecycleResumeEffect(Unit) { resumed = true; onPauseOrDispose { resumed = false } }
    val live = resumed && LocalPlayerShown.current
    // Coming on screen: straight to the song, in the frame being made - a side effect runs after this
    // composition and before its frame is drawn, where an effect would start a frame later.
    val wasLive = remember { booleanArrayOf(false) }
    val eink = LocalEinkScreen.current
    val einkShown = remember { mutableLongStateOf(0L) }
    val stepped = remember { longArrayOf(0L) }
    // While the player stands open and still, the bar and its times are drawn by an island of their own
    // (SeekDrawing), which repaints only them; held, or with a sleep timer counting down between the times,
    // they are drawn here, as they are while anything round them moves (HoldIslands).
    val drawing = remember(pace) { SeekDrawing(pace, vm, stepped) }
    val mixes = vm.mixMarks.collectAsStateWithLifecycle()
    val marks = remember { MovingMarks(mixes.value) }
    LaunchedEffect(mixes.value) { marks.follow(mixes.value) }
    drawing.look = look
    drawing.length = length
    drawing.marks = marks.settled
    drawing.rate = if (playing) 1f else 0f
    drawing.glyphs = rememberTimeGlyphs(MaterialTheme.typography.labelSmall)
    drawing.density = androidx.compose.ui.platform.LocalDensity.current
    drawing.thickness = with(drawing.density) { SEEK_THICKNESS.dp.toPx() }
    val slot = rememberIsland(drawing, wanted = waveform == null && free && live && !eink && !marks.moving && marks.settled == mixes.value && state.sleep !is dev.nori.music.ffi.queue.Sleep.At, overPage = false, pace = IslandPace.PACES)
    // Handed back, what the island stepped the pace to is shown here at once.
    val wasApart = remember { booleanArrayOf(false) }
    androidx.compose.runtime.SideEffect {
        if (!slot.apart && wasApart[0]) publish()
        wasApart[0] = slot.apart
    }
    androidx.compose.runtime.SideEffect {
        if (live && !wasLive[0]) {
            pace.sync(vm.positionMs, length)
            publish()
            if (eink) einkShown.longValue = CoverLook.einkSeek(vm.positionMs, length)
        }
        wasLive[0] = live
    }
    // Paused, the loop settles the bar and stops - nothing ticks over a paused song - so anything that
    // can move a paused player restarts it: play, a skip, a seek. While the music plays it keeps going,
    // a step every frame through a glide and one a half dp or a second otherwise. A seek starts it again
    // twice, as it is asked and as it lands, mid-glide: a loop stepped a moment ago steps on from that
    // step in its first frame (waiting a frame for a time to count from held the bar still for it).
    // An e-ink screen shows the song in whole blocks and whole minutes (`CoverLook.einkSeek`), set on
    // each of those and stepped only when one of them changes: a few panel refreshes a song.
    LaunchedEffect(free, live, playing, state.current?.id, state.index, durationMs, watched, eink, slot.apart) {
        if (!free || !live || slot.apart) return@LaunchedEffect
        if (eink) {
            while (isActive) {
                val shown = CoverLook.einkSeek(vm.positionMs, length)
                einkShown.longValue = shown
                if (!playing) break
                kotlinx.coroutines.delay(shown and 0xFFFF_FFFFL)
            }
            return@LaunchedEffect
        }
        var last = stepped[0]
        var now = androidx.compose.runtime.withFrameNanos { it }
        if (now - last >= 100_000_000L) { last = now; now = androidx.compose.runtime.withFrameNanos { it } }
        while (isActive) {
            val wait = pace.step(vm.positionMs, length, (now - last) / 1e9f, barWidth.floatValue, if (playing) 1f else 0f)
            last = now
            stepped[0] = now
            publish()
            if (wait < 0) break
            // A wait is stepped off the frame: a state written inside a frame's callbacks asks for a vsync that
            // then draws nothing.
            now = if (wait > 0) { kotlinx.coroutines.delay(wait.toLong()); System.nanoTime() } else androidx.compose.runtime.withFrameNanos { it }
        }
    }

    // Held, the bar thickens and the dot grows, the way Apple's does, so the scrub is felt as well as
    // seen. Animated both ways: nothing here changes size in one frame.
    val thickness = animateFloatAsState(if (dragging.value || focused) 11f else SEEK_THICKNESS, AppMotion.settle(), label = "seek")
    val knob = animateFloatAsState(if (dragging.value || focused) 1.5f else 0f, AppMotion.settle(), label = "knob")
    // A layer of its own: the bar changing, or its island handing it back as anything round it starts to move,
    // redraws the bar and its times, not the panel round them with its title and buttons.
    val scrub by rememberUpdatedState(onScrub)
    val wave = waveform?.takeIf { it.isNotEmpty() }
    Column(Modifier.island(slot).onGloballyPositioned { drawing.origin = it.placeInWindow() }.graphicsLayer().padding(horizontal = if (waveform != null) Space.gutter else PLAYER_GUTTER, vertical = 4.dp)) {
        Box(
            // The strip is wider than the hairline it draws: a thumb is not a mouse.
            Modifier.fillMaxWidth().height(if (wave != null) 50.dp else 34.dp)
                .onSizeChanged { barWidth.floatValue = it.width.toFloat() }
                .onGloballyPositioned { drawing.strip = it.placeInWindow(); drawing.stripSize = it.size }
                .then(
                    if (!tv || !seekable) Modifier else Modifier.onKeyEvent { e ->
                        val forward = when (e.key) { Key.DirectionRight -> true; Key.DirectionLeft -> false; else -> return@onKeyEvent false }
                        if (e.type == KeyEventType.KeyDown) {
                            scrub?.invoke()
                            val target = vm.remoteSeek(forward, held.value ?: vm.positionMs)
                            pace.hold((target / d).coerceIn(0f, 1f), target, length)
                            publish()
                            held.value = target
                        }
                        true
                    }.focusable(interactionSource = keyFocus),
                )
                .pointerInput(seekable, pace) {
                    if (seekable) awaitPointerEventScope {
                        while (true) {
                            val event = awaitPointerEvent()
                            if (event.type != androidx.compose.ui.input.pointer.PointerEventType.Scroll || dragging.value || length <= 0) continue
                            val change = event.changes.firstOrNull() ?: continue
                            val delta = change.scrollDelta.y
                            if (delta == 0f || change.isConsumed) continue
                            change.consume()
                            scrub?.invoke()
                            val target = dev.nori.music.ffi.wheelSeek(held.value ?: vm.positionMs, if (delta < 0) 1 else -1, length)
                            pace.hold(target / d, target, length)
                            publish()
                            held.value = target
                            vm.seekTo(target)
                        }
                    }
                }
                .pointerInput(seekable, pace) {
                    if (!seekable) return@pointerInput
                    // Written out rather than assembled from the drag and tap detectors, because both
                    // let the gesture go: the pointer is claimed on touch-down and every move is
                    // consumed, so the sheet's own vertical drag cannot take a scrub that runs a few
                    // degrees off level and leave the finger lifting on a cancelled gesture.
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        down.consume()
                        scrub?.invoke()
                        drag.floatValue = (down.position.x / size.width).coerceIn(0f, 1f)
                        dragging.value = true
                        var seek = true
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                            // The pointer vanished from the event: the window took it (a call, a
                            // system gesture). Leave the song where it was.
                            if (change == null) { seek = false; break }
                            drag.floatValue = (change.position.x / size.width).coerceIn(0f, 1f)
                            change.consume()
                            if (!change.pressed) break
                        }
                        // Apple seeks on release, not while the finger moves: one seek, at the end,
                        // and the sound carries on undisturbed until then. The pace is set down at the
                        // finger so that when the hold drops there is nothing stale to glide from.
                        if (seek) {
                            val target = (drag.floatValue * d).toLong()
                            pace.hold(drag.floatValue, target, length)
                            publish()
                            held.value = target
                            vm.seekTo(target)
                        }
                        dragging.value = false
                    }
                }
                .then(if (wave == null) Modifier else Modifier.songWave(wave, look, marks) {
                    if (dragging.value) drag.floatValue else held.value?.let { it / d } ?: bar.floatValue
                })
                .drawBehind {
                    if (wave != null || slot.handOff()) return@drawBehind
                    // Where the bar is, worked out here in the draw phase from primitives: no lambda
                    // returning a boxed Float on every frame.
                    val hold = held.value
                    val f = if (dragging.value) drag.floatValue else if (hold != null) (hold / d).coerceIn(0f, 1f) else bar.floatValue
                    val track = look.color(CoverLook.ON_22)
                    val filled = look.color(CoverLook.ON)
                    val h = thickness.value.dp.toPx()
                    val y = (size.height - h) / 2f
                    val r = CornerRadius(h / 2f, h / 2f)
                    val blocks = if (eink && !dragging.value && hold == null) (einkShown.longValue ushr 56).toInt() else 0
                    if (blocks > 0) {
                        val played = ((einkShown.longValue ushr 48) and 0xFF).toInt()
                        val gap = EINK_BLOCK_GAP.toPx()
                        val w = (size.width - gap * (blocks - 1)) / blocks
                        for (i in 0 until blocks) drawRoundRect(if (i < played) filled else track, Offset(i * (w + gap), y), Size(w, h), r)
                        // The playhead stands in the gap after the last block played.
                        val x = if (played == 0) 0f else if (played == blocks) size.width else played * (w + gap) - gap / 2f
                        drawCircle(look.color(CoverLook.ACCENT), h * 0.7f, Offset(x, size.height / 2f))
                        return@drawBehind
                    }
                    drawRoundRect(track, Offset(0f, y), Size(size.width, h), r)
                    val into = size.width * marks.into.value
                    if (into > 0f) drawRoundRect(look.color(CoverLook.ON_45), Offset(0f, y), Size(into, h), r, alpha = marks.intoAlpha.value)
                    val out = size.width * marks.out.value
                    if (out < size.width) drawRoundRect(look.color(CoverLook.ON_45), Offset(out, y), Size(size.width - out, h), r, alpha = marks.outAlpha.value)
                    drawRoundRect(filled, Offset(0f, y), Size(size.width * f, h), r)
                    // The playhead is the accent: a dot at rest, bigger under the finger.
                    drawCircle(look.color(CoverLook.ACCENT), h * (0.7f + knob.value * 0.5f), Offset(size.width * f, size.height / 2f))
                },
        )
        val mixing = if (waveform == null) vm.mixing.collectAsStateWithLifecycle() else null
        SeekTimes(
            times, fadingFrom, fade, dragging, drag, held, if (eink) einkShown else null, durationMs, state.error,
            if (state.bridging) say.bridging else if (state.waiting) say.waitingForServer else null,
            state.sleep !is dev.nori.music.ffi.queue.Sleep.Off && state.sleep !is dev.nori.music.ffi.queue.Sleep.At,
            (state.sleep as? dev.nori.music.ffi.queue.Sleep.At)?.atMs ?: 0L,
            mixing, mixes.value.out < 1f, mixOpen, onMix, drawing.glyphs!!, slot,
            { drawing.left = it.placeInWindow() }, { drawing.right = it.placeInWindow(); drawing.rightWidth = it.size.width },
        )
    }
}

/**
 * The two times under the seek bar and whatever needs saying between them. Nothing here recomposes as
 * the song plays: the times are read in the draw phase, each second's text made once (see [duration]).
 * When the bar glides over a jump the times cross-fade, the old ones out where they stand and the new
 * ones in, rather than changing in one frame.
 */
@Composable
private fun SeekTimes(
    times: androidx.compose.runtime.LongState, fadingFrom: androidx.compose.runtime.LongState, fade: androidx.compose.runtime.FloatState,
    dragging: androidx.compose.runtime.State<Boolean>, drag: androidx.compose.runtime.FloatState, held: androidx.compose.runtime.State<Long?>,
    eink: androidx.compose.runtime.LongState?, durationMs: Long, error: dev.nori.music.ffi.model.PlaybackError?, waiting: String?, sleepAtEndOfTrack: Boolean, sleepAt: Long, mixing: androidx.compose.runtime.State<Boolean>?,
    mixPlanned: Boolean, mixOpen: Boolean, onMix: (() -> Unit)?,
    glyphs: TimeGlyphs, island: IslandSlot, onLeft: (androidx.compose.ui.layout.LayoutCoordinates) -> Unit, onRight: (androidx.compose.ui.layout.LayoutCoordinates) -> Unit,
) {
    val look = LocalLook.current
    val quiet = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON_VARIANT) }
    // Which place the times count from - the finger, a held seek, the music - is the core's (`seek_times`)
    // and the pace's. Asked over JNI with primitives, in the draw phase: a second, or a scrub on every
    // frame the finger moves, redraws the two times and recomposes nothing.
    val now = {
        if (dragging.value || held.value != null) CoverLook.seekTimes(dragging.value, drag.floatValue, held.value ?: -1L, 0L, durationMs)
        else times.longValue
    }
    val gone = { if (dragging.value || held.value != null) -1L else fadingFrom.longValue }
    val style = MaterialTheme.typography.labelSmall
    val longest = (durationMs / 1000).coerceAtLeast(0)
    // The new times come in as the old ones go; with nothing fading this is 1 and the old layer draws nothing.
    // Drawn by the seek bar's island instead while it has them.
    val apart = Modifier.drawWithContent { if (!island.handOff()) drawContent() }
    val inAlpha = apart.graphicsLayer { alpha = if (gone() < 0) 1f else fade.floatValue }
    val outAlpha = apart.graphicsLayer { alpha = 1f - fade.floatValue }
    // On e-ink, the whole minutes played and the song's length, unless a finger has the bar: read here, so
    // they recompose once a minute rather than redrawing each second.
    val still = eink != null && !dragging.value && held.value == null
    Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween, Alignment.CenterVertically) {
        if (still) LookText(say.minutesPlayed(((eink.longValue ushr 32) and 0xFFFF).toInt()), quiet, style = style, maxLines = 1)
        else Box {
            LookTime({ gone().let { if (it < 0) "" else duration(it ushr 32) } }, duration(longest), quiet, style, end = false, modifier = outAlpha, glyphs = glyphs)
            LookTime({ duration(now() ushr 32) }, duration(longest), quiet, style, end = false, modifier = inAlpha.onGloballyPositioned(onLeft), glyphs = glyphs)
        }
        // The centre slot carries whatever needs saying: an error, a wait for the server, or the sleep timer. Empty the
        // rest of the time, holding its space so the two times either side never move.
        // While a timer is set the times are read here, so it recomposes this once a second and
        // keeps the minutes current; otherwise nothing here reads them. How the timer reads is
        // nori-core's (`words_sleep`), asked only while one is set.
        //
        // elapsedRealtime, not wall clock: the sleep timer's time is on SystemClock's (PlaybackService),
        // and subtracting one from the other gives a number about fifty years wide, which the
        // rounding then turned into a cheerful "1 min" for every timer ever set.
        if (sleepAt > 0) times.longValue
        val centre = error?.let(say::playbackError) ?: waiting ?: if (sleepAtEndOfTrack || sleepAt > 0) say.sleep(sleepAtEndOfTrack, if (sleepAt > 0) sleepAt - android.os.SystemClock.elapsedRealtime() else 0) else ""
        val errorColour = MaterialTheme.colorScheme.error
        Box(Modifier.weight(1f).padding(horizontal = 8.dp), contentAlignment = Alignment.Center) {
            LookText(
                centre, if (error != null) androidx.compose.ui.graphics.ColorProducer { errorColour } else quiet,
                Modifier.fillMaxWidth(),
                style = MaterialTheme.typography.labelSmall,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            // An error, a wait or the sleep timer has the slot to itself.
            if (mixing != null) {
                if (onMix == null) MixingLabel(mixing, free = centre.isEmpty(), quiet)
                else if (centre.isEmpty()) MixButton(mixing, mixPlanned, mixOpen, onMix)
            }
        }
        if (still) LookTime({ if (durationMs > 0) duration(longest) else "" }, duration(longest), quiet, style, end = true)
        else Box {
            LookTime({ gone().let { if (it < 0) "" else durationLeft(it and 0xFFFF_FFFFL) } }, durationLeft(longest), quiet, style, end = true, modifier = outAlpha, glyphs = glyphs)
            LookTime({ durationLeft(now() and 0xFFFF_FFFFL) }, durationLeft(longest), quiet, style, end = true, modifier = inAlpha.onGloballyPositioned(onRight), glyphs = glyphs)
        }
    }
}

/**
 * "MIXING", between the times while an AutoMix or a crossfade is being heard, the way Apple's player says
 * it. It fades in and out (counted in frames, like every fade on this page) where it stands, in a slot
 * that is there either way, so the times beside it never move. Nothing of it exists between mixes: the
 * word is only composed while it is shown or fading, and the flag it follows is pushed by the player when
 * a mix starts and ends, so a song playing on its own costs no recomposition, no frame and no wakeup.
 */
@Composable
private fun MixingLabel(mixing: androidx.compose.runtime.State<Boolean>, free: Boolean, colour: androidx.compose.ui.graphics.ColorProducer) {
    val on = mixing.value && free
    val shown = remember { Animatable(if (on) 1f else 0f) }
    LaunchedEffect(on) {
        val to = if (on) 1f else 0f
        if (shown.value == to) return@LaunchedEffect
        if (AppMotion.reduce) shown.snapTo(to) else shown.fadeByFrames(to, MIXING_FADE_MS)
    }
    // Read through a derived state, so the fade's frames redraw the word and recompose nothing.
    val present by remember { androidx.compose.runtime.derivedStateOf { shown.value > 0f } }
    if (!on && !present) return
    val word = remember(say) { say.mixing.uppercase() }
    LookText(
        word, colour, Modifier.graphicsLayer { alpha = fadeEase(shown.value) },
        style = MaterialTheme.typography.labelSmall.copy(letterSpacing = androidx.compose.ui.unit.TextUnit(1.4f, androidx.compose.ui.unit.TextUnitType.Sp), fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold),
        maxLines = 1,
    )
}

private enum class MixWord { NONE, PLANNED, MIXING }

/** Keep the row as tall as the times. Compose expands the touch target to the system minimum. */
@Composable
private fun MixButton(mixing: androidx.compose.runtime.State<Boolean>, planned: Boolean, open: Boolean, tap: () -> Unit) {
    val look = LocalLook.current
    val word = when {
        mixing.value -> MixWord.MIXING
        // Keep the close action available while a seek briefly clears the plan.
        planned || open -> MixWord.PLANNED
        else -> MixWord.NONE
    }
    androidx.compose.animation.AnimatedContent(
        word, transitionSpec = { AppMotion.appear() togetherWith AppMotion.vanish() using null },
        contentAlignment = Alignment.Center, label = "mix",
    ) { shown ->
        if (shown == MixWord.NONE) return@AnimatedContent
        val ink = androidx.compose.ui.graphics.ColorProducer {
            look.color(if (shown == MixWord.MIXING) CoverLook.ACCENT else if (open) CoverLook.ON else CoverLook.ON_VARIANT)
        }
        Row(
            Modifier.testTag("mix-button").clip(PillShape).remoteFocus()
                .clickable(onClickLabel = if (open) say.close else say.seeMix, role = androidx.compose.ui.semantics.Role.Button, onClick = tap)
                .semantics { toggleableState = androidx.compose.ui.state.ToggleableState(open) }
                .padding(horizontal = 8.dp),
            Arrangement.spacedBy(5.dp), Alignment.CenterVertically,
        ) {
            LookIcon(Iconoir.SineWave, null, Modifier.size(13.dp), ink)
            LookText(
                if (shown == MixWord.MIXING) say.mixing else say.mixPlanned, ink,
                style = MaterialTheme.typography.labelSmall.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold), maxLines = 1,
            )
        }
    }
}

/** How long "MIXING" takes to come and go. */
private const val MIXING_FADE_MS = 360f

@Composable
private fun queueLabelStyle() = MaterialTheme.typography.labelLarge.copy(
    fontSize = 13.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
)

/** How large a queue control without a word is drawn: larger while on. */
private fun queueGlyph(lit: Boolean) = if (lit) 22.dp else 19.dp

/** The queue's last column, + over repeat. Clear and shuffle end where it starts, one over the other too. */
private val QUEUE_COLUMN = 44.dp

/**
 * The queue's right edge is one line: +, repeat and every × end their drawing on it, whatever the size of the
 * glyph or of the button around it. [beyond]: how many of the [glyph]'s 24 units are empty right of its drawing.
 * The button takes [room] of its row and reaches past the edge with the rest.
 */
private fun Modifier.endsAtEdge(glyph: androidx.compose.ui.unit.Dp, beyond: Float, room: androidx.compose.ui.unit.Dp) = layout { measurable, constraints ->
    val p = measurable.measure(constraints)
    val width = room.roundToPx()
    val past = (p.width - glyph.toPx()) / 2 + glyph.toPx() * beyond / 24
    layout(width, p.height) { p.place((width - p.width + past).roundToInt(), 0) }
}

/** Emphasize active modes without moving the labels or changing the tap targets. */
@Composable
private fun QueueControl(
    icon: androidx.compose.ui.graphics.vector.ImageVector, label: String?, description: String, on: Boolean,
    modifier: Modifier = Modifier, showIcon: Boolean = true, hold: (() -> Unit)? = null, tap: () -> Unit,
) {
    val look = LocalLook.current
    val ink = androidx.compose.ui.graphics.ColorProducer { look.color(if (on) CoverLook.ACCENT else CoverLook.ON_VARIANT) }
    Box(
        modifier.heightIn(min = 44.dp).clip(PillShape)
            .combinedClickable(onClickLabel = description, role = androidx.compose.ui.semantics.Role.Button, onLongClick = hold, onClick = tap)
            .semantics { toggleableState = androidx.compose.ui.state.ToggleableState(on) },
        contentAlignment = if (label == null) Alignment.Center else Alignment.CenterStart,
    ) {
        Row(
            Modifier.padding(vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            if (showIcon) LookIcon(icon, if (label == null) description else null, Modifier.size(queueGlyph(on && label == null)), ink)
            if (label != null) LookText(label, ink, style = queueLabelStyle(), maxLines = 1)
        }
    }
}

@Composable
private fun QueueModeControl(
    q: dev.nori.music.app.vm.QueueSettingUi, icon: androidx.compose.ui.graphics.vector.ImageVector, label: String?,
    modifier: Modifier, showIcon: Boolean, pick: (String) -> Unit,
) {
    var open by rememberKept { false }
    Box(modifier.testTag("queue-${q.row.name}")) {
        val show = { open = true }
        QueueControl(icon, label, "${q.row.title}: ${q.row.shown}", q.on, Modifier.fillMaxWidth(), showIcon, hold = show, tap = show)
        NoriPopover(open, { open = false }) {
            q.row.options.forEach { o -> PopoverItem(o.label, chosen = o.value == q.row.selected) { pick(o.value); open = false } }
        }
    }
}

/** Give each translation its full width, then share the rest. Drop both glyphs together
 * when space is tight. At large font sizes leave just the labelled icon buttons. */
@Composable
private fun QueueModes(
    modes: List<dev.nori.music.app.vm.QueueSettingUi>, modifier: Modifier, pick: (String, String) -> Unit,
) {
    androidx.compose.foundation.layout.BoxWithConstraints(modifier) {
        val style = queueLabelStyle()
        val measure = androidx.compose.ui.text.rememberTextMeasurer()
        val density = androidx.compose.ui.platform.LocalDensity.current
        val labels = modes.map { if (it.row.name == "autoFill") say.autoplay else it.row.title }
        val widths = labels.map { with(density) { measure.measure(it, style, maxLines = 1).size.width.toDp().coerceAtLeast(44.dp) } }
        val gap = 4.dp
        val available = maxWidth - gap * (modes.size - 1)
        val spare = (available - widths.fold(0.dp) { total, w -> total + w }) / modes.size
        val showLabels = spare >= 6.dp
        val showIcons = !showLabels || spare >= 19.dp + 6.dp + 6.dp
        Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(gap), Alignment.CenterVertically) {
            modes.forEachIndexed { i, q ->
                val weight = if (showLabels) (widths[i] + spare).value else 1f
                val icon = if (q.row.name == "autoFill") Iconoir.Sparks else Iconoir.SineWave
                QueueModeControl(q, icon, labels[i].takeIf { showLabels }, Modifier.weight(weight), showIcons) { pick(q.row.name, it) }
            }
        }
    }
}

/** [showPlayer]: the song playing was tapped, which goes back to the player rather than starting it again. */
@Composable
internal fun Queue(vm: PlayerViewModel, actions: ActionsViewModel, side: androidx.compose.ui.unit.Dp = 26.dp, showPlayer: () -> Unit) {
    val state by vm.state.collectAsStateWithLifecycle()
    // The player's answers to the moves and removals made here, read with [state].
    val answered by vm.answered.collectAsStateWithLifecycle()
    val rows = remember(state.order, state.queue, state.shuffle, state.index) {
        vm.queueRows(state.queue, state.index)
    }
    val order = remember(rows) { rows.order.map { it.toInt() } }
    val kept = remember(rows) { rows.kept.map { it.toInt() }.toSet() }
    // The queue the rows' places point into, taken with them: the list's content runs again on a newer
    // `state` while it measures, and an older place read in a shorter queue runs past its end.
    val queue = state.queue
    val keys = remember(queue) { queueKeys(queue.map { it.id }) }
    val remaining = remember(rows.nextSongs, rows.nextSeconds, say) {
        say.listCaption(rows.nextSongs.toInt().takeIf { it > 0 }, rows.nextSeconds.toLong())
    }
    // The song playing is the list's first row as it opens, the way Apple's queue is. The songs already
    // played sit above it, dimmed under "History", and are only seen by scrolling up; "Playing next"
    // heads what comes after it, drawn as the foot of the song playing's own row. An entry is a place in
    // [order], or the History caption above the songs played.
    val now = rows.now
    val captions = if (now > 0) 1 else 0
    val nowEntry = if (now >= 0) now + captions else 0
    val list = rememberLazyListState(initialFirstVisibleItemIndex = nowEntry.coerceAtLeast(0))
    // Opened at the song playing, so resting on it until a scroll says otherwise.
    val pinned = remember { booleanArrayOf(true) }
    val returnIcon by remember(list, now, nowEntry) {
        derivedStateOf {
            val visible = list.layoutInfo.visibleItemsInfo
            when {
                now < 0 || nowEntry < 0 || visible.isEmpty() -> null
                nowEntry < visible.first().index -> Iconoir.ArrowUp
                nowEntry > visible.last().index -> Iconoir.ArrowDown
                else -> null
            }
        }
    }
    // Nothing is reordered until the finger lifts. The held row follows it, the rows it passes step out
    // of the way, and the gap travels with it - reordering live would change the keys under the gesture
    // and cancel it, which is why a row could only ever be moved one place at a time. All of it is read
    // where the rows are drawn (QueueDrag), so a frame of the drag recomposes no row.
    val drag = remember { QueueDrag() }
    val undo = remember { QueueUndo<Removal>() }
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    val plain = AppMotion.reduce
    val look = LocalLook.current
    val quiet = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON_VARIANT) }
    val accent = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ACCENT) }
    val ink = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON) }
    // A swipe's strip in the page's own colours: the player is dressed in the cover's, not the theme's.
    val swipeColours = remember(look) {
        SwipeColours({ look.color(CoverLook.VEIL_13) }, { look.color(CoverLook.ON) }, { look.color(CoverLook.ON_VARIANT) }, { look.color(CoverLook.BACKGROUND) })
    }
    var listWidth by remember { mutableFloatStateOf(0f) }

    // The songs a jam's guests asked for carry who did.
    val remote: dev.nori.music.app.vm.RemoteViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val jam by remote.jam.collectAsStateWithLifecycle()
    val added by vm.jamAdded.collectAsStateWithLifecycle()
    val plate = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.VEIL_13) }

  Box(Modifier.fillMaxSize()) {
    // Shuffle and repeat live here, pinned above the list - not in the transport, and never scrolled
    // away (the list opens at the playing row, which would hide them).
    Column(Modifier.fillMaxSize()) {
        // A jam guest's queue is the host's to change: it only shows it.
        val edits = !state.jamGuest
        // The queue's songs in play order, while a playlist is picked for them.
        var keeping by rememberKept<List<Song>?> { null }
        NoriSheet(keeping, { keeping = null }) { songs -> PlaylistPicker(songs, actions) { keeping = null } }
        Row(Modifier.fillMaxWidth().padding(horizontal = side), Arrangement.SpaceBetween, Alignment.CenterVertically) {
            // Where what plays next comes from (the core's `QueueRows::from`), else how much plays next, under the title.
            Column(Modifier.weight(1f).padding(top = 4.dp, bottom = 8.dp)) {
                LookText(
                    say.queue, ink,
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold),
                )
                val about = remember(rows.from, remaining, say) { rows.from?.let(say::queueFrom) ?: remaining }
                if (about.isNotEmpty()) {
                    LookText(about, quiet, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(0.dp), verticalAlignment = Alignment.CenterVertically) {
                // What the whole queue takes (the core's `queue_actions`). Clear, as Apple Music's and
                // Spotify's queues have it: what plays after the song playing goes at once, and the undo
                // below puts it back. Into a playlist, as a mix's page keeps itself.
                val after = if (now >= 0) order.size - now - 1 else 0
                val playlists = LocalRules.current.playlists
                val offers = remember(rows, after, playlists, edits) { dev.nori.music.ffi.library.queueActions(rows.listable, after.toUInt(), playlists, !edits) }
                returnIcon?.let { icon ->
                    IconButton({
                        scope.launch {
                            pinned[0] = true
                            if (plain) list.scrollToItem(nowEntry) else list.animateScrollToItem(nowEntry)
                        }
                    }, Modifier.size(44.dp)) {
                        LookIcon(icon, words(dev.nori.music.app.R.string.show_current_song), Modifier.size(18.dp), accent)
                    }
                }
                if (dev.nori.music.ffi.library.QueueAction.CLEAR in offers) LookTextAction(say.clear, quiet, { undo.took(Removal.Cleared(after), -1, null, 0f); vm.clearUpcoming() }, Modifier.offset(x = 12.dp)) // Out by its own padding.
                if (dev.nori.music.ffi.library.QueueAction.ADD_TO_PLAYLIST in offers) IconButton({ keeping = order.map { queue[it] } }, Modifier.endsAtEdge(queueGlyph(false), 1.25f, QUEUE_COLUMN).size(44.dp)) {
                    LookIcon(Iconoir.PlusCircle, say.addToPlaylist, Modifier.size(queueGlyph(false))) { look.color(CoverLook.ON_VARIANT) }
                }
            }
        }
        // How the queue plays on: AutoMix and autofill, worded as Settings words them, each a tap from its choice,
        // of the device playing it; none in a jam.
        val settingsVm: SettingsViewModel = appViewModel()
        val prefs by settingsVm.prefs.collectAsStateWithLifecycle()
        val elsewhere = state.playingOn != null || state.jamGuest
        val modes = remember(prefs, elsewhere, state.modes, say) {
            dev.nori.music.app.vm.queueSettings(say.resources, if (elsewhere) state.modes else dev.nori.music.ffi.settings.queueModes(prefs)).sortedBy { it.row.name == "autoMix" }
        }
        if (state.offersReorder || modes.isNotEmpty()) Row(Modifier.fillMaxWidth().padding(horizontal = side).padding(bottom = 2.dp), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) {
            if (modes.isNotEmpty()) QueueModes(modes, Modifier.weight(1f)) { name, value -> if (elsewhere) vm.queueMode(name, value) else settingsVm.set(name, value) }
            if (state.offersReorder) {
                if (modes.isEmpty()) Spacer(Modifier.weight(1f))
                val repeats = state.repeat != Repeat.OFF
                Row {
                    QueueControl(Iconoir.Shuffle, null, say.shuffle, state.shuffle, Modifier.endsAtEdge(queueGlyph(state.shuffle), 1.25f, 34.dp).width(44.dp), tap = vm::toggleShuffle)
                    QueueControl(
                        if (state.repeat == Repeat.ONE) Iconoir.RepeatOnce else Iconoir.Repeat, null, say.repeat, repeats,
                        Modifier.endsAtEdge(queueGlyph(repeats), 2.25f, QUEUE_COLUMN).width(44.dp), tap = vm::cycleRepeat,
                    )
                }
            }
        }
    // A jam admin moves songs in the host's queue (the songs it plays next).
    val reorderable = rows.reorderable && (edits || state.offersReorder)
    val rowsNow by rememberUpdatedState(rows)
    val queueNow by rememberUpdatedState(state.queue)
    drag.size = state.queue.size
    // A song is dropped only among those still to come: not above the song playing, nor into what has played.
    // One from the history goes back among them too.
    drag.first = now + 1
    // When the song playing changes, the list goes with it, the new song to the top, as long as the list
    // was resting on the song that had been playing (or at its end, where it could go no further); a
    // list scrolled somewhere else stays where it was put. Where it rests is decided when a scroll ends,
    // not when the song changes: by then a reordered list (shuffle switched) is laid out again and its
    // top says nothing about where the user had left it. Both are asked once per event, not per frame.
    val nowKey = order.getOrNull(now)?.let { keys[it] }
    var followed by remember { mutableStateOf(nowKey) }
    // Shuffle replaces the play order. Keep the viewport at the same slot instead of following
    // whichever song used to occupy it. A queue following playback stays on the playing row.
    val shownShuffle = remember { booleanArrayOf(state.shuffle) }
    val reshuffled = shownShuffle[0] != state.shuffle
    if (reshuffled) SideEffect {
        shownShuffle[0] = state.shuffle
        if (pinned[0] && nowKey != null) list.requestScrollToItem(nowEntry)
        else list.requestScrollToItem(list.firstVisibleItemIndex, list.firstVisibleItemScrollOffset)
    }
    // Whether the user has dragged the list since its last rest. Only their scrolls say where they left
    // it: one of the list's own, cut short by the next song (skips in quick succession), stops half way.
    val dragged = remember { booleanArrayOf(false) }
    // A song tapped in the list is followed to the top wherever the list was: the tap asked for it. So is
    // the first song of a new queue (a page's Play while the panel is open; `origin` moves with each): the
    // place the old one was scrolled to means nothing in it.
    var tapped by remember { mutableStateOf<String?>(null) }
    val origin = remember { intArrayOf(state.origin) }
    LaunchedEffect(list) {
        list.interactionSource.interactions.collect { if (it is androidx.compose.foundation.interaction.DragInteraction.Start) dragged[0] = true }
    }
    LaunchedEffect(list) {
        androidx.compose.runtime.snapshotFlow { list.isScrollInProgress }.collect { moving ->
            if (moving || !dragged[0]) return@collect
            dragged[0] = false
            val info = list.layoutInfo
            val top = info.visibleItemsInfo.firstOrNull { it.offset + it.size / 2 > info.viewportStartOffset }?.key
            pinned[0] = queueFollows(top, followed, !list.canScrollForward)
        }
    }
    LaunchedEffect(nowKey, nowEntry, state.origin) {
        followed = nowKey
        if (nowKey == null || drag.from != null || dragged[0]) return@LaunchedEffect
        val asked = tapped == nowKey || origin[0] != state.origin
        tapped = null
        origin[0] = state.origin
        if (!asked && !pinned[0]) return@LaunchedEffect
        if (list.firstVisibleItemIndex == nowEntry && list.firstVisibleItemScrollOffset == 0) return@LaunchedEffect
        pinned[0] = true
        if (plain || reshuffled) list.scrollToItem(nowEntry) else list.animateScrollToItem(nowEntry)
    }
    // A drop has landed when the queue is no longer the one it was sent against, or the player has
    // answered the move with the queue as it was. On that frame the rows are laid out where they were
    // already drawn: their shifts go (before this frame is laid out) and they do not also slide there.
    val displayed = remember(queue, order) { QueueOrder(queue, order) }
    val landed = drag.landed(displayed, answered)
    val dragging = drag.from != null
    SideEffect {
        if (!landed) return@SideEffect
        val (from, to) = drag.from to drag.target()
        if (from != null && to != null) list.landing(from + captions, to + captions)
        drag.clear()
    }
    // The last row is cut off dead straight where the list ends, a few pixels above the song's title,
    // and those few pixels are the ones that flickered as a panel came or went: a row half drawn, over
    // a title arriving in the same place. It goes soft over the last stretch instead, the way the
    // lyrics do, and a mask is used rather than a colour laid on top because the page behind is the
    // cover's blur and any flat colour meeting it draws a line of its own. The top goes soft the same
    // way over the list's top padding, so a row at rest there is whole and one scrolled past it fades.
    val fadeIn = with(androidx.compose.ui.platform.LocalDensity.current) { QUEUE_FADE_IN.toPx() }
    val fadeOut = with(androidx.compose.ui.platform.LocalDensity.current) { 64.dp.toPx() }
    val unfaded = remember { android.graphics.Rect() }
    LazyColumn(
        Modifier.remoteRestores().fillMaxSize().weight(1f)
            .onGloballyPositioned { c ->
                val b = c.boundsInWindow()
                unfaded.set(b.left.toInt(), (b.top + fadeIn).toInt(), b.right.toInt(), (b.bottom - fadeOut).toInt())
            }
            // Keep the fade layer as wide as the panel. A dismissed card crosses the margins on its way out.
            .onSizeChanged { listWidth = it.width.toFloat() }
            .graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
            .drawWithCache {
                // One brush per size, not one per frame of a scroll.
                val mask = androidx.compose.ui.graphics.Brush.verticalGradient(
                    0f to androidx.compose.ui.graphics.Color.Transparent,
                    fadeIn / size.height to androidx.compose.ui.graphics.Color.Black,
                    (size.height - fadeOut) / size.height to androidx.compose.ui.graphics.Color.Black,
                    1f to androidx.compose.ui.graphics.Color.Transparent,
                    startY = 0f, endY = size.height,
                )
                // A pixel past each edge: the layer is clipped to whole pixels and a mask drawn to
                // the exact height leaves the last fractional row of it untouched.
                val at = Offset(-1f, -1f)
                val area = androidx.compose.ui.geometry.Size(size.width + 2f, size.height + 2f)
                onDrawWithContent {
                    drawContent()
                    if (drag.from == null) drawRect(mask, topLeft = at, size = area, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn)
                }
            },
        state = list,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(top = QUEUE_FADE_IN),
    ) {
        keyedItems(
            order.size + captions,
            key = { e -> if (e < captions) "history" else keys[order[e - captions]] },
            // Each is a song's id and which copy of it: `queueKeys`.
            apart = true,
            contentType = { e -> if (e < captions) "caption" else "song" },
        ) { e ->
            val at = e - captions
            if (at < 0) {
                Caption(
                    say.history,
                    Modifier.animateItem(fadeInSpec = null, placementSpec = if (reshuffled) null else AppMotion.settle(androidx.compose.ui.unit.IntOffset.VisibilityThreshold), fadeOutSpec = null)
                        .padding(horizontal = side).padding(top = 4.dp, bottom = 6.dp),
                )
                return@keyedItems
            }
            val i = order[at]
            val s = queue[i]
            // Already played: drawn quieter, above the song playing.
            val played = at < now
            val key = keys[i]
            // Only the row picked up and put down recomposes; the drag itself is read in the layer below.
            val held by remember(key) { derivedStateOf { drag.liftKey == key } }
            val place by rememberUpdatedState(at)
            // A row the held one passes slides out of its way, and back if it turns round.
            val aside by remember(key) { derivedStateOf { drag.step(place) } }
            val stepping = remember(key) { androidx.compose.animation.core.Animatable(0f) }
            LaunchedEffect(aside) {
                if (plain || drag.from == null) stepping.snapTo(aside)
                else stepping.animateTo(aside, AppMotion.settle())
            }
            // From the press to the queue that has it: a song from the history is no longer drawn as played.
            val carried by remember(key) { derivedStateOf { drag.from == place } }
            val back = undo.returning?.takeIf { it.key == key }
            // A row put back by the undo comes in from the side it left by, and does not fade as well.
            val swipe = remember { SwipeState().apply { if (back != null && !plain && back.side != 0f) offset.floatValue = back.side * listWidth } }
            LaunchedEffect(Unit) {
                if (undo.returning?.key != key) return@LaunchedEffect
                undo.arrived(key)
                if (swipe.offset.floatValue != 0f) androidx.compose.animation.core.animate(
                    swipe.offset.floatValue, 0f, animationSpec = AppMotion.settle(),
                ) { v, _ -> swipe.offset.floatValue = v }
            }
            val take = RowSwipe(Iconoir.MinusCircle, say.remove) {
                // Where the song is now: the list may have moved under a slow swipe.
                val now = vm.state.value.queue
                val index = queueKeys(now.map { it.id }).indexOf(key)
                if (index >= 0) {
                    undo.took(Removal.One(now[index]), index, key, -1f)
                    swipe.leaving = Pending(Unit, vm.remove(index))
                }
            }
            // "Playing next" is the foot of the song playing's own item, not an item of its own: one carried
            // down to each new song slid through the rows on its way, and as the list's first item took the
            // list with it. So the list keeps its place by a song's row, whatever is at its top.
            Column(
                Modifier.fillMaxWidth()
                    .animateItem(
                        fadeInSpec = if (back != null) null else AppMotion.fadeIn(),
                        placementSpec = if (dragging || reshuffled) null else AppMotion.settle(androidx.compose.ui.unit.IntOffset.VisibilityThreshold),
                        // A song that left the queue goes at once. Faded out, it stayed behind where it
                        // was when the fade never finished (a queue replaced or refilled under the panel):
                        // a whole old list drawn still over the real one, which scrolled under it.
                        fadeOutSpec = null,
                    )
                    .zIndex(if (held) 1f else 0f)
                    // A song from the history lands under "Playing next": the song playing makes room with all it carries.
                    .then(if (at != now) Modifier else Modifier.onSizeChanged { drag.nowHeight = it.height.toFloat() }
                        .graphicsLayer { translationY = if (drag.from == null) 0f else stepping.value })
                    .then(if (held) Modifier.onPlaced { drag.placedTop = it.positionInParent().y } else Modifier),
            ) {
                // Over the song playing, and in its item as "Playing next" is: it goes along to the next song.
                if (at == now && !state.jamGuest) PreviousQueueCard(
                    state.previousQueue, vm, side,
                    restore = { undo.shown?.let(undo::expire); vm.restoreQueue(it) },
                    dismiss = { undo.took(Removal.Previous(it), -1, null, 0f); vm.dismissQueue(it, back = false) },
                )
                Box(
                    Modifier.fillMaxWidth().padding(horizontal = side - QUEUE_LIFT_ROOM)
                        .graphicsLayer {
                            // Once the drag is over the rows are where they were drawn: no step is left over.
                            translationY = when {
                                drag.from == null || at == now -> 0f
                                drag.from == place -> drag.translation
                                else -> stepping.value
                            }
                        }
                        // The row held is a step of paper over the rows it passes, so they never show through it.
                        .drawBehind {
                            if (drag.liftKey != key) return@drawBehind
                            val l = drag.lift.floatValue
                            val corner = androidx.compose.ui.geometry.CornerRadius((Radius.cover + QUEUE_LIFT_ROOM).toPx())
                            drawRoundRect(look.color(CoverLook.BACKGROUND), cornerRadius = corner, alpha = l)
                            drawRoundRect(look.color(CoverLook.VEIL_13), cornerRadius = corner, alpha = l)
                        }
                        .onGloballyPositioned { if (drag.rowHeight == 0f) drag.rowHeight = it.size.height.toFloat() },
                ) {
                    // The song playing only gives a little and comes back: a swipe does not stop the music
                    // (the × does, on purpose). Leftwards only: rightwards from the edge is the back gesture's.
                    val taken = if (i in kept || !edits) null else take
                    SwipeBackdrop(swipe, null, taken, Modifier.matchParentSize().padding(horizontal = QUEUE_LIFT_ROOM), swipeColours, reveal = true, inset = 12.dp)
                    val seen = remember { RowPlace() }
                    val links = if (edits) rememberRowLinks() else null
                    val move = if (!reorderable || at == now) Modifier else {
                        val container = LocalPinnableContainer.current
                        val up = say.moveUp
                        val down = say.moveDown
                        val next = say.menuPlayNext
                        Modifier.semantics {
                            customActions = buildList {
                                if (at < now) {
                                    add(CustomAccessibilityAction(next) { vm.move(i, order[now]); true })
                                    return@buildList
                                }
                                if (at > now + 1) add(CustomAccessibilityAction(up) { vm.move(i, order[at - 1]); true })
                                if (at < order.lastIndex) add(CustomAccessibilityAction(down) { vm.move(i, order[at + 1]); true })
                            }
                        }.pointerInput(queue, rows, plain) {
                            awaitEachGesture {
                                // A press on Remove is already consumed by its button. A scroll or
                                // sideways swipe before the hold wins, even at the end of the list.
                                val press = awaitFirstDown()
                                if (drag.from != null || list.isScrollInProgress) return@awaitEachGesture
                                val released = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                                    do {
                                        val c = awaitPointerEvent().changes.singleOrNull()
                                    } while (c != null && c.id == press.id && c.pressed && !c.isConsumed &&
                                        (c.position - press.position).getDistance() <= viewConfiguration.touchSlop)
                                    true
                                }
                                if (released == true) return@awaitEachGesture
                                val info = list.layoutInfo
                                val item = info.visibleItemsInfo.firstOrNull { it.key == key } ?: return@awaitEachGesture
                                // Keep this pointer handler alive after its original slot leaves the screen.
                                val pin = container?.pin()
                                drag.startTop = (item.offset - info.viewportStartOffset).toFloat()
                                drag.placedTop = drag.startTop
                                val pickup = drag.startTop + press.position.y
                                var finger = pickup
                                drag.from = at
                                drag.liftKey = key
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                val lift = scope.launch {
                                    if (plain) drag.lift.floatValue = 1f
                                    else androidx.compose.animation.core.animate(0f, 1f, animationSpec = AppMotion.settle()) { v, _ -> drag.lift.floatValue = v }
                                }
                                var target = at
                                var scrolling: Job? = null
                                fun advance() {
                                    // Keep the entire song visible even if the finger passes the edge.
                                    val bottom = (list.layoutInfo.viewportSize.height - drag.rowHeight).coerceAtLeast(0f)
                                    val top = (drag.startTop + finger - pickup).coerceIn(0f, bottom)
                                    val offset = top - drag.startTop + drag.scrolled
                                    if (drag.moveBy(offset - drag.offset.floatValue)) haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                }
                                fun speed(): Float {
                                    val speed = queueScrollSpeed(finger, list.layoutInfo.viewportSize.height.toFloat(), drag.rowHeight)
                                    val slot = drag.target() ?: return 0f
                                    return when {
                                        speed < 0 && (if (at < drag.first) drag.offset.floatValue > 0f else slot > drag.first) && list.canScrollBackward -> speed
                                        speed > 0 && slot < drag.size - 1 && list.canScrollForward -> speed
                                        else -> 0f
                                    }
                                }
                                try {
                                    while (true) {
                                        val c = awaitPointerEvent().changes.singleOrNull() ?: break
                                        if (c.id != press.id || c.isConsumed) break
                                        val dy = c.positionChange().y
                                        c.consume()
                                        if (!c.pressed) {
                                            target = drag.target() ?: at
                                            break
                                        }
                                        finger += dy
                                        advance()
                                        if (speed() != 0f && scrolling?.isActive != true) scrolling = scope.launch {
                                            dragged[0] = true
                                            list.scroll(androidx.compose.foundation.MutatePriority.UserInput) {
                                                var last = androidx.compose.runtime.withFrameNanos { it }
                                                while (speed() != 0f) {
                                                    val time = androidx.compose.runtime.withFrameNanos { it }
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
                                        val rest = drag.rest(at, target)
                                        lift.cancel()
                                        if (!plain && (target != at || drag.scrolled == 0f)) {
                                            val start = drag.offset.floatValue
                                            val height = drag.lift.floatValue
                                            androidx.compose.animation.core.animate(0f, 1f, animationSpec = AppMotion.settle()) { v, _ ->
                                                drag.offset.floatValue = start + (rest - start) * v
                                                drag.lift.floatValue = height * (1f - v)
                                            }
                                        }
                                        drag.offset.floatValue = rest
                                        drag.lift.floatValue = 0f
                                        drag.liftKey = null
                                        // In list order a move changes the songs but leaves the row indexes equal.
                                        // Compose can keep the earlier, equal value in rememberUpdatedState.
                                        if (target != at && rowsNow == rows && queueNow == queue) {
                                            drag.landing = Pending(displayed, vm.move(i, order[target]))
                                        } else drag.clear()
                                    }.invokeOnCompletion { pin?.release() }
                                }
                            }
                        }
                    }
                    Row(
                        Modifier.fillMaxWidth()
                            .touchedInSight(seen, null)
                            .remoteRow(links, into = i !in kept)
                            .then(if (played && !carried) Modifier.graphicsLayer { alpha = QUEUE_PLAYED_ALPHA } else Modifier)
                            .then(if (edits) Modifier.swipeable(swipe, null, taken, null, gone = true, resist = i in kept, shown = { seen.inSight(null) }, answered = answered)
                                // The initial press and the lifted row share the same outline.
                                .clip(RoundedCornerShape(Radius.cover + QUEUE_LIFT_ROOM))
                                .clickable { if (i == state.index) showPlayer() else { tapped = key; vm.skipTo(i) } } else Modifier)
                            .then(move)
                            .padding(horizontal = QUEUE_LIFT_ROOM, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Cover(vm.cover(s.coverArt, CoverSize.ROW), 44.dp, radius = Radius.cover, mark = s.source)
                            // The song playing: its cover darkened under the playing bars, as in Apple's queue.
                            if (i == state.index) {
                                Box(Modifier.matchParentSize().drawBehind { drawRoundRect(QUEUE_NOW_VEIL, cornerRadius = androidx.compose.ui.geometry.CornerRadius(6.dp.toPx())) })
                                PlayingBars(Color.White, Modifier.size(16.dp), within = unfaded)
                            }
                        }
                        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                            LookText(
                                say.title(s.title), if (i == state.index) accent else ink,
                                maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge,
                            )
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                // Added by hand: plays before the rest of the queue carries on. A jam guest's song says who.
                                val by = added[i.toUInt()]
                                if (by != null) AddedBy(by, ink, plate)
                                else if (i in state.queued) LookIcon(Iconoir.Playlist, say.addedByYou, Modifier.padding(end = 4.dp).size(14.dp), quiet)
                                // A jam guest that can't get this song of the host's: it is skipped here.
                                if (jam?.unplayable?.contains(s.id) == true) LookText(words(R.string.jam_skipped_here) + " · ", quiet, maxLines = 1, style = MaterialTheme.typography.bodySmall)
                                LookText(s.artist, quiet, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        // The rows a swipe leaves (the song playing) have no × either; its room stays, so the × line up.
                        if (edits && i in kept) Spacer(Modifier.size(24.dp, 38.dp))
                        else if (edits) IconButton({ undo.took(Removal.One(s), i, key, 0f); vm.remove(i) }, Modifier.endsAtEdge(19.dp, 6f, 24.dp).size(38.dp).remoteRowControls(links)) {
                            LookIcon(Iconoir.Xmark, say.remove, Modifier.size(19.dp), quiet)
                        }
                    }
                }
            // Faded in once the row has slid to its new place, so it never shows over a row it passes.
            androidx.compose.animation.AnimatedVisibility(
                at == now && at < order.lastIndex,
                enter = androidx.compose.animation.fadeIn(AppMotion.fadeIn(delayMs = stage.moveMs)),
                exit = androidx.compose.animation.ExitTransition.None,
            ) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = side).padding(top = 14.dp, bottom = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
                ) {
                    Caption(say.upNext, Modifier.weight(1f))
                    if (rows.from != null && remaining.isNotEmpty()) {
                        LookText(remaining, quiet, style = MaterialTheme.typography.labelSmall, maxLines = 1)
                    }
                }
            }
            }
        }
    }
    }
    UndoPill(undo, plain, Modifier.align(Alignment.BottomCenter).padding(horizontal = side).padding(bottom = 10.dp)) { t ->
        when (val r = t.item) {
            is Removal.One -> vm.restore(r.song, t.index)
            is Removal.Cleared -> vm.putBackCleared()
            is Removal.Previous -> vm.dismissQueue(r.id, back = true)
        }
    }
  }
}

/** What the queue's undo puts back: one song taken out, the [Cleared.count] songs a clear took, or the card of the queue played before. */
private sealed interface Removal {
    data class One(val song: Song) : Removal
    data class Cleared(val count: Int) : Removal
    data class Previous(val id: Long) : Removal
}

/**
 * The queue played before this one, offered back after a tap in the library replaced it: Home's Continue card at
 * a row's height. Its plate reaches past the rows, as a held row's does, so its covers and its × stand under
 * theirs. A swipe either way or the × lets it go.
 */
@Composable
private fun PreviousQueueCard(previous: dev.nori.music.ffi.model.PreviousQueue?, vm: PlayerViewModel, side: androidx.compose.ui.unit.Dp, restore: (Long) -> Unit, dismiss: (Long) -> Unit) {
    val look = LocalLook.current
    val quiet = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON_VARIANT) }
    val ink = androidx.compose.ui.graphics.ColorProducer { look.color(CoverLook.ON) }
    val plain = AppMotion.reduce
    // Drawn as it was while it goes.
    var last by remember { mutableStateOf(previous) }
    if (previous != null) last = previous
    val fold = if (plain) androidx.compose.animation.core.snap() else AppMotion.settle<androidx.compose.ui.unit.IntSize>()
    androidx.compose.animation.AnimatedVisibility(
        previous != null,
        enter = androidx.compose.animation.fadeIn(AppMotion.fadeIn()) + androidx.compose.animation.expandVertically(fold),
        exit = androidx.compose.animation.fadeOut(AppMotion.fadeOut()) + androidx.compose.animation.shrinkVertically(fold),
    ) {
        val card = last ?: return@AnimatedVisibility
        val swipe = remember(card.id) { SwipeState() }
        // An immediate Undo can reverse the fold before this row leaves the composition.
        LaunchedEffect(previous?.id) {
            if (previous != null) swipe.offset.floatValue = 0f
        }
        val away = RowSwipe(Iconoir.Xmark, say.close) { dismiss(card.id) }
        Row(
            Modifier.fillMaxWidth().padding(top = 2.dp, bottom = 6.dp)
                .swipeable(swipe, away, away, null, gone = true)
                .padding(horizontal = side - GROUP_INSET)
                .drawBehind { drawRoundRect(look.color(CoverLook.SURFACE_CONTAINER), cornerRadius = androidx.compose.ui.geometry.CornerRadius(Radius.tile.toPx())) }
                .padding(horizontal = GROUP_INSET, vertical = Space.tight),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CoverStack(card.covers.map { vm.cover(it.coverArt, CoverSize.ROW) }, 44.dp)
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                Caption(say.queuePrevious)
                LookText(say.songs(card.songs.toInt()), ink, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
            }
            LookTextAction(say.queueRestore, ink, { restore(card.id) })
            IconButton({ dismiss(card.id) }, Modifier.endsAtEdge(19.dp, 6f, 24.dp).size(38.dp)) {
                LookIcon(Iconoir.Xmark, say.close, Modifier.size(19.dp), quiet)
            }
        }
    }
}

/** Up to three covers as a pile in a cover's place, the first in front, each edged with the plate it lies on. */
@Composable
private fun CoverStack(covers: List<String?>, size: androidx.compose.ui.unit.Dp) {
    val look = LocalLook.current
    if (covers.size < 2) return Cover(covers.firstOrNull(), size)
    val one = size * 0.73f
    Box(Modifier.size(size)) {
        for (i in covers.indices.reversed()) {
            val step = (size - one) * (i / (covers.size - 1f))
            Box(
                Modifier.offset(x = step, y = size - one - step).drawBehind {
                    val edge = 1.5.dp.toPx()
                    drawRoundRect(
                        look.color(CoverLook.SURFACE_CONTAINER), Offset(-edge, -edge), androidx.compose.ui.geometry.Size(this.size.width + 2 * edge, this.size.height + 2 * edge),
                        androidx.compose.ui.geometry.CornerRadius((Radius.cover * 0.73f).toPx() + edge),
                    )
                },
            ) { Cover(covers[i], one, radius = Radius.cover * 0.73f) }
        }
    }
}

/** How much a song already played shows through. */
private const val QUEUE_PLAYED_ALPHA = 0.45f
/** The shade over the playing song's cover, under its bars. */
/** How far the held queue row's plate reaches past the row on either side. */
private val QUEUE_LIFT_ROOM = 8.dp

/** The queue's top padding, which rows scrolled up fade out across. */
private val QUEUE_FADE_IN = 20.dp

private val QUEUE_NOW_VEIL = Color.Black.copy(alpha = 0.4f)


/**
 * "Removed “song” · Undo" or "Cleared 12 songs · Undo", a small pill over the foot of the queue for a few
 * seconds after songs are taken out. It rises and fades in, and sinks and fades out showing what it said,
 * taking no taps as it goes. A second removal while it is up replaces the words in place.
 */
@Composable
private fun UndoPill(undo: QueueUndo<Removal>, plain: Boolean, modifier: Modifier, restore: (QueueUndo.Taken<Removal>) -> Unit) {
    val now = undo.shown
    val shown = remember { Animatable(0f) }
    var last by remember { mutableStateOf(now) }
    if (now != null) last = now
    LaunchedEffect(now) {
        val t = now ?: return@LaunchedEffect
        kotlinx.coroutines.delay(stage.undoMs)
        undo.expire(t)
    }
    LaunchedEffect(now != null) {
        val to = if (now != null) 1f else 0f
        if (shown.value == to) return@LaunchedEffect
        if (plain) shown.animateTo(to, if (to == 1f) AppMotion.fadeIn() else AppMotion.fadeOut())
        else shown.fadeByFrames(to, (if (to == 1f) stage.fadeMs else stage.fadeOutMs).toFloat())
    }
    val present by remember { derivedStateOf { shown.value > 0f } }
    val t = last ?: return
    if (now == null && !present) return
    val rise = with(androidx.compose.ui.platform.LocalDensity.current) { 12.dp.toPx() }
    MessagePill(
        when (val r = t.item) {
            is Removal.One -> say.queueRemoved(r.song.title)
            is Removal.Cleared -> say.queueCleared(r.count)
            is Removal.Previous -> say.queueRemoved(say.queuePrevious)
        },
        LocalLook.current,
        modifier
            .widthIn(max = 320.dp)
            .graphicsLayer {
                val v = fadeEase(shown.value)
                alpha = v
                if (!plain) translationY = (1f - v) * rise
            },
        // Taps only while it is there to be read, not as it goes.
        action = say.undo, actionEnabled = now != null, onAction = { if (undo.shown === t) undo.undo()?.let(restore) },
    ) {
        // The pill takes every touch on it, as it fades out too: a tap meant for Undo a moment late must not
        // fall through to the × of the row under it and take another song out. It is taken by a layer
        // beside the button, under it, never by a parent of it: a parent consuming the touch cancels the
        // button's tap on the first move of the finger (Compose's tap checks for exactly that), and a
        // finger on a phone always moves a little, so Undo never did anything there.
        Spacer(Modifier.matchParentSize().pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } } })
    }
}

/** The space between an e-ink seek bar's blocks. */
private val EINK_BLOCK_GAP = 3.dp

// Retain one path for the entire track and clip it to the player’s normal progress
// and mix marks. A missing measurement leaves the ordinary seek bar intact.
private fun Modifier.songWave(wave: ByteArray, look: Look, marks: MovingMarks, place: () -> Float) = drawWithCache {
    val count = (size.width / 2.5.dp.toPx()).toInt().coerceIn(1, wave.size)
    val step = size.width / count
    val path = androidx.compose.ui.graphics.Path()
    val mid = size.height / 2
    for (i in 0 until count) {
        var peak = 0
        for (k in i * wave.size / count until (i + 1) * wave.size / count) peak = maxOf(peak, wave[k].toInt() and 255)
        val amplitude = peak / 255f * (mid - 4.dp.toPx())
        val x = (i + .5f) * step
        path.moveTo(x, mid - amplitude)
        path.lineTo(x, mid + amplitude)
    }
    val stroke = androidx.compose.ui.graphics.drawscope.Stroke(step * .68f, cap = androidx.compose.ui.graphics.StrokeCap.Round)
    onDrawBehind {
        val x = size.width * place().coerceIn(0f, 1f)
        fun plot(color: Color) {
            drawPath(path, color, style = stroke)
            drawLine(color, Offset(0f, mid), Offset(size.width, mid), 1.dp.toPx())
        }
        plot(look.color(CoverLook.ON_22))
        if (marks.into.value > 0) clipRect(right = size.width * marks.into.value) { plot(look.color(CoverLook.ON_45)) }
        if (marks.out.value < 1) clipRect(left = size.width * marks.out.value) { plot(look.color(CoverLook.ON_45)) }
        clipRect(right = x) { plot(look.color(CoverLook.ON)) }
        drawLine(look.color(CoverLook.ACCENT), Offset(x, 0f), Offset(x, size.height), 2.dp.toPx())
        drawCircle(look.color(CoverLook.ACCENT), 3.dp.toPx(), Offset(x, 3.dp.toPx()))
    }
}

/** The seek bar's thickness at rest, dp; under the finger it thickens (SeekBar). */
private const val SEEK_THICKNESS = 7.3f

/** The island draws the settled marks. Compose moves them, each growing from its end of the bar and going back
 * there, including when a new mix arrives partway through the old one's going. */
private class MovingMarks(start: dev.nori.music.playback.MixMarks) {
    val into = Animatable(start.into)
    val intoAlpha = Animatable(if (start.into > 0f) 1f else 0f)
    val out = Animatable(start.out)
    val outAlpha = Animatable(if (start.out < 1f) 1f else 0f)
    var moving by mutableStateOf(false)
    var settled by mutableStateOf(start)

    suspend fun follow(target: dev.nori.music.playback.MixMarks) {
        if (!moving && target == settled) return
        moving = true
        kotlinx.coroutines.coroutineScope {
            launch { into.animateTo(target.into, AppMotion.move()) }
            launch { intoAlpha.animateTo(if (target.into > 0f) 1f else 0f, AppMotion.move()) }
            launch { out.animateTo(target.out, AppMotion.move()) }
            launch { outAlpha.animateTo(if (target.out < 1f) 1f else 0f, AppMotion.move()) }
        }
        settled = target
        moving = false
    }
}

/**
 * The seek bar and its two times as the bar's island draws them (SeekBar): the same track, fill and playhead
 * in the same colours, and the times from the glyphs [LookTime] draws, recorded once by Compose's own text
 * drawing so they are the same pixels. It steps [pace] itself, from the step the bar last took ([stepped]),
 * so a hand-over either way goes on from where the other left off.
 */
private class SeekDrawing(private val pace: dev.nori.music.look.SeekPace, private val vm: PlayerViewModel, private val stepped: LongArray) : IslandDrawing {
    var look: Look = FixedLook(IntArray(CoverLook.LEN))
    var length = 0L
    var rate = 0f
    var marks = dev.nori.music.playback.MixMarks.NONE
    var glyphs: TimeGlyphs? = null
    var density: androidx.compose.ui.unit.Density = androidx.compose.ui.unit.Density(1f)
    var thickness = 0f
    /** Where things are in the window: the island's own top left, the strip, the two times' boxes. */
    var origin = Offset.Zero
    var strip = Offset.Zero
    var stripSize = androidx.compose.ui.unit.IntSize.Zero
    var left = Offset.Zero
    var right = Offset.Zero
    var rightWidth = 0
    private val paint = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
    private var pictures: Array<android.graphics.Picture>? = null
    private var picturesFor: TimeGlyphs? = null
    private var picturesColour = 0

    override fun draw(canvas: android.graphics.Canvas, width: Int, height: Int): Long {
        val now = System.nanoTime()
        val gap = now - stepped[0]
        // As the bar's own loop does: a first step after a pause counts no time, not the whole pause.
        val wait = pace.step(vm.positionMs, length, if (gap >= 100_000_000L) 0f else gap / 1e9f, stripSize.width.toFloat(), rate)
        stepped[0] = now
        val w = stripSize.width.toFloat()
        val x = strip.x - origin.x
        val h = thickness
        val y = strip.y - origin.y + (stripSize.height - h) / 2f
        val r = h / 2f
        val f = pace.bar
        paint.color = look.argb(CoverLook.ON_22)
        canvas.drawRoundRect(x, y, x + w, y + h, r, r, paint)
        paint.color = look.argb(CoverLook.ON_45)
        if (marks.into > 0f) canvas.drawRoundRect(x, y, x + w * marks.into, y + h, r, r, paint)
        if (marks.out < 1f) canvas.drawRoundRect(x + w * marks.out, y, x + w, y + h, r, r, paint)
        paint.color = look.argb(CoverLook.ON)
        canvas.drawRoundRect(x, y, x + w * f, y + h, r, r, paint)
        // The playhead is the accent, a dot at rest.
        paint.color = look.argb(CoverLook.ACCENT)
        canvas.drawCircle(x + w * f, y + h / 2f, h * 0.7f, paint)
        val from = pace.fadingFrom
        if (from >= 0) drawTimes(canvas, from, 1f - pace.fade)
        drawTimes(canvas, pace.times, if (from < 0) 1f else pace.fade)
        return if (wait < 0) -1L else wait.toLong()
    }

    private fun drawTimes(canvas: android.graphics.Canvas, packed: Long, alpha: Float) {
        if (alpha <= 0f) return
        val g = glyphs ?: return
        val n = glyphPictures(g, look.argb(CoverLook.ON_VARIANT))
        drawTime(canvas, g, n, duration(packed ushr 32), left.x - origin.x, left.y - origin.y, alpha)
        val t = durationLeft(packed and 0xFFFF_FFFFL)
        drawTime(canvas, g, n, t, right.x - origin.x + rightWidth - g.width(t, widestDigits = false), right.y - origin.y, alpha)
    }

    private fun drawTime(canvas: android.graphics.Canvas, g: TimeGlyphs, n: Array<android.graphics.Picture>, t: String, x0: Float, y: Float, alpha: Float) {
        val faded = alpha < 1f
        if (faded) canvas.saveLayerAlpha(x0, y, x0 + g.width(t, widestDigits = false), y + g.height, (alpha * 255).toInt())
        var x = x0
        for (c in t) {
            val i = g.index(c)
            if (i < 0) continue
            canvas.save()
            canvas.translate(x, y)
            canvas.drawPicture(n[i])
            canvas.restore()
            x += g.advance[i]
        }
        if (faded) canvas.restore()
    }

    /**
     * Each glyph drawn once in [argb] by Compose itself, kept until the glyphs or the colour change. Pictures,
     * not render nodes: a render node no frame drew last loses what was recorded in it.
     */
    private fun glyphPictures(g: TimeGlyphs, argb: Int): Array<android.graphics.Picture> {
        pictures?.let { if (picturesFor === g && picturesColour == argb) return it }
        val made = Array(g.glyphs.size) { i ->
            val layout = g.glyphs[i]
            android.graphics.Picture().apply {
                val c = beginRecording(layout.size.width, layout.size.height)
                androidx.compose.ui.graphics.drawscope.CanvasDrawScope().draw(
                    density, androidx.compose.ui.unit.LayoutDirection.Ltr, androidx.compose.ui.graphics.Canvas(c),
                    Size(layout.size.width.toFloat(), layout.size.height.toFloat()),
                ) { drawText(layout, Color(argb)) }
                endRecording()
            }
        }
        pictures = made; picturesFor = g; picturesColour = argb
        return made
    }
}
