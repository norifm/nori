package dev.nori.music.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.gestures.animateScrollBy
import kotlinx.coroutines.withContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.coroutineScope
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.runtime.mutableFloatStateOf
import dev.nori.music.ffi.model.LyricWord
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.data.key
import dev.nori.music.data.songKey
import dev.nori.music.data.wordsOf
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.of
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.look.CoverLook
import androidx.compose.ui.graphics.ColorProducer
import dev.nori.music.look.LyricsClock
import dev.nori.music.playback.starrable
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive

private fun ease(t: Float): Float = t.coerceIn(0f, 1f).let { it * it * (3f - 2f * it) }

/**
 * How far a sung word or syllable stands above its line, 0..1: it rises as it is sung (over at least the
 * core's `lyricsRiseMinMs`, so a quick syllable does not jump) and settles back over `lyricsSettleMs` once
 * it is done, so a finished line is flat again and nothing drops when the next line takes over.
 */
private fun lift(w: LyricWord, ms: Long): Float {
    if (ms <= w.startMs) return 0f
    val up = ease((ms - w.startMs).toFloat() / maxOf(w.endMs - w.startMs, stage.lyricsRiseMinMs))
    val down = if (ms <= w.endMs) 0f else ease((ms - w.endMs).toFloat() / stage.lyricsSettleMs)
    return up * (1f - down)
}

/** How much a held note glows, 0..1: only one held for `lyricsHeldMs` or more, gathering while it is held and fading after. */
private fun glow(w: LyricWord, ms: Long): Float {
    val held = w.endMs - w.startMs
    if (held < stage.lyricsHeldMs || ms <= w.startMs) return 0f
    return if (ms < w.endMs) ease((ms - w.startMs).toFloat() / held) else 1f - ease((ms - w.endMs).toFloat() / stage.lyricsGlowFadeMs)
}

@Composable
fun LyricsView(vm: PlayerViewModel, actions: ActionsViewModel, playing: Boolean, close: () -> Unit) {
    androidx.lifecycle.compose.LifecycleStartEffect(vm) { vm.lyricsView(true); onStopOrDispose { vm.lyricsView(false) } }
    val display = vm.lyrics.collectAsStateWithLifecycle().value
    val loaded = display.now
    val playerState by vm.state.collectAsStateWithLifecycle()
    // Only the words of the song on the page: an answer for any other song (the one before, handed over
    // as the panel opens, or still on its way out as the song changes) is the loader until the right
    // one comes.
    val current = playerState.current?.key
    val looking = loaded.songKey != current || loaded is dev.nori.music.ffi.lyrics.LyricsNow.Looking
    val settings: SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val shown = LocalPlayerShown.current
    // When the screen stays on is the core's (`lyrics_keep_screen_on`).
    if (prefs.lyricsKeepScreenOn && shown) {
        val view = LocalView.current
        val keptOn = LocalLyricsKeepOn.current
        DisposableEffect(playing) {
            view.keepScreenOn = dev.nori.music.ffi.look.keepsScreenOn(true, true, playing)
            keptOn.value = view.keepScreenOn
            onDispose { view.keepScreenOn = false; keptOn.value = false }
        }
    }
    Column(Modifier.fillMaxSize()) {
        // On its side the title, the heart and the menu stay in the controls' half, where they are in every
        // panel; a second copy here pushed the words down and moved the controls up when the lyrics opened.
        if (!LocalWide.current) LyricsHeader(vm, actions, playerState.current, close)
        // Loading, nothing found, or the words - each fades into the next rather than replacing it, the
        // words included: they rise out of the loader instead of appearing in one frame. A new song goes
        // back through the loader, so the last song's lyrics never sit on screen under the new title.
        val found = remember(loaded, current) { loaded.wordsOf(current) }
        // The perf build's watch hears which song's lyrics went up; no other build has a recorder.
        dev.nori.music.app.PerfHooks.recorder?.let { r -> LaunchedEffect(found) { if (found != null) current?.id?.let(r::lyricsShown) } }
        val phase: Any = found?.let { Words(current, it, display.joined ?: it.lyrics) } ?: when {
            looking -> LyricsPhase.LOADING
            loaded is dev.nori.music.ffi.lyrics.LyricsNow.Failed -> LyricsPhase.FAILED
            else -> LyricsPhase.NONE
        }
        // Where the words on screen are, so finer words for the same song take their place line for line.
        val anchor = remember(current) { LyricsAnchor() }
        FrameCrossfade(
            phase, LYRICS_FADE, Modifier.fillMaxSize().weight(1f),
            // The same words timed anew (the listener moved them) or lit in other steps (by the word, by the
            // syllable) are the same page, on a new clock.
            key = { p -> if (p is Words) Triple(p.song, p.found.source, p.found.lyrics.lines) else p },
            // The lyrics race put finer words up for the same song (timed by the word where they were
            // timed by the line): the same page, so they cross-fade in place, starting where the words
            // shown were, rather than going out and rising in from below as a new song's do.
            timesFor = { from, to -> if (from is Words && to is Words && from.song == to.song) LYRICS_SWAP else null },
        ) { p ->
            when (p) {
                // The words on their way out (a new song's, or its loader, took over) stay as they were
                // left: the playhead is the next song's now, and following it jumped them back to the
                // top in one frame while they faded.
                is Words -> LyricsBody(vm, p.drawn, p.song, playing, following = p == phase, anchor, seekable = playerState.offersSeek, mirrorSeek = playerState.mirrorSeek)
                // In the middle, where "No lyrics" would be: it is waiting, not a line of words yet.
                // The dots only come for a wait long enough to see: lyrics already kept arrive well
                // inside it, and a song change then goes from one song's words straight to the next's
                // instead of flashing the loader between them. They fade in, never appear.
                LyricsPhase.LOADING -> Box(Modifier.fillMaxSize(), Alignment.Center) {
                    // Nothing runs while the player is put away: the frames would be nobody's.
                    if (shown) {
                        // Counted in frames like the fades around it, so a slow frame cannot skip it.
                        var seen by remember { mutableFloatStateOf(0f) }
                        LaunchedEffect(Unit) {
                            delay(LOADER_AFTER_MS)
                            var last = withFrameNanos { it }
                            while (seen < 1f) {
                                val now = withFrameNanos { it }
                                seen = if (AppMotion.reduce) 1f else (seen + ((now - last) / 1e6f).coerceIn(0f, FADE_MAX_STEP_MS) / LOADER_FADE_MS).coerceAtMost(1f)
                                last = now
                            }
                        }
                        LoadingDots(Modifier.graphicsLayer { alpha = fadeEase(seen) }, dot = 9.dp)
                    }
                }
                else -> Box(Modifier.fillMaxSize(), Alignment.Center) {
                    val look = LocalLook.current
                    LookText(say.lyricsMissing(p == LyricsPhase.FAILED), { look.color(CoverLook.ON_VARIANT) }, style = androidx.compose.material3.LocalTextStyle.current)
                }
            }
        }
    }
}

private enum class LyricsPhase { LOADING, NONE, FAILED }

/** Lyrics to show, as found and as [drawn], and the song they are for: another song's words are another page. */
private data class Words(val song: dev.nori.music.ffi.model.ItemKey?, val found: dev.nori.music.data.FoundLyrics, val drawn: dev.nori.music.ffi.model.Lyrics)

/**
 * The words being followed on screen: their song, lines, list and lit line, kept by the body that follows
 * them. Finer words for the same song start from it, so the line on screen stays where it is.
 */
private class LyricsAnchor {
    // The listener's place survives better words arriving for this song.
    var browsing by mutableStateOf(false)
    var song: dev.nori.music.ffi.model.ItemKey? = null
    var lyrics: dev.nori.music.ffi.model.Lyrics? = null
    var list: androidx.compose.foundation.lazy.LazyListState? = null
    /**
     * The lit line's state itself, read when finer words come. A copy written by the body's SideEffect went
     * stale: the body does not recompose as the line changes (only its list and effects read it), so the
     * anchor kept the line lit when the words first went up, -1 for a song's first words.
     */
    var lit: androidx.compose.runtime.IntState? = null
    private val active: Int get() = lit?.intValue ?: -1

    /**
     * Where [lyrics] for [song] should start so that the line shown is where it was: the new line matching
     * the lit one (or the first on screen, when the lit one is scrolled away) and its place in pixels; null
     * when there is nothing to carry over (another song, nothing shown yet).
     */
    fun carry(song: dev.nori.music.ffi.model.ItemKey?, lyrics: dev.nori.music.ffi.model.Lyrics): Pair<Int, Int>? {
        val old = this.lyrics ?: return null
        val list = this.list ?: return null
        if (song == null || song != this.song || old === lyrics || lyrics.lines.isEmpty()) return null
        val seen = list.layoutInfo.visibleItemsInfo
        val ref = seen.firstOrNull { it.index == active } ?: seen.firstOrNull() ?: return null
        return matching(old, ref.index, lyrics) to ref.offset
    }

    /**
     * The line of [lyrics] for [song] standing for the one lit in the words followed, for their clock to
     * start on (`LyricsClock.land`); null when there is nothing to carry over (another song, nothing lit).
     */
    fun litLine(song: dev.nori.music.ffi.model.ItemKey?, lyrics: dev.nori.music.ffi.model.Lyrics): Int? {
        val old = this.lyrics ?: return null
        if (song == null || song != this.song || old === lyrics || lyrics.lines.isEmpty() || active !in old.lines.indices) return null
        return matching(old, active, lyrics)
    }

    /** Which new line stands for line [at] of [old] is the core's (nori_look::lyrics::matching_line). */
    private fun matching(old: dev.nori.music.ffi.model.Lyrics, at: Int, lyrics: dev.nori.music.ffi.model.Lyrics): Int {
        val starts = LongArray(old.lines.size) { old.lines[it].startMs }
        val next = LongArray(lyrics.lines.size) { lyrics.lines[it].startMs }
        return dev.nori.music.look.LyricsClock.matchingLine(starts, at, next, old.synced && lyrics.synced)
    }
}

/** A display frame as the core counts them for the sweep (a sixtieth of a second), and the leeway a frame's timing is given. */
private const val CORE_FRAME_NS = 16_666_667L
private const val FRAME_SLACK_NS = 2_000_000L

/** How long lyrics may take before the loader starts to show, and how long it then takes to fade in. */
private const val LOADER_AFTER_MS = 350L
private const val LOADER_FADE_MS = 300f

/** Loader, words and "No lyrics" into each other: the words leaving fade where they stand, the new ones rise in. */
private val LYRICS_FADE = FadeTimes(inMs = 380f, outMs = 200f, delayMs = 80f, riseMs = 420f)

/** Finer words for the same song over the ones shown: a plain cross-fade in place, the two together throughout. */
private val LYRICS_SWAP = FadeTimes(inMs = 320f, outMs = 320f)

/** The lyrics focused by a remote: their plate's share of ink, and how far it stands in from the panel's edges. */
private const val LYRICS_FOCUS_WASH = 0.07f
private val LYRICS_FOCUS_INSET = 16.dp

/** Where on a TV the line being sung rests: its top a little above the middle, so the line itself sits in it. */
private const val TV_REST = 0.45f

/** How far one press of the D-pad's Up or Down reads back or on: about a line. */
private val LINE_STEP = 64.dp

/** The header's title and thumbnail, from one song to the next, as the player page's title changes. */
private val HEADER_FADE = FadeTimes(inMs = 220f, outMs = 160f)


/** The words of one song, in time with it. */
@Composable
private fun LyricsBody(vm: PlayerViewModel, lyrics: dev.nori.music.ffi.model.Lyrics, song: dev.nori.music.ffi.model.ItemKey?, playing: Boolean, following: Boolean, anchor: LyricsAnchor, seekable: Boolean, mirrorSeek: Int) {
    val settings: SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val shown = LocalPlayerShown.current
    // Which line is lit, how long its change takes, how far the singing is and when to look again are all
    // the core's (crates/look/src/lyrics.rs); this only asks with the playhead and draws the answer.
    // Finer words for the same song (or the same ones timed again) start on the line that was lit, not a
    // line back while the song catches up with their timing (see LyricsAnchor.litLine).
    val clock = remember(lyrics) { LyricsClock(lyrics, vm.positionMs).also { c -> anchor.litLine(song, lyrics)?.let(c::land) } }
    DisposableEffect(clock) { onDispose { clock.close() } }
    var resumed by remember { mutableStateOf(false) }
    LifecycleResumeEffect(Unit) { resumed = true; onPauseOrDispose { resumed = false } }
    // Put away with the player is the same as paused: nothing to keep in step.
    val live = resumed && shown
    // An e-ink screen steps from line to line, a refresh each, and lights the line where the song is on a seek.
    val eink = LocalEinkScreen.current
    // The active line fills in word by word only when the listener wants it, the lyrics carry per-word
    // times and the screen is not e-ink, where every frame is paid for.
    val sweep = prefs.lyricsSweep && clock.sweeps && !eink
    // What is on screen, as the clock packed it: the line lit, its change and how far it is sung. Written
    // only when that changes; only the draw phase of the active line reads the sung part.
    var frame by remember(clock) { mutableLongStateOf(clock.shown()) }
    // The line lit and how long its change takes, written only when they change. Derived from [frame]
    // instead, every frame of a sweep made the composition check them again - a recomposition pass per
    // frame that found nothing to do, and on a phone the biggest part of the main thread's time.
    val lit = remember(clock) { mutableIntStateOf(LyricsClock.active(frame)) }
    val glide = remember(clock) { mutableIntStateOf(LyricsClock.glideMs(frame)) }
    val show: (Long) -> Unit = remember(clock) {
        { f ->
            frame = f
            LyricsClock.active(f).let { if (it != lit.intValue) lit.intValue = it }
            LyricsClock.glideMs(f).let { if (it != glide.intValue) glide.intValue = it }
        }
    }
    // Keyed on the clock, so on the next song this loop times the new lines, not the old. One call per
    // look: the clock says what to draw, whether it changed, and how long to sleep - a number of display
    // frames while sweeping, otherwise until the next line takes over; never, for words that are not timed.
    // The moment on screen and how far the lit line's backing vocals are sung, written with the frame:
    // the words' rise and glow are drawn for the moment, which moves while the fill stands still.
    var shownMs by remember(clock) { mutableLongStateOf(clock.shownMs()) }
    // The same moment outside the snapshot system: a line looks at it while drawing to see whether any of
    // its words still move, and only then reads [shownMs] and is redrawn as it changes.
    val lastMs = remember(clock) { longArrayOf(clock.shownMs()) }
    var backingSung by remember(clock) { mutableFloatStateOf(0f) }
    // The lines before the lit one still sung with it (two singers, a note held into the next line).
    var beside by remember(clock) { mutableIntStateOf(0) }
    // The sung line's islands (SungText), drawn again each time the loop writes what is sung.
    val pokes = remember(clock) { LinePokes() }
    val hasBacking = remember(lyrics) { lyrics.lines.any { it.backing.isNotEmpty() } }
    // Words rise and glow as they are sung unless movement is reduced; then there is only the fill.
    val lively = !AppMotion.reduce
    val seeking = if (eink) vm.pendingSeek.collectAsStateWithLifecycle().value else null
    LaunchedEffect(playing, live, sweep, lively, clock, following, eink, seeking, mirrorSeek) {
        if (!following) return@LaunchedEffect
        // Only this song's playhead: the player moves on a frame before the page does, and the next
        // song's first second read here put these words back before their first line - scrolled to
        // the top in one frame as they began to fade out.
        var step = clock.at(vm.positionIn(song) ?: return@LaunchedEffect, sweep, lively, force = true)
        if (dev.nori.music.app.traceLyrics) android.util.Log.d("norilyrics", "${android.os.SystemClock.uptimeMillis()} start shown=${clock.shownMs()} lit=${LyricsClock.active(step)} words=${lyrics.wordTimed}")
        show(LyricsClock.frame(step))
        shownMs = clock.atShownMs
        lastMs[0] = shownMs
        if (hasBacking) backingSung = clock.atBackingSung
        beside = clock.atHeld
        var drawnAt = 0L
        while ((playing || vm.placeRuns) && live && isActive) {
            val wait = LyricsClock.wait(step)
            if (wait == 0) break
            // Display frames while the fill moves; asleep between words and after a line is sung, when
            // nothing would be drawn anyway.
            // Counted in time as well as in frames: a frame is a sixtieth of a second to the core, and on a
            // 120 Hz screen counting display frames drew the sweep twice as often as it asked for - every
            // frame of the whole screen, the page's blur included, for as long as a line was sung.
            if (sweep && !LyricsClock.still(step)) {
                // Asleep until a millisecond before the step is due, rather than woken by every frame up to it.
                val due = drawnAt + wait * CORE_FRAME_NS - FRAME_SLACK_NS
                val sleepMs = (due - System.nanoTime()) / 1_000_000 - 1
                if (sleepMs > 0) delay(sleepMs)
                var now = withFrameNanos { it }
                while (now < due) now = withFrameNanos { it }
                drawnAt = now
            } else { delay(wait.toLong()); drawnAt = 0L }
            val read = vm.positionIn(song) ?: break
            step = clock.at(read, sweep, lively, force = false)
            if (dev.nori.music.app.traceLyrics) android.util.Log.d("norilyrics", "${android.os.SystemClock.uptimeMillis()} read=$read shown=${clock.shownMs()} mixing=${vm.mixing.value} player=${vm.playerPositionMs} lit=${LyricsClock.active(step)} words=${lyrics.wordTimed}")
            if (LyricsClock.redraw(step)) {
                show(LyricsClock.frame(step))
                shownMs = clock.atShownMs
                lastMs[0] = shownMs
                if (hasBacking) backingSung = clock.atBackingSung
                beside = clock.atHeld
                pokes.poke()
            }
        }
    }
    val active by lit
    // How long the change into the current line takes; the scroll and every line's fade use the same.
    val glideMs by glide

    // A size bigger on a TV, read from across the room.
    val style = when (prefs.lyricsSize + if (LocalTv.current) 1 else 0) {
        0 -> MaterialTheme.typography.titleMedium; 2 -> MaterialTheme.typography.headlineMedium; 3 -> MaterialTheme.typography.headlineLarge
        else -> MaterialTheme.typography.headlineSmall
    }
    // The page's colours, read while drawing: the player's page cross-fades under the words, and that
    // redraws them rather than recomposing the lyrics on every frame of it.
    val look = LocalLook.current
    val bright = remember(look) { ColorProducer { look.color(CoverLook.ON) } }
    val moment = remember(clock) { { shownMs } }
    val peek = remember(clock) { { lastMs[0] } }
    val translated = remember(look) { ColorProducer { look.color(CoverLook.ON_80) } }
    // Finer words for the same song start with the line that was on screen where it was (see LyricsAnchor):
    // asked for before the list is first measured, so its first frame is already there.
    val list = remember(song) {
        androidx.compose.foundation.lazy.LazyListState().also { l -> anchor.carry(song, lyrics)?.let { (i, y) -> l.requestScrollToItem(i, -y) } }
    }
    // The words being followed are the anchor for any finer ones that come for the song.
    if (following) androidx.compose.runtime.SideEffect { anchor.song = song; anchor.lyrics = lyrics; anchor.list = list; anchor.lit = lit }
    // Whether the song is a duet at all: only then does either side keep a lane clear.
    val duet = remember(lyrics) { lyrics.lines.any { it.voice.toInt() == 1 } }
    // In an island of its own: a glide from line to line moves every line, and drawn in the window each of
    // its frames was a frame of the whole screen; apart, it is a frame of the lyrics alone.
    // A remote's D-pad stops on the words as one thing, here in the window: the island is a view of its own, and a
    // line focused inside it found nothing else to move to (the controls are in the window), so only Back got
    // out. Center resumes following from the words themselves.
    var returning by remember(song) { mutableStateOf(false) }
    fun browse() {
        returning = false
        anchor.browsing = true
    }
    fun resume() {
        returning = true
        anchor.browsing = false
    }
    // A wheel or drag detaches the viewport. The clock's own glides must never do so.
    val manual = remember(anchor) {
        object : NestedScrollConnection {
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput && consumed.y != 0f) browse()
                return Offset.Zero
            }
        }
    }
    val keyScope = rememberCoroutineScope()
    val keyFocus = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val keyFocused by keyFocus.collectIsFocusedAsState()
    val plateInk = MaterialTheme.colorScheme.onSurface
    val step = with(LocalDensity.current) { LINE_STEP.toPx() }
    val keys = Modifier
        .onKeyEvent { e ->
            if (lyrics.synced && anchor.browsing && (e.key == Key.DirectionCenter || e.key == Key.Enter)) {
                if (e.type == KeyEventType.KeyUp) resume()
                return@onKeyEvent true
            }
            val up = e.key == Key.DirectionUp
            if (!up && e.key != Key.DirectionDown) return@onKeyEvent false
            if (!(if (up) list.canScrollBackward else (!lyrics.synced || anchor.browsing) && list.canScrollForward)) return@onKeyEvent false
            if (e.type == KeyEventType.KeyDown) {
                browse()
                keyScope.launch { list.animateScrollBy(if (up) -step else step) }
            }
            true
        }
        // Focused, the words stand on a faint plate set in from the screen's edges: the wash a button takes greyed
        // every line, and an edge round the whole panel ran along the screen's own.
        .then(if (keyFocused) Modifier.drawBehind {
            val inset = LYRICS_FOCUS_INSET.toPx()
            drawRoundRect(
                plateInk, alpha = LYRICS_FOCUS_WASH,
                topLeft = androidx.compose.ui.geometry.Offset(inset, inset),
                size = androidx.compose.ui.geometry.Size(size.width - 2 * inset, size.height - 2 * inset),
                cornerRadius = androidx.compose.ui.geometry.CornerRadius(Radius.card.toPx()),
            )
        } else Modifier)
        .focusable(interactionSource = keyFocus)
    IslandContent(Modifier.fillMaxSize().then(keys)) { BoxWithConstraints(Modifier.fillMaxSize()) {
        // The line being sung rests a third of the way down, on a TV read from across the room in the middle,
        // and the list glides there, and to a new rest when the panel's height changes, with a measured
        // ease, slow enough to follow with the eye, the way Apple's lyrics move: animateScrollToItem's
        // default spring is done in two or three frames over one line's distance, a teleport. A line that is not on screen at
        // all (a seek, the first line after opening) is still jumped to: gliding past a whole song's
        // worth of words is not a transition, it is a wait.
        val rest = with(LocalDensity.current) { (if (LocalTv.current) maxHeight * TV_REST else maxHeight / 3).roundToPx() }
        val plain = AppMotion.reduce
        if (lyrics.synced && anchor.browsing && following && live) {
            val dragging by list.interactionSource.collectIsDraggedAsState()
            if (!dragging && !list.isScrollInProgress) LaunchedEffect(list) {
                delay(stage.lyricsReadingMs)
                resume()
            }
        }
        // A new song gets its own list. Untimed words never have a playback position to scroll to.
        LaunchedEffect(active, plain, lyrics, anchor.browsing, rest) {
            // The outgoing page sees the next song's fresh anchor while it fades.
            if (!following || !lyrics.synced || anchor.browsing) return@LaunchedEffect
            if (active < 0) {
                returning = false
                list.scrollToItem(0)
                return@LaunchedEffect
            }
            // Once the last line is over the clock lights none (`active` is one past it): the page stays on
            // that line while it dims with the rest.
            val line = minOf(active, lyrics.lines.size - 1)
            // Not measured yet (the words have only just come): look after the first measure, which is
            // where finer words for the same song were put, rather than jumping from nowhere.
            if (list.layoutInfo.visibleItemsInfo.isEmpty()) withFrameNanos { }
            val here = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == line }
            if (returning) {
                returning = false
                if (plain) list.scrollToItem(line, -rest) else list.animateScrollToItem(line, -rest)
                return@LaunchedEffect
            }
            if (plain || here == null) { list.scrollToItem(line, -rest); return@LaunchedEffect }
            // scrollToItem(active, -rest) would leave the line at offset `rest`; glide by the difference.
            val distance = (here.offset - rest).toFloat()
            if (kotlin.math.abs(distance) < 1f) return@LaunchedEffect
            list.animateScrollBy(distance, androidx.compose.animation.core.tween(glideMs, easing = LyricEase))
        }
        // The words fade out towards both ends of the panel by becoming transparent, not by having a
        // colour painted over them. The page behind is the cover's blur and varies across the width;
        // any colour laid on top to hide the words ends on one flat value, and where that flat value
        // meets the blur below it there is a dead straight line - measured on a phone at the exact
        // bottom edge of this panel. A mask paints nothing, so there is nothing to meet anything.
        // Where the mask leaves the words whole, in the window: only there may the sung line be drawn apart.
        val unmasked = remember { android.graphics.Rect() }
        LazyColumn(
            state = list,
            contentPadding = PaddingValues(start = 20.dp, end = 20.dp, top = 8.dp, bottom = maxHeight / 2),
            modifier = Modifier.remoteRestores().nestedScroll(manual)
                .onGloballyPositioned { c ->
                    val b = c.boundsInWindow()
                    val whole = stage.lyricsMask.filter { it.alpha >= 1f }
                    if (whole.isEmpty()) unmasked.setEmpty()
                    else unmasked.set(b.left.toInt(), (b.top + b.height * whole.first().at).toInt(), b.right.toInt(), (b.top + b.height * whole.last().at).toInt())
                }
                .graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
                .drawWithCache {
                  // Gone by the source label at the bottom, so the two never sit on each other. The
                  // stops are the core's (`nori_look::sleeve::LYRICS_MASK`); one brush per size, which a
                  // scroll does not change.
                  val mask = alphaGradient(stage.lyricsMask, Color.Black, 0f, size.height)
                  val at = androidx.compose.ui.geometry.Offset(-1f, -1f)
                  val area = androidx.compose.ui.geometry.Size(size.width + 2f, size.height + 2f)
                  onDrawWithContent {
                    drawContent()
                    // Drawn a pixel beyond the panel on every side, with the gradient still anchored to
                    // the panel's own height. The layer is clipped to whole pixels and the mask was not,
                    // so the last fractional row came through unmasked: a hairline of the tops of the
                    // letters below, between the source label and the seek bar, which is what was
                    // peeking out of the "1 px gap". Past the last stop the brush stays transparent, so
                    // the extra row erases rather than paints.
                    drawRect(mask, topLeft = at, size = area, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn)
                  }
                },
        ) {
            itemsIndexed(lyrics.lines, key = { i, _ -> i }) { i, line ->
                // In a duet the other voice sings from the right, and each side leaves a lane clear on the
                // far side, so two singers read as a conversation rather than as one column.
                val right = line.voice.toInt() == 1
                val align = if (right) TextAlign.End else TextAlign.Start
                Column(
                    // A tap only: no line is a stop for the D-pad (see the keys above).
                    Modifier.fillMaxWidth().focusProperties { canFocus = false }
                        .clickable(enabled = lyrics.synced && seekable) {
                            clock.tap(i)?.let {
                                anchor.browsing = false
                                vm.seekTo(it)
                                show(clock.shown())
                                shownMs = clock.shownMs()
                                beside = 0
                            }
                        }
                        .padding(vertical = 8.dp)
                        .padding(start = if (duet && right) DUET_LANE else 0.dp, end = if (duet && !right) DUET_LANE else 0.dp),
                    horizontalAlignment = if (right) Alignment.End else Alignment.Start,
                ) {
                    val weight = if (line.background) FontWeight.Normal else FontWeight.SemiBold
                    // Every line owns its brightness and always moves it *from wherever it is now*
                    // towards what it should be. An earlier version drove all lines from one shared
                    // old-line/new-line blend, and when the next line arrived before a blend had
                    // finished it restarted from a line two changes back - one frame of the wrong
                    // line fully lit. Nothing here can jump: a change mid-way just turns it round.
                    // How lit each line is, by where the singing is, is the core's; asked over JNI when the
                    // line being sung changes, not per frame.
                    val with = LyricsClock.isHeld(beside, i, active)
                    val target = remember(lyrics.synced, i, active, with) { if (with) 1f else LyricsClock.strength(lyrics.synced, i, active) }
                    val strength = remember { Animatable(target) }
                    LaunchedEffect(target, plain) {
                        if (plain) strength.snapTo(target)
                        else strength.animateTo(target, androidx.compose.animation.core.tween(glideMs, easing = LyricEase))
                    }
                    // Read in the draw phase: a fading line redraws, it does not recompose.
                    val level = remember(strength) { { strength.value } }
                    // How far the line and its backing vocals were last drawn sung, kept once it is no longer
                    // the line sung: a finished line dims from exactly how it was left. Filling the rest of it
                    // in first was the one-frame jump of a nearly sung line to fully lit.
                    val held = remember(lyrics) { FloatArray(2) }
                    val sungNow = sweep && i == active
                    val sungBeside = sweep && with
                    val sings = sungNow || sungBeside
                    // A line left before its last word was done (the next one takes over half a change
                    // early) fills the rest in over that change rather than staying part lit as it dims:
                    // a line that has been sung is sung to its end, and never in one frame.
                    val rest = remember(lyrics) { Array(2) { Animatable(-1f) } }
                    LaunchedEffect(sings, lyrics) {
                        if (sings) { rest.forEach { it.snapTo(-1f) }; return@LaunchedEffect }
                        if (!sweep) return@LaunchedEffect
                        coroutineScope {
                            for ((k, full) in listOf(line.text.length.toFloat(), line.backing.length.toFloat()).withIndex()) {
                                val from = held[k]
                                if (from <= 0f || from >= full) continue
                                launch {
                                    rest[k].snapTo(from)
                                    // Done in the first third of the change, so the line is seen whole before it dims.
                                    if (plain) rest[k].snapTo(full) else rest[k].animateTo(full, androidx.compose.animation.core.tween(glideMs / 3, easing = LyricEase))
                                    held[k] = full
                                }
                            }
                        }
                    }
                    // The line being sung, standing where it rests and as bright as it will be, is drawn by
                    // an island of its own (SungText): its sweep repaints the line, not the screen.
                    val apart = sungNow && !anchor.browsing && !list.isScrollInProgress && !strength.isRunning
                    when {
                        !lyrics.synced -> LookText(line.text, bright, style = style, textAlign = align)
                        else -> SungText(
                            line.text, if (sweep) line.words else emptyList(), style.copy(fontWeight = weight), bright, align, sweep && lively, level,
                            when {
                                sungNow -> { { LyricsClock.sung(frame).also { held[0] = it } } }
                                // The moment is read for the redraw; what is sung there stands in the clock's view.
                                sungBeside -> { { shownMs; clock.atHeldSung(active - i, false).also { held[0] = it } } }
                                sweep -> { { rest[0].value.takeIf { it >= 0f } ?: held[0] } }
                                // Timed by the line only: the line lit is lit whole.
                                else -> WHOLE
                            },
                            moment, peek, apart = apart, pokes = pokes, within = unmasked,
                        )
                    }
                    // Backing vocals sung over the line: smaller, under it, lit as they are sung, the way Apple
                    // sets them. Kept inside the line, so the light never leaves the lead singer.
                    if (line.backing.isNotEmpty()) {
                        val backingStyle = style.copy(fontSize = style.fontSize * BACKING_SIZE, fontWeight = FontWeight.Normal)
                        if (lyrics.synced) {
                            SungText(
                                line.backing, if (sweep) line.backingWords else emptyList(), backingStyle, translated, align, sweep && lively, level,
                                when {
                                    sungNow -> { { backingSung.also { held[1] = it } } }
                                    sungBeside -> { { shownMs; clock.atHeldSung(active - i, true).also { held[1] = it } } }
                                    sweep -> { { rest[1].value.takeIf { it >= 0f } ?: held[1] } }
                                    else -> WHOLE
                                },
                                moment, peek, Modifier.padding(top = 2.dp), apart = apart, pokes = pokes, within = unmasked,
                            )
                        } else {
                            LookText(line.backing, translated, style = backingStyle, textAlign = align, modifier = Modifier.padding(top = 2.dp))
                        }
                    }
                    // The translation follows its line's fade rather than switching on the moment the line
                    // is reached - otherwise it lit up a frame ahead of the words above it.
                    if (prefs.lyricsTranslation) line.translation?.let {
                        LookText(it, translated, style = MaterialTheme.typography.bodyMedium, textAlign = align, modifier = Modifier.graphicsLayer { alpha = strength.value })
                    }
                }
            }
        }
        if (lyrics.synced && anchor.browsing) {
            PillButton(
                say.followLyrics, null, ::resume,
                Modifier.align(Alignment.BottomCenter).padding(bottom = 8.dp).focusProperties { canFocus = false },
                prominent = true,
            )
        }
    } }
}

/**
 * Apple's lyrics header: a small rounded thumbnail with the title beside it, so the words get the
 * whole middle of the screen instead of fighting the title block for it.
 */
@Composable
private fun LyricsHeader(vm: PlayerViewModel, actions: ActionsViewModel, song: dev.nori.music.ffi.model.Song?, close: () -> Unit) {
    val menu = LocalPlayerMenu.current
    val seal by vm.seal.collectAsStateWithLifecycle()
    Row(
        Modifier.fillMaxWidth().padding(start = 20.dp, end = 12.dp, top = 4.dp, bottom = 8.dp),
        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
    ) {
        // The cover and the title go back to the artwork, as the song playing does in the queue; the seal and
        // the menu beside them are their own buttons.
        Row(Modifier.weight(1f).clickable(onClick = close), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
            // The player is put away from here as well as from the artwork, and the cover has to have
            // somewhere to fly from: this thumbnail is it. Measured only with the sheet fully open, so the
            // rectangle is in the sheet's own coordinates and does not move while the sheet does.
            val sheet = LocalPlayerSheet.current
            Box(
                Modifier.onGloballyPositioned { if (sheet.progress.value >= 0.999f) sheet.panelCover = it.boundsInRoot() }
                    // While it is in flight it is the flying copy that is drawn, not this one - whether the
                    // flight is the sheet's, out of the now playing bar, or the panel's, out of the sleeve.
                    .graphicsLayer { alpha = if (!sheet.panelFlight && (sheet.progress.value >= 1f || sheet.miniCover == Rect.Zero)) 1f else 0f },
            ) {
                // Another album's cover cross-fades in: one already kept in memory was drawn at once, and one
                // still to come left the old picture for an empty plate in one frame.
                FrameCrossfade(song?.coverArt, HEADER_FADE) { art -> Cover(vm.cover(art, CoverSize.ROW), 64.dp, radius = 9.dp) }
            }
            androidx.compose.runtime.DisposableEffect(sheet) { onDispose { sheet.panelCover = androidx.compose.ui.geometry.Rect.Zero } }
            // The title and artist change with the song, cross-faded as the player page's are: swapped in
            // one frame, the new title sat over the last song's words for the frames before they faded.
            FrameCrossfade(song, HEADER_FADE, Modifier.weight(1f), key = { it?.id }) { s ->
                Column(Modifier.fillMaxWidth()) {
                    val look = LocalLook.current
                    LookText(
                        s?.title ?: "", { look.color(CoverLook.ON) }, Modifier.readable(), style = MaterialTheme.typography.titleMedium,
                        maxLines = 1, softWrap = false, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                    )
                    LookText(
                        s?.artist ?: "", { look.color(CoverLook.ON_60) }, style = MaterialTheme.typography.bodySmall,
                        maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                    )
                }
            }
        }
        song?.let { s ->
            val starred = seal.of(s)
            // A jam guest's seal would be the host's.
            val tap = LocalSealTap.current
            NoiseTitleButton(vm)
            if (LocalRules.current.stars && s.starrable) TitleButton(if (starred) Kanji.Sealed else Kanji.Seal, say.favourite, starred, rememberStamp()) { tap(s, !starred) }
            TitleButton(Iconoir.MoreHoriz, say.more, false) { menu(s) }
        }
    }
}

/** A text laid out once, with the outline of each sung piece and its box, so drawing a frame makes nothing new. */
private class Laid(val layout: TextLayoutResult, val pieces: Array<Path>) {
    val boxes: Array<Rect> = Array(pieces.size) { pieces[it].getBounds() }
    private val n = layout.layoutInput.text.length
    /** Each character's row, and where the fill stands at its start and at its end, asked of the layout once, the first time the line is sung. */
    val row by lazy(LazyThreadSafetyMode.NONE) { IntArray(n) { layout.getLineForOffset(it) } }
    val from by lazy(LazyThreadSafetyMode.NONE) { FloatArray(n) { layout.getHorizontalPosition(it, true) } }
    val to by lazy(LazyThreadSafetyMode.NONE) { FloatArray(n) { i -> if (i + 1 < n && row[i + 1] == row[i]) layout.getHorizontalPosition(i + 1, true) else layout.getLineRight(row[i]) } }
    val rtl by lazy(LazyThreadSafetyMode.NONE) { BooleanArray(n) { layout.getParagraphDirection(it) == ResolvedTextDirection.Rtl } }
}

/**
 * The brushes a sung text is drawn with, made once and moved rather than made again: the fill's soft edge
 * (a gradient [FEATHER] wide, slid to where the singing is), a held note's light (a round gradient,
 * scaled to the word) and the glow under the sung words. Each is made again only when its colour changes,
 * which while a line is sung it does not.
 */
private class Brushes(private val feather: Float, private val blur: Float) {
    private val move = android.graphics.Matrix()
    private var edgeColour = 0
    private var edgeRtl = false
    private var edge: android.graphics.LinearGradient? = null
    private var edgeBrush: Brush? = null
    private var lightColour = 0
    private var light: android.graphics.RadialGradient? = null
    private var lightBrush: Brush? = null
    private var glowColour = 0
    private var glow: Shadow? = null
    private var awayColour = 0
    private var awayBy = 0f
    private var glowAway: Shadow? = null

    /** [glow] set [by] pixels to the right of its text: the glow alone, from text drawn that far to the left. */
    fun glowAway(colour: Color, by: Float): Shadow {
        val c = colour.toArgb()
        return glowAway?.takeIf { c == awayColour && by == awayBy }
            ?: Shadow(colour, androidx.compose.ui.geometry.Offset(by, 0f), blur).also { glowAway = it; awayColour = c; awayBy = by }
    }

    /** Bright before [x] and clear after it (the other way round for right-to-left), softly in between. */
    fun edge(colour: Color, x: Float, rtl: Boolean): Brush {
        val c = colour.toArgb()
        val s = edge?.takeIf { c == edgeColour && rtl == edgeRtl } ?: run {
            val clear = c and 0x00FFFFFF
            android.graphics.LinearGradient(-feather / 2f, 0f, feather / 2f, 0f, if (rtl) clear else c, if (rtl) c else clear, android.graphics.Shader.TileMode.CLAMP)
                .also { edge = it; edgeColour = c; edgeRtl = rtl; edgeBrush = ShaderBrush(it) }
        }
        move.setTranslate(x, 0f)
        s.setLocalMatrix(move)
        return edgeBrush ?: ShaderBrush(s)
    }

    /** A soft round light of [colour], [r] across from its middle at ([cx], [cy]). */
    fun light(colour: Color, cx: Float, cy: Float, r: Float): Brush {
        val c = colour.toArgb()
        val s = light?.takeIf { c == lightColour } ?: run {
            android.graphics.RadialGradient(0f, 0f, 1f, c, c and 0x00FFFFFF, android.graphics.Shader.TileMode.CLAMP)
                .also { light = it; lightColour = c; lightBrush = ShaderBrush(it) }
        }
        move.setScale(r, r)
        move.postTranslate(cx, cy)
        s.setLocalMatrix(move)
        return lightBrush ?: ShaderBrush(s)
    }

    /**
     * The sung words' glow: their own shape, blurred, in [colour]. A shadow colour that is not opaque keeps
     * its own alpha, and drawn with the fill's soft edge it follows that edge, so the glow gathers behind
     * the singing rather than running ahead of it.
     */
    fun glow(colour: Color): Shadow {
        val c = colour.toArgb()
        return glow?.takeIf { c == glowColour } ?: Shadow(colour, androidx.compose.ui.geometry.Offset.Zero, blur).also { glow = it; glowColour = c }
    }
}

/**
 * Timed text lit as it is sung - a line, or its backing vocals - the way Apple's lyrics are. [level] is how
 * lit the line is (the core's strength, moving between lines): sung words are that bright and glow softly,
 * unsung ones no brighter than the core's `lyricsUnsung`, so the line being sung is white where it has
 * been sung, a dimmer white ahead, and the other lines dimmer still. As a line stops being sung it keeps
 * its fill and dims as a whole, and the next one brightens the same way: nothing about either changes in
 * one frame. [sung] is how far the singing is (a UTF-16 offset with a fraction; past the end for a line lit
 * whole), with an edge that fades over [FEATHER] instead of cutting through the letter.
 *
 * When [lively], each word or syllable rises a little as it is sung and settles once it is done, and a
 * held note swells slightly and glows while it is held, all at the moment [ms]; [peek] is the same moment
 * read without being watched, so a line whose words are all still does not redraw as the moment moves.
 * Everything is read in the draw phase, so a frame redraws this one text and recomposes nothing. A piece
 * at rest is drawn with the rest of the text; only the ones moving are drawn on their own, clipped to
 * their letters, so a line costs a draw or two more a frame while it is sung and none once it is still.
 */
@Composable
private fun SungText(
    text: String, words: List<LyricWord>, style: TextStyle, bright: ColorProducer, align: TextAlign,
    lively: Boolean, level: () -> Float, sung: () -> Float, ms: () -> Long, peek: () -> Long, modifier: Modifier = Modifier,
    apart: Boolean = false, pokes: LinePokes? = null, within: android.graphics.Rect? = null,
) {
    val density = LocalDensity.current
    val direction = androidx.compose.ui.platform.LocalLayoutDirection.current
    val d = remember(text, words, density) {
        SungDraw(words, Brushes(with(density) { FEATHER.toPx() }, with(density) { SUNG_GLOW.toPx() }), with(density) { RISE.toPx() }, with(density) { GLOW_SPREAD.toPx() })
    }
    d.bright = bright; d.level = level; d.sung = sung; d.ms = ms; d.peek = peek; d.lively = lively
    // Apart, the same drawing on the island's own canvas, through Compose's: the same pixels, and nothing
    // the loop writes is read here, so Compose repaints nothing as the line is sung.
    val drawing = remember(d) {
        IslandDrawing { canvas, w, h ->
            androidx.compose.ui.graphics.drawscope.CanvasDrawScope().draw(density, direction, androidx.compose.ui.graphics.Canvas(canvas), androidx.compose.ui.geometry.Size(w.toFloat(), h.toFloat())) { drawSungText(d) }
            -1L
        }
    }
    val margin = with(density) { (GLOW_SPREAD + RISE + 4.dp).roundToPx() }
    val slot = rememberIsland(drawing, wanted = apart, overPage = false, margin = margin, within = within)
    if (pokes != null) DisposableEffect(pokes, slot) { pokes.add(slot); onDispose { pokes.remove(slot) } }
    LookText(
        text, bright, style = style, textAlign = align,
        onTextLayout = { l ->
            val n = text.length
            d.laid = Laid(l, Array(words.size) { k -> words[k].start.toInt().coerceIn(0, n).let { from -> l.getPathForRange(from, words[k].end.toInt().coerceIn(from, n)) } })
            slot.poke()
        },
        modifier = modifier.island(slot).drawWithContent {
            if (slot.handOff()) return@drawWithContent
            drawSungText(d)
        },
    )
}

/** What a [SungText] is drawn from, wherever it is drawn: its layout, its words, and what it reads as it draws. */
private class SungDraw(val words: List<LyricWord>, val brushes: Brushes, val rise: Float, val spread: Float) {
    var laid: Laid? = null
    var bright: ColorProducer = ColorProducer { Color.Unspecified }
    var level: () -> Float = { 0f }
    var sung: () -> Float = { 0f }
    var ms: () -> Long = { 0L }
    var peek: () -> Long = { 0L }
    var lively = false
    /** The pieces moving on this frame, gathered into one outline the rest of the text is drawn around. */
    val moving = Path()
}

/** The lyric lines' islands, drawn again together each time what is sung moves on. */
private class LinePokes {
    private val slots = ArrayList<IslandSlot>(2)
    fun add(slot: IslandSlot) { slots.add(slot) }
    fun remove(slot: IslandSlot) { slots.remove(slot) }
    fun poke() { for (i in slots.indices) slots[i].poke() }
}

/** One frame of a [SungText]; see there. */
private fun DrawScope.drawSungText(t: SungDraw) {
    // Laid out before it is drawn; nothing is drawn in the colour the plain text would have.
    val d = t.laid ?: return
    val words = t.words
    val brushes = t.brushes
    val spread = t.spread
    val colour = t.bright()
    val s = t.level()
    // Unsung words at the lower of the line's strength and the core's; sung ones drawn over them,
    // as much as it takes for the two together to come to the line's strength.
    val low = minOf(s, stage.lyricsUnsung)
    val over = if (s > low) (s - low) / (1f - low) else 0f
    val base = colour.copy(alpha = colour.alpha * low)
    val lit = colour.copy(alpha = colour.alpha * over)
    // Only a line lit above its unsung words asks how far it is sung.
    val at = if (over > 0f) t.sung() else 0f
    val shine = if (over > 0f) brushes.glow(colour.copy(alpha = colour.alpha * SUNG_GLOW_ALPHA * over)) else null
    if (!t.lively || words.isEmpty() || !stirring(words, t.peek())) {
        drawSung(d, at, base, lit, shine, spread, brushes)
        return
    }
    val now = t.ms()
    val moving = t.moving
    moving.reset()
    var k = 0
    while (k < words.size) {
        if (lift(words[k], now) > 0f || glow(words[k], now) > 0f) moving.addPath(d.pieces[k])
        k++
    }
    // The glow first, for the whole line and unclipped: the pieces are boxes, not the letters'
    // outlines (getPathForRange gives boxes), and a glow clipped to them stopped in a straight
    // edge round every word that moved. A shadow colour that is not opaque keeps its own alpha,
    // so it is drawn on its own, from text set outside the layer with its shadow set back. Still
    // one blurred draw a frame.
    // The letters after it say Shadow.None, not null: null keeps the text paint's last shadow,
    // which is how the box-clipped copies of the glow came to be drawn at all.
    if (over > 0f) {
        val away = size.width + spread * 4f
        drawSung(d, at, Color.Transparent, lit, brushes.glowAway(colour.copy(alpha = colour.alpha * SUNG_GLOW_ALPHA * over), away), spread, brushes, away)
    }
    clipPath(moving, ClipOp.Difference) { drawSung(d, at, base, lit, Shadow.None, spread, brushes) }
    // Each moving piece on its own, moved as it is sung, clipped to the piece in its own moved
    // space, so it carries its letters and nothing of its neighbours'.
    k = 0
    while (k < words.size) {
        val w = words[k]
        val up = lift(w, now)
        val g = glow(w, now)
        if (up > 0f || g > 0f) {
            val piece = d.pieces[k]
            val box = d.boxes[k]
            withTransform({
                translate(0f, -up * t.rise)
                if (g > 0f) scale(1f + SWELL * g, 1f + SWELL * g, box.center)
            }) {
                if (g > 0f) halo(box, g, lit, spread, brushes)
                clipPath(piece) { drawSung(d, at, base, lit, Shadow.None, spread, brushes) }
            }
        }
        k++
    }
}

/** Whether any of [words] rises, settles or glows at [ms]. */
private fun stirring(words: List<LyricWord>, ms: Long): Boolean {
    var k = 0
    while (k < words.size) {
        if (lift(words[k], ms) > 0f || glow(words[k], ms) > 0f) return true
        k++
    }
    return false
}

/**
 * [l] in [base], and in [lit] over it as far as [at] (a UTF-16 offset with a fraction), with [glow] under
 * the lit part. The rows above are lit whole; on the row being sung the light fades out over the feather
 * centred on where the singing is, which is what makes a fill look sung rather than wiped. A right-to-left
 * row fades the other way. The clips reach [spread] past the text where nothing else is, so the glow is
 * not cut off at the line's edges.
 */
private fun DrawScope.drawSung(d: Laid, at: Float, base: Color, lit: Color, glow: Shadow?, spread: Float, brushes: Brushes, away: Float = 0f) {
    // [away]: only the glow is wanted. The text is drawn that far to the left, out of the layer, and its
    // shadow is set back by as much (see Brushes.glowAway), so what lands here is the glow and no letters.
    if (away > 0f) {
        withTransform({ translate(-away, 0f) }) { drawSungAt(d, at, Color.Transparent, lit, glow, spread, brushes, away) }
        return
    }
    drawSungAt(d, at, base, lit, glow, spread, brushes, 0f)
}

/** [drawSung] with its clips moved [clipDx] to the right: where a glow set back from its text lands. */
private fun DrawScope.drawSungAt(d: Laid, at: Float, base: Color, lit: Color, glow: Shadow?, spread: Float, brushes: Brushes, clipDx: Float) {
    val l = d.layout
    if (base.alpha > 0f) drawText(l, color = base, shadow = Shadow.None)
    val n = l.layoutInput.text.length
    if (lit.alpha <= 0f || at <= 0f || n == 0) return
    if (at >= n) {
        // Clipped like the partly sung rows: drawn for its glow alone, set [clipDx] away, an unclipped line
        // put its letters where the line itself is not (on screen for a duet's right-hand line).
        clipRect(clipDx - spread, -spread, clipDx + size.width + spread, size.height + spread) { drawText(l, color = lit, shadow = glow) }
        return
    }
    val index = at.toInt().coerceIn(0, n - 1)
    val row = d.row[index]
    val from = d.from[index]
    val to = d.to[index]
    val x = from + (to - from) * (at - index)
    val top = l.getLineTop(row)
    if (row > 0) clipRect(clipDx - spread, -spread, clipDx + size.width + spread, top) { drawText(l, color = lit, shadow = glow) }
    val rtl = d.rtl[index]
    val bottom = if (row == l.lineCount - 1) size.height + spread else l.getLineBottom(row)
    // The edge is made opaque and faded by the draw's alpha, so a line dimming does not make it again.
    clipRect(clipDx - spread, if (row == 0) -spread else top, clipDx + size.width + spread, bottom) {
        drawText(l, brush = brushes.edge(lit.copy(alpha = 1f), x, rtl), alpha = lit.alpha, shadow = glow)
    }
}

/**
 * A held note's light: a soft oval of the text's own colour under the word, wider than it is tall, so the
 * word seems to glow without its letters being cut by the clip that draws them.
 */
private fun DrawScope.halo(box: Rect, g: Float, colour: Color, spread: Float, brushes: Brushes) {
    val r = box.height / 2f + spread / 2f
    val sx = ((box.width + spread * 2f) / (r * 2f)).coerceAtLeast(1f)
    withTransform({ scale(sx, 1f, box.center) }) {
        drawCircle(brushes.light(colour, box.center.x, box.center.y, r), radius = r, center = box.center, alpha = GLOW_ALPHA * g)
    }
}

/** The glow under sung words: how far it blurs, and how strong it is on a line fully lit. */
private val SUNG_GLOW = 7.dp
private const val SUNG_GLOW_ALPHA = 0.5f

/** How far a line timed by the line only is sung once it is lit: all of it. */
private val WHOLE: () -> Float = { Float.MAX_VALUE }

/** How wide the soft edge of the fill is. */
private val FEATHER = 24.dp

/** How far a word rises as it is sung. */
private val RISE = 2.dp

/** How much a held note swells at its brightest. */
private const val SWELL = 0.04f

/** How strong a held note's light is at its middle, and how far past the word it reaches. */
private const val GLOW_ALPHA = 0.22f
private val GLOW_SPREAD = 14.dp

/** Backing vocals, under their line: this much of its size. */
private const val BACKING_SIZE = 0.72f

/** In a duet, the lane each side leaves clear on the far side. */
private val DUET_LANE = 48.dp

/** Ease in and out, soft at both ends, the curve iOS uses for its own scrolling transitions. */
private val LyricEase = androidx.compose.animation.core.CubicBezierEasing(0.25f, 0.1f, 0.25f, 1f)

