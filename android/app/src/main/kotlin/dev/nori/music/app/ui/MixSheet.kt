package dev.nori.music.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.IconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.queue.MixAnalysis
import dev.nori.music.ffi.queue.MixKey
import dev.nori.music.ffi.queue.MixLane
import dev.nori.music.ffi.queue.MixMove
import dev.nori.music.ffi.queue.MixPage
import dev.nori.music.ffi.queue.MixView
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

private val outgoingInk = Color(0xffff98af)
private val incomingInk = Color(0xff79d8ec)
private val volumeInk = Color(0xfff2f4ff)
private val bassInk = Color(0xffffca59)
private val filterInk = Color(0xff85e3b2)
private val chartPaper = Color(0xff18181b)
private fun cueInk(move: MixMove) = when (move) {
    MixMove.BASS_SWAP, MixMove.HANDOFF -> bassInk
    MixMove.BLEND -> volumeInk
    else -> filterInk
}

private fun mixTime(ms: Int): String {
    val tenths = (ms + 50) / 100
    return "${tenths / 600}:${(tenths / 10 % 60).toString().padStart(2, '0')}.${tenths % 10}"
}

// A seek or skip can briefly clear the plan before the next pair arrives.
private const val MIX_GONE_MS = 1_000L

@Composable
internal fun FollowPlayerMix(
    actions: ActionsViewModel, state: dev.nori.music.playback.PlayerState, available: Boolean,
    show: (ActionsViewModel.SongMix?) -> Unit,
) {
    val mixing by actions.mixing.collectAsStateWithLifecycle()
    val marks by actions.mixMarks.collectAsStateWithLifecycle()
    val seeking by actions.pendingSeek.collectAsStateWithLifecycle()
    val update by rememberUpdatedState(show)
    LaunchedEffect(available, state.index, state.origin, state.queue, state.order, state.repeat, mixing, marks, seeking == null) {
        if (!available) {
            update(null)
            return@LaunchedEffect
        }
        if (seeking != null) return@LaunchedEffect
        val next = actions.mixView(null)?.takeIf { it.screen.mix != null }
        if (next == null) kotlinx.coroutines.delay(MIX_GONE_MS)
        update(next)
    }
}

/** The mix and its analysis. Without [close] it stands in the full player, which already shows the song and its seek bar. */
@Composable
internal fun MixSheet(
    shown: ActionsViewModel.SongMix, actions: ActionsViewModel, state: dev.nori.music.playback.PlayerState,
    close: (() -> Unit)?,
) {
    val screen = shown.screen
    val view = screen.mix
    val scheme = MaterialTheme.colorScheme
    val hasFacts = view != null && (view.outgoing.analysis != null || view.incoming.analysis != null)
    val live = screen.page == MixPage.LIVE
    // Keep manual inspection through takeover, but follow a new live pair
    // even if its preview was zoomed in or showing the comparison.
    var comparing by rememberKept(view?.fromSeq, view?.toSeq, live) { screen.page == MixPage.ANALYSIS }
    val scroll = rememberScrollState()
    val zoomed = rememberKept(view?.fromSeq, view?.toSeq, view?.durationMs, live) { false }
    val player: dev.nori.music.app.vm.PlayerViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    var inspect by rememberKept<Int?>(view?.fromSeq, view?.toSeq, view?.durationMs, live) { null }
    Column(if (close == null) Modifier else Modifier.windowInsetsPadding(gestureBarRoom)) {
        Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter), verticalAlignment = Alignment.CenterVertically) {
            Text(if (comparing) say.mixAnalysis else say.automix, Modifier.weight(1f),
                style = titled(MaterialTheme.typography.titleLarge), fontWeight = FontWeight.SemiBold)
            if (view != null && (comparing || hasFacts)) TextAction(if (comparing) say.seeMix else say.mixAnalysis, { comparing = !comparing })
            if (close != null) IconButton(onClick = close) { Icon(Iconoir.Xmark, say.close, Modifier.size(22.dp)) }
        }
        LaunchedEffect(comparing, live, view?.fromSeq ?: screen.seq, view?.toSeq) { scroll.scrollTo(0) }
        Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(scroll, overscrollEffect = null)) {
            val here = state.index == shown.index && state.playingOn == null && !state.jamGuest && state.onAir == null
            if (close != null && (view == null || comparing)) {
                Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = Space.tight),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.row)) {
                    Cover(actions.cover(screen.song.coverArt, CoverSize.ROW), 44.dp, mark = screen.song.source)
                    Column(Modifier.weight(1f)) {
                        Text(screen.song.title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(screen.song.artist, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    Column(horizontalAlignment = Alignment.End) {
                        screen.analysis?.key?.let { Text(it.label(), style = MaterialTheme.typography.titleSmall, color = scheme.onSurface) }
                        screen.analysis?.bpm?.let { Text("${it.roundToInt()} BPM", style = MaterialTheme.typography.labelMedium, color = scheme.onSurfaceVariant) }
                    }
                }
                key(screen.seq) {
                    SeekBar(player, state.advancing && here, state.durationMs, here && state.offersSeek && state.durationMs > 0,
                        waveform = screen.waveform, onScrub = { inspect = null })
                }
                if (screen.waveform.isEmpty()) Text(say.noWaveform, Modifier.padding(horizontal = Space.gutter),
                    style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
            }
            if (view == null) {
                Text(say.noTransition, Modifier.padding(Space.gutter), style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant)
                screen.analysis?.let { AnalysisTable(it, null) }
            } else if (comparing) {
                if (hasFacts) {
                    Spacer(Modifier.height(Space.row))
                    AnalysisTable(view.outgoing.analysis, view)
                }
            } else key(view.fromSeq, view.toSeq) {
                Transition(view, live, state.advancing && !state.buffering,
                    state.playingOn == null && !state.jamGuest && state.onAir == null && state.offersSeek, player, actions, zoomed, inspect) { inspect = it }
            }
            Spacer(Modifier.height(Space.row))
        }
    }
}

private fun MixKey.label() = "$note · $camelot" + if (tentative) "?" else ""

@Composable
private fun AnalysisTable(first: MixAnalysis?, view: MixView?) {
    val second = view?.incoming?.analysis
    val pair = view != null
    val locale = androidx.compose.ui.platform.LocalConfiguration.current.locales[0]
    fun decimal(n: Number) = String.format(locale, "%.1f", n.toDouble())

    @Composable
    fun fact(label: String, a: String?, b: String?, barA: Int? = null, barB: Int? = null, key: Boolean = false) {
        if (a == null && b == null) return
        Row(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = Space.tight),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.tight)) {
            @Composable
            fun value(text: String?, percent: Int?, color: Color, right: Boolean) {
                val align = if (right) TextAlign.End else TextAlign.Start
                Column(Modifier.weight(1f)) {
                    Text(text ?: "—", Modifier.fillMaxWidth(), textAlign = align,
                        style = if (key) MaterialTheme.typography.titleMedium else MaterialTheme.typography.labelLarge,
                        color = if (key) color else volumeInk)
                    if (percent != null) Spacer(Modifier.fillMaxWidth().padding(top = 3.dp).height(3.dp).clip(PillShape).drawBehind {
                        drawRect(color.copy(alpha = .16f))
                        val w = size.width * percent / 100f
                        drawRect(color, Offset(if (right) size.width - w else 0f, 0f), size.copy(width = w))
                    })
                }
            }
            if (pair) value(a, barA, outgoingInk, false)
            Text(label, Modifier.weight(if (pair) 1.65f else 1.5f),
                textAlign = if (pair) TextAlign.Center else TextAlign.Start,
                color = volumeInk.copy(alpha = .75f), style = MaterialTheme.typography.bodySmall)
            if (pair) value(b, barB, incomingInk, true) else value(a, barA, incomingInk, true)
        }
    }

    Column(Modifier.padding(horizontal = SHEET_SIDE).clip(TileShape).background(chartPaper).padding(vertical = Space.tight)) {
        if (view != null) Row(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = Space.tight),
            horizontalArrangement = Arrangement.spacedBy(Space.row)) {
            Text(view.outgoing.song.title, Modifier.weight(1f), color = outgoingInk, style = MaterialTheme.typography.titleSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(view.incoming.song.title, Modifier.weight(1f), color = incomingInk, style = MaterialTheme.typography.titleSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.End)
        }
        fact(say.mixMusicalKey, first?.key?.label(), second?.key?.label(), key = true)
        if (second?.shiftedKey != null) fact(say.mixShiftedKey, first?.key?.label(), second.shiftedKey?.label(), key = true)
        fun percent(n: Int?) = n?.let { "$it%" }
        fact(say.mixKeyConfidence, percent(first?.key?.confidence), percent(second?.key?.confidence),
            first?.key?.confidence, second?.key?.confidence)
        fact(say.mixTempo, first?.bpm?.let { "${decimal(it)} BPM" }, second?.bpm?.let { "${decimal(it)} BPM" })
        fact(say.mixTempoConfidence, percent(first?.tempoConfidence), percent(second?.tempoConfidence),
            first?.tempoConfidence, second?.tempoConfidence)
        fact(say.mixMeter, first?.beatsPerBar?.toString(), second?.beatsPerBar?.toString())
        fact(say.mixIntegrated, first?.lufs?.let { "${decimal(it)} LUFS" }, second?.lufs?.let { "${decimal(it)} LUFS" })
        fact(say.mixIntroEnd, first?.introEndMs?.let(::mixTime), second?.introEndMs?.let(::mixTime))
        fact(say.mixDrop, first?.dropMs?.let(::mixTime), second?.dropMs?.let(::mixTime))
        fact(say.mixFirstVocal, first?.firstVocalMs?.let(::mixTime), second?.firstVocalMs?.let(::mixTime))
        fact(say.mixLastVocal, first?.lastVocalMs?.let(::mixTime), second?.lastVocalMs?.let(::mixTime))
        fact(say.mixOutroStart, first?.outroStartMs?.let(::mixTime), second?.outroStartMs?.let(::mixTime))
    }
}

@Composable
private fun Transition(
    view: MixView, mixing: Boolean, advancing: Boolean, seekable: Boolean,
    player: dev.nori.music.app.vm.PlayerViewModel, actions: ActionsViewModel,
    zoomed: MutableState<Boolean>, inspect: Int?, select: (Int?) -> Unit,
) {
    var detail by zoomed
    val follow = inspect == null && mixing
    val reduced = AppMotion.reduce
    val clock = remember(view, follow, advancing, reduced) {
        when {
            !follow -> kotlinx.coroutines.flow.emptyFlow()
            advancing -> actions.mixPosition(view, reduced)
            else -> actions.mixPosition(view, reduced).take(1)
        }
    }
    val live = clock.collectAsStateWithLifecycle(0)
    val position = rememberUpdatedState(inspect)
    val seeking by player.pendingSeek.collectAsStateWithLifecycle()
    // Where the outgoing song is without a live mix: in its solo part, or paused or just sent into the overlap.
    // Once the player has left that song, the head stays until the next pair is here.
    val before = remember(view, mixing, inspect, advancing, seeking) {
        kotlinx.coroutines.flow.flow {
            val song = ItemKey(view.outgoing.song.source, view.outgoing.song.id)
            if (!mixing && inspect == null) do {
                (seeking ?: player.positionIn(song))?.let { emit(it) }
                if (advancing) kotlinx.coroutines.delay(500)
            } while (advancing)
        }
    }.collectAsStateWithLifecycle(remember { player.positionIn(ItemKey(view.outgoing.song.source, view.outgoing.song.id)) ?: 0L })
    val at = remember(view, live, mixing) {
        { (position.value ?: if (mixing) live.value else (before.value - view.startMs).coerceIn(0L, view.durationMs.toLong()).toInt()).coerceIn(0, view.durationMs) }
    }
    val zoom by animateFloatAsState(if (detail) (view.durationMs / 8800f).coerceIn(1f, 10f) else .5f, AppMotion.move(), label = "Mix zoom")
    val scope = rememberCoroutineScope()
    val inMix by rememberUpdatedState(mixing)
    val clockNow by rememberUpdatedState(at)
    // Where a seek asked to go. The head waits there until the player arrives.
    var landing by remember { mutableStateOf<Float?>(null) }
    var seek by remember { mutableStateOf<kotlinx.coroutines.Job?>(null) }
    val scheme = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = SHEET_SIDE).heightIn(min = 44.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.tight)) {
        Text(if (follow) say.mixing else say.mixPreview, style = MaterialTheme.typography.titleSmall, color = if (follow) scheme.primary else scheme.onSurface)
        MixTime(at, view.durationMs)
        Spacer(Modifier.weight(1f))
        if (mixing && !follow) Text(say.followMix, Modifier.clickable { select(null) }.padding(vertical = Space.row),
            color = scheme.primary, style = MaterialTheme.typography.labelMedium)
        IconButton(onClick = { detail = !detail }) {
            Box(contentAlignment = Alignment.Center) {
                Icon(Iconoir.Search, if (detail) say.fullMix else say.zoomMix, Modifier.size(22.dp))
                Icon(if (detail) Iconoir.Minus else Iconoir.Plus, null, Modifier.offset((-2).dp, (-2).dp).size(11.dp))
            }
        }
    }
    Column(Modifier.padding(horizontal = SHEET_SIDE).clip(TileShape).background(chartPaper)) {
        Deck(view.outgoing, outgoingInk, at, view.durationMs)
        MixGraph(view, zoom, at, seekable, {
            if (mixing || position.value != null || before.value >= view.startMs) at().toFloat() / view.durationMs
            else (before.value.toFloat() / view.startMs - 1f) / 2f
        }, landing) { fraction ->
            select(null)
            landing = fraction
            seek?.cancel()
            seek = scope.launch {
                val to = actions.seekMix(view, fraction).await()
                if (to != null) kotlinx.coroutines.withTimeoutOrNull(5_000) {
                    // The incoming song brings its own pair, and a new graph with it.
                    if (to != view.fromIndex.toInt()) kotlinx.coroutines.awaitCancellation()
                    actions.mixPlayer.first { it.index == to }
                    player.pendingSeek.first { it == null }
                    val aim = (fraction * 2 - .5f) * view.durationMs
                    snapshotFlow { !inMix || kotlin.math.abs(clockNow() - aim) < 1500 }.first { it }
                }
                landing = null
            }
        }
        Deck(view.incoming, incomingInk, at, view.durationMs)
        Row(Modifier.fillMaxWidth().background(Color.White.copy(alpha = .05f)).padding(vertical = Space.tight),
            horizontalArrangement = Arrangement.spacedBy(Space.row, Alignment.CenterHorizontally)) {
            Legend(say.mixVolume, volumeInk)
            if (view.outgoing.bass.isNotEmpty()) Legend(say.mixBass, bassInk)
            if (view.outgoing.filter.isNotEmpty() || view.incoming.filter.isNotEmpty()) Legend(say.filter, filterInk)
        }
    }
    Spacer(Modifier.height(Space.row))
    GroupCard {
        view.cues.forEachIndexed { index, cue ->
            val (title, info) = say.mixMove(cue.action)
            val chosen by remember(view, at, mixing, inspect != null) {
                val end = if (cue.endMs > cue.atMs) cue.endMs else view.cues.firstOrNull { it.atMs > cue.atMs }?.atMs ?: Int.MAX_VALUE
                derivedStateOf { (mixing || position.value != null) && at() in cue.atMs until end }
            }
            val hz = when {
                cue.fromHz == null -> ""
                cue.fromHz == cue.toHz -> " · ${cue.fromHz} Hz"
                else -> " · ${cue.fromHz} → ${cue.toHz} Hz"
            }
            Row(Modifier.fillMaxWidth().background(if (chosen) scheme.primary.copy(alpha = .09f) else Color.Transparent)
                .clickable { landing = null; select(cue.atMs); detail = true }.padding(horizontal = GROUP_INSET, vertical = Space.row),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.row)) {
                Box(Modifier.size(24.dp).background(cueInk(cue.action), PillShape), contentAlignment = Alignment.Center) {
                    Text(('A' + index).toString(), color = chartPaper, style = MaterialTheme.typography.labelLarge)
                }
                Column(Modifier.weight(1f)) {
                    Text(title + hz, style = MaterialTheme.typography.titleSmall, color = if (chosen) scheme.primary else scheme.onSurface)
                    Text(info, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                }
                Column(horizontalAlignment = Alignment.End) {
                    Text(mixTime(cue.atMs), style = MaterialTheme.typography.labelMedium)
                    if (cue.endMs > cue.atMs) Text("– " + mixTime(cue.endMs), style = MaterialTheme.typography.labelSmall, color = scheme.onSurfaceVariant)
                }
            }
        }
    }
}

@Composable
private fun MixTime(at: () -> Int, length: Int) {
    val tenth by remember(at) { derivedStateOf { (at() + 50) / 100 } }
    Text(mixTime(tenth * 100) + " / " + mixTime(length), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun Deck(lane: MixLane, tint: Color, at: () -> Int, length: Int) {
    val reading by remember(lane, at, length) {
        derivedStateOf { lane.readings.getOrNull((at().toFloat() / length * lane.readings.lastIndex).roundToInt()) }
    }
    Row(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = Space.tight),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.tight)) {
        Text(lane.song.title, Modifier.weight(1f), color = tint, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        (lane.analysis?.shiftedKey ?: lane.analysis?.key)?.let { key ->
            Text(key.label(), Modifier.background(tint.copy(alpha = .14f), PillShape).padding(horizontal = 6.dp, vertical = 2.dp),
                color = tint, style = MaterialTheme.typography.labelMedium)
        }
        if (lane.bpm > 0) Text("${lane.bpm} BPM", color = volumeInk.copy(alpha = .75f), style = MaterialTheme.typography.labelMedium)
        Text(reading?.gainDb?.let { "$it dB" } ?: "−∞ dB", Modifier.width(46.dp),
            textAlign = TextAlign.End, color = tint, style = MaterialTheme.typography.labelMedium)
        Text(reading?.songMs?.let(::mixTime) ?: "—", Modifier.widthIn(min = 46.dp),
            textAlign = TextAlign.End, color = volumeInk, style = MaterialTheme.typography.labelMedium)
    }
}

@Composable
private fun Legend(label: String, ink: Color) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        Spacer(Modifier.size(14.dp, 2.dp).background(ink, PillShape))
        Text(label, color = volumeInk, style = MaterialTheme.typography.labelMedium)
    }
}

// Keep the paths while the playhead moves. Each side is drawn on the same time axis.
@Composable
private fun MixGraph(view: MixView, zoom: Float, at: () -> Int, seekable: Boolean, playhead: () -> Float, landing: Float?, seek: (Float) -> Unit) {
    val height = (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp * .235f).dp.coerceIn(140.dp, 222.dp)
    val markers = remember(view) { FloatArray(view.cues.size) { Float.NaN } }
    val onSeek by rememberUpdatedState(seek)
    var held by remember { mutableStateOf<Float?>(null) }
    LaunchedEffect(seekable) { if (!seekable) held = null }
    var origin by remember { mutableFloatStateOf(0f) }
    fun left() = if (zoom < 1f) (zoom - 1f) / 2f else (at().toFloat() / view.durationMs * zoom - .5f).coerceIn(0f, zoom - 1f)
    // Read through the gesture: a mix beginning or a new measurement must not take it from under the finger.
    val edge by rememberUpdatedState(::left)
    val target by rememberUpdatedState { x: Float -> (.25f + (origin + x) / (2f * zoom)).coerceIn(0f, 1f) }
    Box(Modifier.fillMaxWidth().height(height)
        .pointerInput(seekable) {
            if (seekable) detectTapGestures { origin = edge(); onSeek(target(it.x / size.width)) }
        }.pointerInput(seekable) {
            if (seekable) detectHorizontalDragGestures(
                onDragStart = { origin = edge(); held = target(it.x / size.width) },
                onDragEnd = { held?.let(onSeek); held = null },
                onDragCancel = { held = null },
            ) { change, _ -> held = target(change.position.x / size.width) }
        }.drawWithCache {
            val w = size.width * zoom
            val h = size.height
            val plots = mutableListOf<Triple<Path, Color, Boolean>>()
            fun drawLane(lane: MixLane, mid: Float, base: Color, light: Color) {
                fun path(data: ByteArray, ink: Color, amplitude: Float, shift: Float = 0f, wave: Boolean = false, start: Float = 0f, span: Float = 1f) {
                    if (data.size < 2) return
                    val p = Path()
                    val step = w * span / data.lastIndex
                    fun y(i: Int) = (data[i].toInt() and 255) * amplitude * h / 255f
                    val axis = (mid + shift) * h
                    var open = false
                    for (i in data.indices) {
                        if (data === lane.filter && data[i].toInt() == 0) { open = false; continue }
                        if (open) p.lineTo(start * w + i * step, axis - y(i)) else p.moveTo(start * w + i * step, axis - y(i))
                        open = true
                    }
                    if (wave) {
                        for (i in data.indices.reversed()) p.lineTo(start * w + i * step, axis + y(i))
                        p.close()
                    }
                    plots.add(Triple(p, ink, wave))
                }
                path(lane.solo, light, .18f, wave = true, start = if (mid < .5f) -.5f else 1f, span = .5f)
                path(lane.source, light.copy(alpha = .19f), .195f, wave = true)
                path(lane.wave, base, .195f, wave = true)
                path(lane.upper, light, .155f, wave = true)
                path(lane.volume, volumeInk, .35f, .155f)
                path(lane.bass, bassInk, .38f, .19f)
                path(lane.filter, filterInk, .32f, .14f)
            }
            drawLane(view.outgoing, .24f, Color(0xffc24764), outgoingInk)
            drawLane(view.incoming, .76f, Color(0xff248caa), incomingInk)
            val text = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                textSize = 12.dp.toPx(); textAlign = android.graphics.Paint.Align.CENTER
                typeface = android.graphics.Typeface.DEFAULT_BOLD
                color = android.graphics.Color.BLACK
            }
            val stroke = Stroke(1.6.dp.toPx())
            val outline = Stroke(3.dp.toPx())
            val letters = view.cues.indices.map { ('A' + it).toString() }
            val radius = 10.dp.toPx()
            onDrawBehind {
                val asked = held ?: landing
                val offset = (if (asked == null) left() else origin) * size.width
                val head = (asked?.let { it * 2f - .5f } ?: playhead()) * w - offset
                clipRect {
                    translate(-offset) {
                        drawLine(volumeInk.copy(alpha = .4f), Offset.Zero, Offset(0f, h), HAIRLINE.toPx())
                        drawLine(volumeInk.copy(alpha = .4f), Offset(w, 0f), Offset(w, h), HAIRLINE.toPx())
                        view.beatsMs.forEach {
                            val x = it * w / view.durationMs
                            drawLine(Color.White.copy(alpha = .1f), Offset(x, 0f), Offset(x, h), HAIRLINE.toPx())
                            drawLine(Color.White.copy(alpha = .38f), Offset(x, 0f), Offset(x, 4.dp.toPx()), HAIRLINE.toPx())
                        }
                        for ((path, ink, filled) in plots) {
                            if (filled) drawPath(path, ink) else {
                                drawPath(path, Color.Black.copy(alpha = .52f), style = outline)
                                drawPath(path, ink, style = stroke)
                            }
                        }
                    }
                    if (head in 0f..size.width) {
                        drawRect(Color.Black.copy(alpha = .16f), topLeft = Offset(head, 0f))
                        drawLine(Color.Black.copy(alpha = .55f), Offset(head, 0f), Offset(head, h), 3.dp.toPx())
                        drawLine(Color.White, Offset(head, 0f), Offset(head, h), 1.6.dp.toPx())
                        drawCircle(Color.White, 4.dp.toPx(), Offset(head, 5.dp.toPx()))
                        drawCircle(Color.White, 4.dp.toPx(), Offset(head, h - 5.dp.toPx()))
                    }
                    // Keep the lines at their exact times. Spread nearby labels so each stays legible.
                    val gap = 2.25f * radius
                    val inset = radius + 2.dp.toPx()
                    var last = -gap
                    view.cues.forEachIndexed { i, cue ->
                        val x = cue.atMs * w / view.durationMs - offset
                        markers[i] = Float.NaN
                        if (x !in 0f..size.width) return@forEachIndexed
                        drawLine(cueInk(cue.action).copy(alpha = .65f), Offset(x, 0f), Offset(x, h), 1.dp.toPx())
                        last = maxOf(last + gap, x, inset)
                        markers[i] = last
                    }
                    var limit = size.width - inset
                    for (i in markers.indices.reversed()) {
                        if (markers[i].isNaN()) continue
                        val cx = minOf(markers[i], limit)
                        markers[i] = cx
                        limit = cx - gap
                        val ink = cueInk(view.cues[i].action)
                        drawCircle(chartPaper, radius + 1.5.dp.toPx(), Offset(cx, center.y))
                        drawCircle(ink, radius, Offset(cx, center.y))
                        drawContext.canvas.nativeCanvas.drawText(letters[i], cx, center.y - (text.ascent() + text.descent()) / 2, text)
                    }
                }
            }
        })
}
