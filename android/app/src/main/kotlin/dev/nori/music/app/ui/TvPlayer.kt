package dev.nori.music.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.draw.clip
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalRippleConfiguration
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.foundation.focusable
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.derivedStateOf
import androidx.compose.ui.layout.layout
import kotlin.math.roundToInt
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ColorProducer
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.R
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.of
import dev.nori.music.look.CoverLook
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

/**
 * The player on a TV, laid out for a remote across the room rather than a thumb: the artist's picture (their
 * page's cover) fills the screen, or the song's cover stands large where there is none; the lyrics or the queue
 * take that room when asked for. Along the bottom, what plays, the seek bar and one row of controls: the ones
 * pressed most on the left (previous, play, next, the seal, the lyrics), the rest on the right (where it plays,
 * the queue, more). While the music plays they step aside after [TV_IDLE_MS] without a press, and the next press
 * only brings them back.
 */
@Composable
internal fun TvPlayer(
    vm: PlayerViewModel, actions: ActionsViewModel, state: dev.nori.music.playback.PlayerState,
    panel: Panel, choose: (Panel) -> Unit, onMix: (() -> Unit)?, mixPanel: @Composable () -> Unit,
) {
    val seal by vm.seal.collectAsStateWithLifecycle()
    val sheet = LocalPlayerSheet.current
    val playerMenu = LocalPlayerMenu.current
    val radio = state.radio
    LaunchedEffect(sheet.panelAsked) {
        val asked = sheet.panelAsked ?: return@LaunchedEffect
        sheet.panelAsked = null
        if (asked != panel) choose(asked)
    }
    // Back from the lyrics or the queue goes to the picture, and from there puts the player away.
    BackHandler(enabled = panel != Panel.ART && sheet.isOpen) { choose(Panel.ART) }

    val song = state.current
    val coverUrl = vm.cover(song?.coverArt, CoverSize.FULL)
    // Behind it all the artist's picture, or the cover where the artist has none: the cover only once that answer
    // is in, so one picture never swaps for another under the eye.
    val artist by remember(song?.artistId, song?.source) { vm.artistCoverArt(song).map(::ArtistArt) }.collectAsStateWithLifecycle(null)
    val backdrop = artist?.let { vm.cover(it.coverArt, CoverSize.FULL) ?: coverUrl }
    val tint = if (LocalPapers.current.coversTint) rememberCoverTint(vm.cover(song?.coverArt, CoverSize.ROW)) else null

    // The controls step aside while the music plays on the picture or the lyrics and nobody presses anything.
    var pressed by remember { mutableLongStateOf(0L) }
    var idle by remember { mutableStateOf(false) }
    LaunchedEffect(pressed, state.playing, panel, sheet.isOpen) {
        idle = false
        if (!state.playing || panel == Panel.QUEUE || panel == Panel.MIX || !sheet.isOpen) return@LaunchedEffect
        delay(TV_IDLE_MS)
        idle = true
    }
    val fade = animateFloatAsState(if (idle) 0f else 1f, tween(if (AppMotion.reduce) 0 else CONTROLS_FADE_MS), label = "tv controls")
    val shown by fade
    val gone by remember { derivedStateOf { fade.value == 0f } }
    // The seek bar fades with the rest, and goes under the queue's sheet, drawn among them rather than by its own
    // view (Islands), which stands over the whole window.
    val moving by remember { derivedStateOf { fade.value > 0f && fade.value < 1f } }
    HoldIslands(moving || panel == Panel.QUEUE)
    // The press that brings the controls back does nothing else; the key's release goes with it.
    var swallowed by remember { mutableStateOf<Key?>(null) }
    // While they are gone the player itself holds the remote's focus, and gives it to play when they are back.
    val rest = remember { FocusRequester() }
    var woken by remember { mutableStateOf(false) }
    LaunchedEffect(gone) { if (gone) rest.take() }
    LaunchedEffect(woken) {
        if (!woken) return@LaunchedEffect
        snapshotFlow { shown > 0f }.first { it }
        withFrameNanos { }
        sheet.play.take()
        woken = false
    }
    // Back is not a key the player sees on Android 13 and later, so restore focus on panel changes.
    // The Mix button can disappear with its plan. Return to Play in that case.
    val lyricsButton = remember { FocusRequester() }
    val queueButton = remember { FocusRequester() }
    var shownPanel by remember { mutableStateOf(panel) }
    LaunchedEffect(panel) {
        val was = shownPanel
        shownPanel = panel
        if (panel != Panel.ART || was == Panel.ART) return@LaunchedEffect
        snapshotFlow { shown > 0f }.first { it }
        withFrameNanos { }
        when (was) {
            Panel.QUEUE -> queueButton
            Panel.MIX -> sheet.play
            else -> lyricsButton
        }.take()
    }

    TintedTheme(tint?.palette) {
        val look = LocalLook.current
        val page = MaterialTheme.colorScheme.background
        val ink = ColorProducer { look.color(CoverLook.ON) }
        Box(
            Modifier.fillMaxSize()
                .graphicsLayer {
                    val at = sheet.offset()
                    translationX = at.x
                    translationY = at.y
                    alpha = (sheet.progress.value / 0.1f).coerceIn(0f, 1f)
                }
                .drawBehind { drawRect(page) }
                .onPreviewKeyEvent { e ->
                    when (e.type) {
                        KeyEventType.KeyDown -> {
                            val wakes = idle && e.key != Key.Back
                            pressed = android.os.SystemClock.uptimeMillis()
                            if (wakes) { swallowed = e.key; idle = false; woken = true }
                            wakes
                        }
                        KeyEventType.KeyUp -> (swallowed == e.key).also { if (it) swallowed = null }
                        else -> false
                    }
                }
                .focusRequester(rest).focusable(),
        ) {
            if (backdrop != null) Cover(backdrop, 0.dp, Modifier.fillMaxSize(), radius = 0.dp, plate = false)
            // On artwork the song stays at the bottom. Keep the gradient behind it as the controls sink.
            val keepSong = panel == Panel.ART || panel == Panel.MIX
            val under by animateFloatAsState(if (panel == Panel.ART) 0f else 1f, tween(if (AppMotion.reduce) 0 else CONTROLS_FADE_MS), label = "tv dim")
            Box(
                Modifier.fillMaxSize().drawBehind {
                    drawRect(page.copy(alpha = 0.2f + 0.6f * under))
                    val shade = if (keepSong) 1f else shown
                    val shift = if (keepSong) 1f - shown else 0f
                    drawRect(Brush.verticalGradient(
                        (0.4f + 0.22f * shift) to page.copy(alpha = 0f),
                        (0.72f + 0.12f * shift) to page.copy(alpha = 0.8f * shade),
                        1f to page.copy(alpha = 0.95f * shade),
                    ))
                },
            )
            Column(Modifier.fillMaxSize().padding(top = 36.dp, bottom = 28.dp)) {
                Box(Modifier.weight(1f).fillMaxWidth().padding(horizontal = TV_EDGE)) {
                    this@Column.AnimatedVisibility(panel == Panel.MIX, enter = AppMotion.appear(), exit = AppMotion.vanish()) {
                        Box(Modifier.fillMaxSize().background(page)) { mixPanel() }
                    }
                    this@Column.AnimatedVisibility(panel == Panel.LYRICS, enter = AppMotion.appear(), exit = AppMotion.vanish()) {
                        Box(Modifier.fillMaxSize().widthIn(max = 900.dp)) { LyricsView(vm, actions, state.advancing) { choose(Panel.ART) } }
                    }
                }
                // The song moves down with the collapsing controls. Lyrics get the full height at rest.
                if (keepSong) NowPlayingLine(state, coverUrl)
                if (!gone) Column(
                    Modifier.layout { measurable, constraints ->
                        val p = measurable.measure(constraints)
                        layout(p.width, (p.height * shown).roundToInt()) { p.place(0, 0) }
                    }.graphicsLayer { alpha = shown },
                ) {
                    if (!keepSong) {
                        Spacer(Modifier.size(20.dp))
                        NowPlayingLine(state, coverUrl)
                    }
                    // Down from the seek bar lands on play, not on whichever glyph sits under its middle.
                    // The bar keeps its line [PLAYER_GUTTER] in from its own edges, and that line ends at the others'.
                    Box(Modifier.padding(horizontal = TV_EDGE - PLAYER_GUTTER).then(if (state.offersPlayPause || state.guestAudio != null) Modifier.focusProperties { down = sheet.play } else Modifier)) {
                        if (radio) LookText(
                            say.playerLive, { look.color(CoverLook.ACCENT) },
                            Modifier.padding(horizontal = PLAYER_GUTTER, vertical = 12.dp),
                            style = MaterialTheme.typography.labelLarge,
                        ) else SeekBar(vm, state.advancing, state.durationMs, seekable = state.offersSeek, mixOpen = panel == Panel.MIX, onMix = onMix)
                    }
                    CompositionLocalProvider(LocalRippleConfiguration provides FocusDrawnApart) {
                        // Out by a glyph's inset in its target, so the first and last glyphs end where the bar does.
                        Row(Modifier.fillMaxWidth().padding(start = TV_EDGE - GLYPH_INSET, end = TV_EDGE - GLYPH_INSET, top = 6.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                            if (state.offersSkip) TvButton(Iconoir.RewindSolid, say.previous, 34.dp, ink) { vm.previous() }
                            val play = Modifier.remoteFocus().size(64.dp).focusRequester(sheet.play)
                            val audio = state.guestAudio
                            if (audio != null) JamAudioButton(audio, 52.dp, ink, play)
                            else if (state.offersPlayPause) IconButton(vm::toggle, play) {
                                PlayPauseGlyph(state.playing, state.buffering, 52.dp, 22.dp, ink)
                            }
                            if (audio == dev.nori.music.ffi.JamAudio.MUTED) LookText(words(dev.nori.music.app.R.string.jam_listen_here), ink, style = MaterialTheme.typography.labelLarge)
                            if (state.offersSkip) TvButton(Iconoir.ForwardSolid, say.next, 34.dp, ink) { vm.next() }
                            song?.takeIf { LocalRules.current.stars && state.starrable }?.let { s ->
                                val starred = seal.of(s)
                                val tap = LocalSealTap.current
                                TvButton(if (starred) Kanji.Sealed else Kanji.Seal, say.favourite, 28.dp, { look.color(if (starred) CoverLook.ACCENT else CoverLook.ON) }) { tap(s, !starred) }
                            }
                            PanelButton(Iconoir.QuoteMessage, say.lyrics, panel == Panel.LYRICS, enabled = !radio, lower = 2.dp, modifier = Modifier.remoteFocus().focusRequester(lyricsButton)) { choose(Panel.LYRICS) }
                            Spacer(Modifier.weight(1f))
                            OutputChoice(vm, Modifier.remoteFocus())
                            PanelButton(Iconoir.Playlist, say.queue, panel == Panel.QUEUE, modifier = Modifier.remoteFocus().focusRequester(queueButton)) { choose(Panel.QUEUE) }
                            song?.let { s -> TvButton(Iconoir.MoreHoriz, say.more, 28.dp, ink) { playerMenu(s) } }
                        }
                    }
                }
            }
            // The queue stands as a sheet along the right, top to bottom, over the rest, the remote kept in it until Back.
            AnimatedVisibility(
                panel == Panel.QUEUE, Modifier.align(Alignment.CenterEnd),
                enter = slideInHorizontally(AppMotion.move()) { it } + fadeIn(AppMotion.fadeIn()),
                exit = slideOutHorizontally(AppMotion.move()) { it } + fadeOut(AppMotion.fadeOut()),
            ) {
                val inside = remember { FocusRequester() }
                LaunchedEffect(Unit) { withFrameNanos { }; inside.take() }
                val shape = RoundedCornerShape(Radius.sheet)
                Box(
                    Modifier.fillMaxHeight().width(TV_QUEUE_WIDTH).padding(TV_SHEET_OFF)
                        .clip(shape).background(MaterialTheme.colorScheme.surface).border(hairlineBorder(), shape)
                        .padding(top = 12.dp)
                        .focusRequester(inside).focusProperties { onExit = { if (panel == Panel.QUEUE) cancelFocusChange() } }.focusGroup(),
                ) { Queue(vm, actions, TV_SHEET_PAD) { choose(Panel.ART) } }
            }
        }
    }
}

/** What plays: its cover small, its title, artist and album, and on a live stream, which has no seek bar, a line on what holds it up. */
@Composable
private fun NowPlayingLine(state: dev.nori.music.playback.PlayerState, coverUrl: String?) {
    val look = LocalLook.current
    val meta = remember(state.current) { playerTitleMeta(state.current) }
    Row(Modifier.fillMaxWidth().padding(start = TV_EDGE, end = TV_EDGE, bottom = 6.dp), Arrangement.spacedBy(20.dp), Alignment.CenterVertically) {
        Cover(coverUrl, 72.dp, radius = Radius.tile)
        Column(Modifier.weight(1f)) {
            LookText(
                meta.title, { look.color(CoverLook.ON) },
                style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 28.sp)),
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            // Shown, never a way there: a remote stopping on them only lengthens the way to the controls.
            LookText(meta.artist, { look.color(CoverLook.ON_60) }, style = MaterialTheme.typography.titleMedium.copy(fontSize = 17.sp), maxLines = 1, overflow = TextOverflow.Ellipsis)
            LookText(meta.album, { look.color(CoverLook.ON_45) }, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp), maxLines = 1, overflow = TextOverflow.Ellipsis)
            // The seek bar's times say an error or a wait; a live stream has none, so it says them here.
            val holdUp = if (state.radio) state.error?.let(say::playbackError) ?: if (state.bridging) say.bridging else if (state.waiting) say.waitingForServer else null else null
            if (holdUp != null) LookText(holdUp, { look.color(CoverLook.ON_55) }, style = MaterialTheme.typography.bodySmall)
        }
    }
}

/** One of the player's glyphs as a remote reaches it: [size] in a 56 dp target that wears its focus as a plate. */
@Composable
private fun TvButton(icon: ImageVector, label: String, size: Dp, tint: ColorProducer, onClick: () -> Unit) {
    IconButton(onClick, Modifier.remoteFocus().size(56.dp)) { LookIcon(icon, label, Modifier.size(size), tint) }
}

/** How long the controls stay without a press while the music plays. */
private const val TV_IDLE_MS = 5_000L

/** How long the controls take to step aside and come back. */
private const val CONTROLS_FADE_MS = 400

/** The room kept from the screen's edges, the TV's own overscan included. */
private val TV_EDGE = 48.dp

/** How far a glyph sits in from its target's edge. */
private val GLYPH_INSET = 11.dp
/** The queue's sheet: its width, and how far it stands off the screen's edges. */
private val TV_QUEUE_WIDTH = 560.dp
private val TV_SHEET_OFF = 24.dp
private val TV_SHEET_PAD = 16.dp

/** The artist's picture once the answer is in: [coverArt] null when the artist has none. */
private class ArtistArt(val coverArt: String?)
