package dev.nori.music.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.IconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.ffi.queue.MixLane
import dev.nori.music.ffi.queue.MixMove
import dev.nori.music.ffi.queue.MixView
import kotlinx.coroutines.flow.take
import kotlin.math.roundToInt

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

@Composable
internal fun MixSheet(view: MixView, actions: ActionsViewModel, mixing: Boolean, advancing: Boolean, back: () -> Unit) {
    // Stay on the same pair across takeover. Inspection never seeks the player.
    key(view.fromSeq, view.toSeq) {
        var inspect by remember { mutableStateOf<Int?>(null) }
        var detail by remember(mixing) { mutableStateOf(mixing) }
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
        val at = remember(view, live) { { (position.value ?: live.value).coerceIn(0, view.durationMs) } }
        val active by remember(view, at) { derivedStateOf { view.cues.indexOfLast { it.atMs <= at() } } }
        val zoom by animateFloatAsState(if (detail) (view.durationMs / 8800f).coerceIn(1f, 10f) else 1f, AppMotion.move(), label = "Mix zoom")
        val scheme = MaterialTheme.colorScheme
        val dark = LocalPapers.current.darkTheme
        Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
            Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = back) { Icon(Iconoir.NavArrowLeft, say.details, Modifier.size(22.dp)) }
                Text(say.automix, Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    style = titled(MaterialTheme.typography.titleLarge), fontWeight = FontWeight.SemiBold)
                if (view.durationMs > 8800) {
                    IconButton(onClick = { detail = !detail }) {
                        Box(contentAlignment = Alignment.Center) {
                            Icon(Iconoir.Search, if (detail) say.fullMix else say.zoomMix, Modifier.size(24.dp))
                            Icon(if (detail) Iconoir.Minus else Iconoir.Plus, null, Modifier.offset((-2).dp, (-2).dp).size(12.dp))
                        }
                    }
                } else Spacer(Modifier.width(48.dp))
            }
            MixSong(view.outgoing, actions, if (dark) Color(0xffff96b3) else Color(0xffa62b50))
            MixGraph(view, zoom, at) { ms, cue -> inspect = ms; if (cue) detail = true }
            Row(Modifier.fillMaxWidth().padding(top = Space.tight), horizontalArrangement = Arrangement.spacedBy(Space.row, Alignment.CenterHorizontally)) {
                Legend(say.mixVolume, volumeInk)
                if (view.outgoing.bass.isNotEmpty()) Legend(say.mixBass, bassInk)
                if (view.outgoing.filter.isNotEmpty() || view.incoming.filter.isNotEmpty()) Legend(say.filter, filterInk)
            }
            MixSong(view.incoming, actions, if (dark) Color(0xff7dd9ee) else Color(0xff006982))
            Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter), verticalAlignment = Alignment.CenterVertically) {
                MixTime(at)
                Canvas(Modifier.weight(1f).height(36.dp).padding(horizontal = Space.row).pointerInput(view) {
                    detectTapGestures { inspect = (view.durationMs * it.x / size.width).roundToInt().coerceIn(0, view.durationMs) }
                }.pointerInput(view) {
                    detectHorizontalDragGestures { change, _ ->
                        inspect = (view.durationMs * change.position.x / size.width).roundToInt().coerceIn(0, view.durationMs)
                    }
                }) {
                    val x = size.width * at() / view.durationMs
                    drawLine(scheme.onSurface.copy(alpha = .22f), Offset(0f, center.y), Offset(size.width, center.y), 3.dp.toPx())
                    drawLine(scheme.onSurface, Offset(0f, center.y), Offset(x, center.y), 3.dp.toPx())
                    view.cues.forEach {
                        val point = Offset(size.width * it.atMs / view.durationMs, center.y)
                        drawCircle(chartPaper, 4.dp.toPx(), point)
                        drawCircle(cueInk(it.action), 3.dp.toPx(), point)
                    }
                    drawCircle(scheme.surface, 6.dp.toPx(), Offset(x, center.y))
                    drawCircle(scheme.onSurface, 5.dp.toPx(), Offset(x, center.y))
                }
                Text(mixTime(view.durationMs), style = MaterialTheme.typography.labelMedium)
            }
            if (mixing && !follow) Text(say.followMix, Modifier.align(Alignment.CenterHorizontally).clickable { inspect = null }.padding(Space.row), color = scheme.primary)
            GroupCard {
                view.cues.forEachIndexed { index, cue ->
                    val (title, info) = say.mixMove(cue.action)
                    val reveal = remember { BringIntoViewRequester() }
                    LaunchedEffect(index == active) {
                        if (index == active && (mixing || inspect == cue.atMs)) reveal.bringIntoView()
                    }
                    Row(Modifier.bringIntoViewRequester(reveal).fillMaxWidth().background(if (index == active) scheme.onSurface.copy(alpha = .065f) else Color.Transparent)
                        .clickable { inspect = cue.atMs; detail = true }.padding(horizontal = GROUP_INSET, vertical = Space.row),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Space.row)) {
                        Box(Modifier.size(24.dp).background(cueInk(cue.action), PillShape), contentAlignment = Alignment.Center) {
                            Text(('A' + index).toString(), color = chartPaper, style = MaterialTheme.typography.labelLarge)
                        }
                        Column(Modifier.weight(1f)) {
                            Text(title, style = MaterialTheme.typography.titleSmall, color = if (index == active && dark) cueInk(cue.action) else scheme.onSurface)
                            Text(info, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                        }
                        Text(mixTime(cue.atMs), style = MaterialTheme.typography.labelMedium, color = scheme.onSurfaceVariant)
                    }
                }
            }
            Spacer(Modifier.height(Space.row))
        }
    }
}

@Composable
private fun MixTime(at: () -> Int) {
    val tenth by remember(at) { derivedStateOf { (at() + 50) / 100 } }
    Text(mixTime(tenth * 100), style = MaterialTheme.typography.labelMedium)
}

@Composable
private fun MixSong(lane: MixLane, actions: ActionsViewModel, ink: Color) {
    Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = Space.tight), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Space.row)) {
        Cover(actions.cover(lane.song.coverArt, CoverSize.ROW), 42.dp, mark = lane.song.source)
        Column(Modifier.weight(1f)) {
            Text(lane.song.title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(lane.song.artist, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (lane.bpm > 0) Text("${lane.bpm} BPM", style = MaterialTheme.typography.labelMedium)
    }
}

@Composable
private fun Legend(label: String, ink: Color) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        Box(Modifier.background(chartPaper, PillShape).padding(3.dp)) { Spacer(Modifier.size(14.dp, 2.dp).background(ink, PillShape)) }
        Text(label, style = MaterialTheme.typography.labelMedium)
    }
}

// Keep the paths while the playhead moves. Each side is drawn on the same time axis.
@Composable
private fun MixGraph(view: MixView, zoom: Float, at: () -> Int, inspect: (Int, Boolean) -> Unit) {
    val height = (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp * .275f).dp.coerceIn(144.dp, 238.dp)
    val markers = remember(view) { FloatArray(view.cues.size) { Float.NaN } }
    fun left(ms: Int) = (ms.toFloat() / view.durationMs * zoom - .5f).coerceIn(0f, zoom - 1f)
    Box(Modifier.padding(horizontal = SHEET_SIDE).fillMaxWidth().height(height).clip(TileShape).background(chartPaper)
        .pointerInput(view, zoom, at) {
            detectTapGestures { tap ->
                val marker = if (kotlin.math.abs(tap.y - size.height / 2f) < 20.dp.toPx()) {
                    markers.indexOfFirst { kotlin.math.abs(it - tap.x) < 11.dp.toPx() }
                } else -1
                if (marker >= 0) inspect(view.cues[marker].atMs, true)
                else inspect(((left(at()) + tap.x / size.width) / zoom * view.durationMs).roundToInt().coerceIn(0, view.durationMs), false)
            }
        }.drawWithCache {
            val w = size.width * zoom
            val h = size.height
            val plots = mutableListOf<Triple<Path, Color, Boolean>>()
            fun drawLane(lane: MixLane, mid: Float, base: Color, light: Color) {
                fun path(data: ByteArray, ink: Color, amplitude: Float, shift: Float = 0f, wave: Boolean = false) {
                    if (data.size < 2) return
                    val p = Path()
                    val step = w / data.lastIndex
                    fun y(i: Int) = (data[i].toInt() and 255) * amplitude * h / 255f
                    val axis = (mid + shift) * h
                    var open = false
                    for (i in data.indices) {
                        if (data === lane.filter && data[i].toInt() == 0) { open = false; continue }
                        if (open) p.lineTo(i * step, axis - y(i)) else p.moveTo(i * step, axis - y(i))
                        open = true
                    }
                    if (wave) {
                        for (i in data.indices.reversed()) p.lineTo(i * step, axis + y(i))
                        p.close()
                    }
                    plots.add(Triple(p, ink, wave))
                }
                path(lane.wave, base, .195f, wave = true)
                path(lane.upper, light, .135f, wave = true)
                path(lane.volume, volumeInk, .35f, .155f)
                path(lane.bass, bassInk, .38f, .19f)
                path(lane.filter, filterInk, .32f, .14f)
            }
            drawLane(view.outgoing, .26f, Color(0xffbd3f65), Color(0xffff89a8))
            drawLane(view.incoming, .74f, Color(0xff277e99), Color(0xff6ed6ed))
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
                val time = at()
                val origin = left(time) * size.width
                val head = time * w / view.durationMs - origin
                clipRect {
                    translate(-origin) {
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
                    drawRect(Color.Black.copy(alpha = .23f), topLeft = Offset(head, 0f))
                    drawLine(Color.Black.copy(alpha = .55f), Offset(head, 0f), Offset(head, h), 3.dp.toPx())
                    drawLine(Color.White, Offset(head, 0f), Offset(head, h), 1.6.dp.toPx())
                    drawCircle(Color.White, 4.dp.toPx(), Offset(head, 5.dp.toPx()))
                    drawCircle(Color.White, 4.dp.toPx(), Offset(head, h - 5.dp.toPx()))
                    // Keep the lines at their exact times. Spread nearby labels so each stays tappable.
                    val gap = 2.25f * radius
                    val inset = radius + 2.dp.toPx()
                    var last = -gap
                    view.cues.forEachIndexed { i, cue ->
                        val x = cue.atMs * w / view.durationMs - origin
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
