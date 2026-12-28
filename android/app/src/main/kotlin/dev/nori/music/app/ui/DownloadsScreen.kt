package dev.nori.music.app.ui

import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.platform.testTag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.R
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.ffi.settings.LibraryDownload
import dev.nori.music.downloads.DownloadMark
import dev.nori.music.downloads.DownloadPhase
import dev.nori.music.downloads.processing
import dev.nori.music.downloads.DownloadLines
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.width
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import dev.nori.music.look.CoverLook
import dev.nori.music.downloads.DownloadState
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.Song
import dev.nori.music.data.key
import dev.nori.music.ffi.transfers.DownloadSections
import kotlinx.coroutines.flow.StateFlow
import kotlin.math.roundToInt

// ---- the download mark on song rows ----

/**
 * What every song row needs to draw its download mark, read once for the whole app. The states are
 * handed down unread, so a download changing phase recomposes the small mark on each visible row and
 * nothing else, and a percent moving recomposes one ring.
 */
@Stable
class DownloadMarks(val state: State<DownloadState>, val marks: State<Map<ItemKey, DownloadMark>>, val plain: State<Boolean>)

val LocalDownloadMarks = staticCompositionLocalOf<DownloadMarks?> { null }

@Composable
fun rememberDownloadMarks(actions: ActionsViewModel): DownloadMarks {
    val state = actions.downloads.collectAsStateWithLifecycle()
    val marks = actions.downloadMarks.collectAsStateWithLifecycle()
    val plain = rememberUpdatedState(AppMotion.reduce)
    return remember(state, marks, plain) { DownloadMarks(state, marks, plain) }
}

/** The glyph a row's mark shows (the core's `download_glyph`). */
private typealias Glyph = dev.nori.music.ffi.library.DownloadGlyph

/** The core's answer for each phase (or none) and state, asked once each: a row asks on every composition. */
private object Glyphs {
    private val made = arrayOfNulls<Glyph>((DownloadPhase.entries.size + 1) * 8)
    fun of(phase: DownloadPhase?, downloaded: Boolean, pending: Boolean, pageWhole: Boolean): Glyph {
        val i = ((phase?.ordinal ?: -1) + 1) * 8 + (if (pageWhole) 4 else 0) + (if (downloaded) 2 else 0) + (if (pending) 1 else 0)
        return made[i] ?: dev.nori.music.ffi.library.downloadGlyph(phase, downloaded, pending, pageWhole).also { made[i] = it }
    }
}

/** The last glyph a row showed, kept so it can fade out rather than vanish. A plain field: never drawn from. */
private class LastGlyph(var value: Glyph, val bornEmpty: Boolean)

/** How big a row's marks are, the seal's and the download's alike. */
val MARK = 15.dp

/** The space between a row's marks, and between them and its time. */
val MARK_GAP = 8.dp

/**
 * Where a song row says how its download stands: a faint empty ring while it waits, a ring closing
 * clockwise while it arrives, the downloaded icon once it is here, a quiet warning if it failed. Rows
 * that have never had a mark cost one remembered object; a mark that arrives while the row is on
 * screen grows in, and one that goes shrinks away, so nothing snaps into place.
 */
@Composable
fun DownloadSlot(id: ItemKey, downloaded: Boolean, tint: Color, pageWhole: Boolean = false) {
    val all = LocalDownloadMarks.current
    if (all == null) {
        if (downloaded && !pageWhole) Icon(Iconoir.CheckCircle, say.downloaded, Modifier.size(MARK), tint)
        return
    }
    val mark = all.marks.value[id]
    val glyph = Glyphs.of(mark?.phase, downloaded, id in all.state.value.pendingIds, pageWhole)
    val last = remember { LastGlyph(glyph, glyph == Glyph.NONE) }
    if (glyph != Glyph.NONE) last.value = glyph
    if (last.value == Glyph.NONE) return
    MarkBody(glyph, last.value, mark, last.bornEmpty, all.plain.value, tint)
}

@Composable
private fun MarkBody(glyph: Glyph, drawn: Glyph, mark: DownloadMark?, growIn: Boolean, plain: Boolean, tint: Color) {
    val presence = remember { Animatable(if (growIn) 0f else 1f) }
    val target = if (glyph == Glyph.NONE) 0f else 1f
    LaunchedEffect(target) {
        if (presence.value != target) presence.animateTo(target, if (target == 1f) AppMotion.show() else AppMotion.fadeOut())
    }
    // The width is read in the layout phase and the fade in the draw phase: growing in re-lays out
    // this one row for a quarter of a second and recomposes nothing.
    val box = Modifier
        .layout { measurable, constraints ->
            val p = measurable.measure(constraints)
            val w = (p.width * presence.value).roundToInt()
            layout(w, p.height) { p.place(IntOffset((w - p.width) / 2, 0)) }
        }
        .graphicsLayer {
            alpha = presence.value
            val s = 0.6f + 0.4f * presence.value
            scaleX = s; scaleY = s
        }
    val ink = MaterialTheme.colorScheme.onSurface
    // A song that was already downloaded when the row appeared has nothing to change into but gone,
    // which the presence above handles: it is drawn as the plain icon it always was.
    if (drawn == Glyph.DONE && mark == null && !growIn) {
        Icon(Iconoir.CheckCircle, say.downloaded, box.size(MARK), tint)
        return
    }
    AnimatedContent(
        drawn, box,
        transitionSpec = {
            // The finished icon rises out of the closing ring rather than replacing it.
            (AppMotion.appear() + scaleIn(AppMotion.move(), initialScale = 0.6f)) togetherWith
                (AppMotion.vanish() + scaleOut(AppMotion.move(), targetScale = 1.2f)) using SizeTransform(clip = false)
        },
        label = "download mark",
    ) { g ->
        when (g) {
            Glyph.RING -> DownloadRing(mark?.progress, MARK, 1.5.dp, tint.copy(alpha = 0.3f), ink, plain)
            Glyph.FAILED -> Icon(Iconoir.WarningCircle, say.downloadFailed, Modifier.size(MARK), tint.copy(alpha = 0.85f))
            else -> Icon(Iconoir.CheckCircle, say.downloaded, Modifier.size(MARK), tint)
        }
    }
}

/**
 * A thin ring that closes clockwise as a download arrives. [progress] null is a song still waiting (the
 * faint track alone); a negative value is a download whose size nobody knows, drawn as a short arc
 * turning slowly. Between the four updates a second the fill glides, and it is read in the draw phase:
 * an update recomposes this ring, a frame of the glide only redraws it.
 */
@Composable
fun DownloadRing(progress: StateFlow<Float>?, size: Dp, stroke: Dp, track: Color, fill: Color, plain: Boolean, modifier: Modifier = Modifier) {
    val value = progress?.collectAsStateWithLifecycle()?.value
    val known = value == null || value >= 0f
    val still = plain || LocalPageCovered.current
    Crossfade(known, modifier.size(size), animationSpec = AppMotion.fadeIn(), label = "ring") { determinate ->
        if (determinate) {
            val shown = remember { Animatable(0f) }
            val to = (value ?: 0f).coerceAtLeast(0f)
            LaunchedEffect(to, still) { if (still) shown.snapTo(to) else shown.animateTo(to, tween(280, easing = LinearEasing)) }
            Canvas(Modifier.size(size)) {
                ring(track, stroke)
                val sweep = 360f * shown.value
                if (sweep > 0f) arc(fill, stroke, -90f, sweep)
            }
        } else if (still) {
            Canvas(Modifier.size(size)) { ring(track, stroke); arc(fill, stroke, -90f, 70f) }
        } else {
            val turn = rememberLoop(1600)
            Canvas(Modifier.size(size)) { ring(track, stroke); arc(fill, stroke, -90f + 360f * turn.value, 70f) }
        }
    }
}

private fun DrawScope.ring(color: Color, stroke: Dp) {
    val w = stroke.toPx()
    drawCircle(color, radius = (size.minDimension - w) / 2f - 0.5f, style = Stroke(w))
}

private fun DrawScope.arc(color: Color, stroke: Dp, start: Float, sweep: Float) {
    val w = stroke.toPx()
    val inset = w / 2f + 0.5f
    drawArc(
        color, start, sweep, useCenter = false,
        topLeft = androidx.compose.ui.geometry.Offset(inset, inset),
        size = androidx.compose.ui.geometry.Size(size.width - inset * 2, size.height - inset * 2),
        style = Stroke(w, cap = StrokeCap.Round),
    )
}

// ---- the downloads screen ----

/**
 * Over the lists while anything is unfinished: what runs over a bar of how far it is ("34 of 412" while
 * songs arrive, "Finding lyrics for 3 songs…" while saved ones are worked on) with its speed and time left,
 * else how many wait; then Stop all while any are to arrive and, with songs that failed, Retry all. Its own scope, so
 * the 1 s beat recomposes only this.
 */
@Composable
private fun DownloadsHead(s: DownloadSections, unfinished: Int, onStop: () -> Unit, onRetry: () -> Unit) {
    // What runs moves every second; the facts are the core's, asked again on this beat only while the
    // screen is seen and something runs.
    val running = s.active.isNotEmpty()
    val seen = seen()
    val beat by produceState(0, running, seen) {
        while (running && seen) { kotlinx.coroutines.delay(1_000); value++ }
    }
    val res = androidx.compose.ui.platform.LocalResources.current
    val head = remember(beat, s) { DownloadLines.head(res) }
    val failed = s.failed.size + s.failedMore.toInt()
    val waiting = unfinished - failed
    val scheme = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.gutter, top = 2.dp, bottom = 16.dp)) {
        Row(verticalAlignment = Alignment.Bottom) {
            Text(
                when (head) {
                    is DownloadLines.Head.Fetching -> say.downloadPosition(head.position, head.total)
                    is DownloadLines.Head.Working -> head.title
                    null -> if (waiting > 0) say.downloadsToGo(waiting) else say.downloadsFailedCount(failed)
                },
                Modifier.weight(1f), style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold), maxLines = 1,
                overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
            if (head is DownloadLines.Head.Fetching) Text(head.pace, Modifier.padding(start = 12.dp), style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant, maxLines = 1)
        }
        if (head is DownloadLines.Head.Working && head.pace.isNotEmpty()) Text(head.pace, Modifier.padding(top = 2.dp), style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant)
        if (head != null) {
            val shown by animateFloatAsState(head.fraction, if (AppMotion.reduce) androidx.compose.animation.core.snap() else tween(900, easing = LinearEasing), label = "batch")
            val ink = scheme.onSurface
            // The seek bar's track and fill: a 22 % ink track, the part done in ink.
            Canvas(Modifier.padding(top = 10.dp).fillMaxWidth().height(4.dp)) {
                val r = androidx.compose.ui.geometry.CornerRadius(size.height / 2)
                drawRoundRect(ink.copy(alpha = 0.22f), cornerRadius = r)
                drawRoundRect(ink, size = size.copy(width = size.width * shown.coerceIn(0f, 1f)), cornerRadius = r)
            }
            if (failed > 0) Text(say.downloadsFailedCount(failed), Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
        }
        Row(Modifier.padding(top = 14.dp), Arrangement.spacedBy(8.dp)) {
            // Stopping is for songs still to arrive, not for the work on saved ones.
            if (head !is DownloadLines.Head.Working && waiting > 0) PillButton(say.stopAll, Iconoir.Xmark, onStop, Modifier.testTag("downloads-stop-all"))
            if (failed > 0) PillButton(say.retryAll, Iconoir.Refresh, onRetry, Modifier.testTag("downloads-retry-all"))
        }
    }
}

/**
 * Live summary card shown on the Downloads library page above the kind chips while anything is
 * downloading, waiting, being processed, or failed. Keeps its own 1 s beat while visible and active,
 * and opens the full Download queue screen on tap.
 */
@Composable
internal fun DownloadsStatusCard(waiting: Int, failed: Int, active: Boolean, onClick: () -> Unit) {
    val seen = seen()
    val running = active || waiting > 0
    val beat by produceState(0, running, seen) {
        while (running && seen) { kotlinx.coroutines.delay(1_000); value++ }
    }
    val res = androidx.compose.ui.platform.LocalResources.current
    val head = remember(beat, waiting, failed, active) { DownloadLines.head(res) }
    val scheme = MaterialTheme.colorScheme
    GroupCard(Modifier.padding(top = 6.dp, bottom = 2.dp).testTag("downloads-queue-card")) {
        Column(
            Modifier.fillMaxWidth().clickable(onClick = onClick)
                .padding(horizontal = GROUP_INSET, vertical = 12.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Iconoir.DataTransferDown, null, Modifier.size(GROUP_ICON),
                    tint = if (head == null && waiting == 0 && failed > 0) scheme.error else scheme.onSurface,
                )
                Spacer(Modifier.width(GROUP_INSET))
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.Bottom) {
                        Text(
                            when (head) {
                                is DownloadLines.Head.Fetching -> say.downloadPosition(head.position, head.total)
                                is DownloadLines.Head.Working -> head.title
                                null -> if (waiting > 0) say.downloadsToGo(waiting) else say.downloadsFailedCount(failed)
                            },
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold),
                            maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                        if (head is DownloadLines.Head.Fetching && head.pace.isNotEmpty()) Text(
                            head.pace, Modifier.padding(start = 10.dp),
                            style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1,
                        )
                    }
                    // "Detecting beats for 6 songs…" needs the whole line: the time left goes under it.
                    if (head is DownloadLines.Head.Working && head.pace.isNotEmpty()) Text(
                        head.pace, Modifier.padding(top = 2.dp),
                        style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant,
                    )
                    if (head != null && failed > 0) Text(
                        say.downloadsFailedCount(failed), Modifier.padding(top = 2.dp),
                        style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1,
                    )
                }
                Icon(
                    Iconoir.NavArrowRight, null,
                    Modifier.padding(start = 6.dp).size(20.dp), tint = scheme.onSurfaceVariant,
                )
            }
            if (head != null) {
                val shown by animateFloatAsState(head.fraction, if (AppMotion.reduce) androidx.compose.animation.core.snap() else tween(900, easing = LinearEasing), label = "card-batch")
                val ink = scheme.onSurface
                Canvas(Modifier.padding(top = 10.dp).fillMaxWidth().height(4.dp)) {
                    val r = androidx.compose.ui.geometry.CornerRadius(size.height / 2)
                    drawRoundRect(ink.copy(alpha = 0.22f), cornerRadius = r)
                    drawRoundRect(ink, size = size.copy(width = size.width * shown.coerceIn(0f, 1f)), cornerRadius = r)
                }
            }
        }
    }
}

/**
 * Stop control for a page's list head (album, playlist, mix, smart playlist) while songs from that
 * page are downloading or waiting: a 24 dp ring showing page progress (or a slow turning arc while
 * waiting) with a small stop square inside, matching [GlyphButton]'s 48 dp touch target and page tint.
 */
@Composable
internal fun PageStopButton(
    total: Int,
    doneCount: Int,
    pending: List<Song>,
    onStop: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val all = LocalDownloadMarks.current
    val marks = all?.marks?.value
    val activeMark = remember(pending, marks) {
        pending.firstNotNullOfOrNull { s -> marks?.get(s.key)?.takeIf { it.phase == DownloadPhase.DOWNLOADING } }
    }
    val activeProgress = activeMark?.progress?.collectAsStateWithLifecycle()?.value
    val fraction = if (total > 0 && (doneCount > 0 || (activeProgress != null && activeProgress > 0f))) {
        ((doneCount + (activeProgress?.coerceAtLeast(0f) ?: 0f)) / total.toFloat()).coerceIn(0f, 1f)
    } else {
        -1f
    }
    val progressFlow = remember { kotlinx.coroutines.flow.MutableStateFlow(fraction) }
    progressFlow.value = fraction
    val look = LocalLook.current
    val ink = look.color(CoverLook.ON)
    val track = look.color(CoverLook.ON_VARIANT).copy(alpha = 0.3f)
    val plain = AppMotion.reduce
    val label = say.stopDownload
    Box(
        modifier.size(GLYPH_TARGET)
            .semantics { contentDescription = label }
            .clickable(
                role = Role.Button,
                interactionSource = null,
                indication = androidx.compose.material3.ripple(bounded = false, radius = GLYPH_TARGET / 2),
                onClickLabel = label,
                onClick = onStop,
            ),
        Alignment.Center,
    ) {
        DownloadRing(progressFlow, 24.dp, 1.5.dp, track, ink, plain)
        Box(Modifier.size(7.dp).background(ink, RoundedCornerShape(1.5.dp)))
    }
}

@Composable
internal fun LibraryDownloadsMenu(actions: ActionsViewModel) {
    val nav = LocalNav.current
    val current by actions.libraryDownloads.collectAsStateWithLifecycle()
    val state = current ?: return
    var menu by remember(state.profile) { mutableStateOf(false) }
    var review by remember(state) { mutableStateOf(false) }
    val title = words(R.string.library_downloads)
    Box {
        GlyphButton(Iconoir.MoreHoriz, say.more, Modifier.testTag("downloads-more"), quiet = true) { menu = true }
        if (state.automatic) {
            Box(Modifier.align(Alignment.TopEnd).padding(top = 10.dp, end = 8.dp).size(6.dp).background(MaterialTheme.colorScheme.primary, PillShape))
        }
        NoriPopover(menu, { menu = false }) {
            PopoverItem(title, chosen = state.automatic, icon = Iconoir.AlbumList) { menu = false; review = true }
            PopoverItem(words(R.string.settings_section_storage), icon = Iconoir.Download) { menu = false; nav.settingsGroup("data") }
        }
    }
    NoriSheet(state.takeIf { review }, { review = false }) { shown ->
        LibraryDownloadsSheet(actions, shown, title) { review = false }
    }
}

@Composable
private fun LibraryDownloadsSheet(actions: ActionsViewModel, state: ActionsViewModel.LibraryDownloads, title: String, close: () -> Unit) {
    val available = state.mode == LibraryDownload.ACCOUNT || state.mode == LibraryDownload.INDEXED
    val detail = words(when (state.mode) {
        LibraryDownload.ACCOUNT -> R.string.settings_download_account
        LibraryDownload.INDEXED -> R.string.settings_download_library_detail
        LibraryDownload.NEEDS_INDEX -> R.string.settings_download_library_unindexed
        LibraryDownload.SIGN_IN -> R.string.settings_download_sign_in
        LibraryDownload.UNSUPPORTED -> R.string.settings_download_unsupported
    })
    var review by remember(state) { mutableStateOf<ActionsViewModel.LibraryReview?>(null) }
    var automatic by remember(state) { mutableStateOf(state.automatic) }
    LaunchedEffect(state) {
        if (available) review = actions.reviewLibraryDownloads(state.profile)
    }
    val batch = review
    val stopping = state.automatic && !automatic
    val canStart = batch?.start != null && (!batch.empty || automatic != state.automatic)
    Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState())) {
        SheetTitle(title)
        if (available && batch == null) {
            LoadingDots(Modifier.padding(horizontal = Space.gutter, vertical = Space.tight))
        } else {
            Text(
                batch?.detail ?: detail, Modifier.padding(horizontal = Space.gutter),
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (batch?.start != null || state.automatic) {
            Spacer(Modifier.height(Space.tight))
            Hairline(startIndent = Space.gutter, endIndent = Space.gutter)
            GroupRow(
                words(R.string.download_new_songs_automatically), { automatic = !automatic },
                Modifier.padding(horizontal = SHEET_SIDE), subtitle = words(R.string.settings_server_wifi_only),
                divider = false, wrapTitle = true,
            ) { NoriSwitch(automatic, null) }
        }
        Row(Modifier.align(Alignment.End).padding(end = Space.tight), verticalAlignment = Alignment.CenterVertically) {
            TextAction(if (canStart || stopping) say.cancel else say.close, close)
            if (stopping) {
                PillButton(say.homeOfflineOff, null, { close(); actions.stopAutomaticDownloads(state.profile) }, prominent = true)
            } else if (canStart) {
                PillButton(
                    if (batch.empty) say.save else words(R.string.download_now), null,
                    { close(); batch.start.invoke(automatic) }, Modifier.testTag("download-ask-yes"), prominent = true,
                )
            }
        }
    }
}

/**
 * What is downloading, waiting, failed and finished lately, with a way to stop or retry each. A big
 * batch lists the head of each list and how many more it holds (the core's `DownloadSections`). The
 * rows are keyed by song, so a song moving from waiting to downloading to finished slides between the
 * sections instead of disappearing from one and appearing in another.
 */
@Composable
fun DownloadsScreen(actions: ActionsViewModel) {
    val sections by actions.downloadSections.collectAsStateWithLifecycle()
    val plain = AppMotion.reduce
    val nav = LocalNav.current
    val cover = { id: String? -> actions.cover(id, CoverSize.ROW) }
    var confirm by remember { mutableStateOf(false) }
    val s = sections
    val unfinished = remember(s) { s?.let { dev.nori.music.ffi.transfers.downloadsUnfinished(it).toInt() } ?: 0 }
    // Whether stopping everything asks first is the core's (`stop_all_asks`).
    val asks = remember(unfinished) { dev.nori.music.ffi.library.stopAllAsks(unfinished.toUInt()) }
    NoriDialog(confirm, { confirm = false }) {
        AlertCard(
            title = { Text(say.stopAllTitle) },
            text = { Text(say.stopAllText(unfinished)) },
            confirmButton = { TextAction(say.stopAll, { actions.cancelAllDownloads(); confirm = false }, destructive = true) },
            dismissButton = { TextAction(say.cancel, { confirm = false }) },
        )
    }
    Column {
        LargeTitle(say.downloadQueue)
        // Until the lists are worked out there is nothing to say, not "no downloads" for a frame.
        if (s == null) return@Column
        AnimatedVisibility(unfinished > 0, enter = AppMotion.appear(), exit = AppMotion.vanish()) {
            DownloadsHead(s, unfinished, onStop = { if (asks) confirm = true else actions.cancelAllDownloads() }, onRetry = actions::retryFailedDownloads)
        }
        val scroll = rememberLazyListState()
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = Space.section + LocalChromeInset.current)) {
            // Every section's rows come from this one call, so a row moving between sections is the same
            // row: its second line cross-fades rather than being drawn anew.
            var firstSection = true
            fun LazyListScope.section(key: String, title: String, songs: List<Song>, more: UInt, section: DownloadPhase, action: (@Composable RowScope.() -> Unit)? = null) {
                if (songs.isEmpty()) return
                val first = firstSection.also { firstSection = false }
                item(key = "h-$key", contentType = "header") { SectionHeader(title, itemMotion(), action = action, first = first) }
                itemsIndexed(songs, key = { _, song -> song.rowKey }, contentType = { _, _ -> "download" }) { i, song ->
                    // A saved song still being processed is listed with the downloading ones and says what it waits for.
                    val phase = LocalDownloadMarks.current?.marks?.value?.get(song.key)?.phase?.takeIf { section == DownloadPhase.DOWNLOADING && it.processing } ?: section
                    DownloadRow(
                        song, cover(song.coverArt), phase, i < songs.lastIndex, itemMotion(),
                        sub = if (phase == DownloadPhase.DOWNLOADING) activeSub(song) else null,
                        onClick = if (phase == DownloadPhase.DONE) ({ actions.play(songs, i, DOWNLOADED_SONGS) }) else null,
                    ) {
                        when (section) {
                            DownloadPhase.FAILED -> {
                                IconButton({ actions.retryDownloads(listOf(song)) }, Modifier.size(40.dp)) { Icon(Iconoir.Refresh, say.retry, Modifier.size(20.dp), MaterialTheme.colorScheme.onSurface) }
                                IconButton({ actions.cancelDownloads(listOf(song)) }, Modifier.size(40.dp)) { Icon(Iconoir.Xmark, say.remove, Modifier.size(19.dp), MaterialTheme.colorScheme.onSurfaceVariant) }
                            }
                            // The ring hands over to the downloaded icon as the song moves to the finished ones.
                            else -> Crossfade(section == DownloadPhase.DONE, animationSpec = AppMotion.fadeIn(), label = "trailing") { done ->
                                if (done) Box(Modifier.size(40.dp), Alignment.Center) { Icon(Iconoir.CheckCircle, say.downloaded, Modifier.size(MARK), MaterialTheme.colorScheme.onSurfaceVariant) }
                                else StopControl(song, plain, stoppable = !phase.processing) { actions.cancelDownloads(listOf(song)) }
                            }
                        }
                    }
                }
                // The rest of a long list, counted under the songs it shows.
                if (more > 0u) item(key = "more-$key", contentType = "more") {
                    Text(
                        say.downloadsMore(more.toInt()), Modifier.fillMaxWidth().then(itemMotion()).padding(start = Space.gutter + 58.dp, top = 6.dp, bottom = 8.dp),
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            // A row is keyed by its song alone (so it moves between sections); the core lists each song once.
            section("active", say.downloading, s.active, 0u, DownloadPhase.DOWNLOADING)
            section("queued", say.waiting, s.queued, s.queuedMore, DownloadPhase.QUEUED)
            section("failed", say.failed, s.failed, s.failedMore, DownloadPhase.FAILED)
            section(
                "finished", say.finished, s.finished, s.finishedMore, DownloadPhase.DONE,
                action = {
                    Text(
                        say.showAll, Modifier.clip8().clickable { nav.librarySection(dev.nori.music.ffi.settings.LibrarySection.DOWNLOADS) }.padding(8.dp),
                        style = MaterialTheme.typography.labelLarge,
                    )
                },
            )
            if (s.active.isEmpty() && s.queued.isEmpty() && s.failed.isEmpty() && s.finished.isEmpty()) item(key = "empty", contentType = "empty") {
                Column(
                    Modifier.fillMaxWidth().then(itemMotion()).padding(horizontal = Space.gutter * 2, vertical = 96.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Icon(Iconoir.DataTransferDown, null, Modifier.size(44.dp), MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.5f))
                    Text(noteText(Note.NO_DOWNLOADS), Modifier.padding(top = 14.dp), style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold))
                    Text(
                        noteText(Note.NO_DOWNLOADS_HELP),
                        Modifier.padding(top = 6.dp), textAlign = TextAlign.Center,
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

/**
 * An active row's second line: the artist, then where its song stands ("45% · 2.1 MB/s · 1:20 left"),
 * from the core's facts. It is asked again whenever the ring's progress moves, so the line and the ring
 * never disagree.
 */
@Composable
private fun activeSub(song: Song): String {
    val all = LocalDownloadMarks.current
    val progress = all?.marks?.value?.get(song.key)
        ?.takeIf { it.phase == DownloadPhase.DOWNLOADING }?.progress?.collectAsStateWithLifecycle()?.value
    return progress.let { _ -> DownloadLines.row(androidx.compose.ui.platform.LocalResources.current, song.key) }
}

/** A song on the downloads screen: the same proportions as a row in any song list. */
@Composable
private fun DownloadRow(
    song: Song, coverUrl: String?, phase: DownloadPhase, divider: Boolean, modifier: Modifier = Modifier,
    sub: String? = null,
    onClick: (() -> Unit)? = null, trailing: @Composable RowScope.() -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val failure = if (phase == DownloadPhase.FAILED) LocalDownloadMarks.current?.marks?.value?.get(song.key)?.failure else null
    val couldNot = say.downloadFailure(failure)
    val links = if (onClick != null) rememberRowLinks() else null
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().remoteRow(links).then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
                .padding(start = Space.gutter, end = 6.dp, top = 9.dp, bottom = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Cover(coverUrl, 46.dp, radius = Radius.cover)
            Column(Modifier.weight(1f).padding(start = 12.dp, end = 8.dp)) {
                Text(song.title, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge, color = scheme.onSurface)
                // The second line says what went wrong when something did, what a saved song is still
                // waiting for, how an arrival is doing while it is, otherwise the artist.
                Crossfade(phase.takeIf { it == DownloadPhase.FAILED || it.processing }, animationSpec = AppMotion.fadeIn(), label = "subtitle") { said ->
                    Text(
                        when (said) {
                            DownloadPhase.FAILED -> couldNot
                            DownloadPhase.FINDING_LYRICS -> say.findingLyrics
                            DownloadPhase.ANALYSING -> say.analysing
                            DownloadPhase.DETECTING_BEATS -> say.detectingBeats
                            else -> sub ?: song.artist
                        },
                        maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant,
                    )
                }
            }
            RowControls(links, trailing)
        }
        if (divider) Hairline(startIndent = Space.gutter + 58.dp, endIndent = Space.gutter)
    }
}

/**
 * Apple's stop control: the download's own ring with a small square in it, which is the button. The
 * ring is the song's mark, so a song moving from waiting to downloading starts filling the ring it
 * already had.
 */
@Composable
private fun StopControl(song: Song, plain: Boolean, stoppable: Boolean, onStop: () -> Unit) {
    val all = LocalDownloadMarks.current
    val mark = all?.marks?.value?.get(song.key)
    val scheme = MaterialTheme.colorScheme
    // A saved song being processed has nothing to stop: its ring turns and the square fades away.
    val square by animateFloatAsState(if (stoppable) 1f else 0f, AppMotion.fadeIn(), label = "stop")
    Box(
        Modifier.size(40.dp).clip8().clickable(stoppable, onClickLabel = say.stopDownload, onClick = onStop),
        Alignment.Center,
    ) {
        DownloadRing(if (stoppable) mark?.takeIf { it.phase == DownloadPhase.DOWNLOADING }?.progress else TURNING, 24.dp, 1.5.dp, scheme.onSurfaceVariant.copy(alpha = 0.3f), scheme.onSurface, plain)
        Box(Modifier.size(7.dp).graphicsLayer { alpha = square }.background(scheme.onSurface, RoundedCornerShape(1.5.dp)))
    }
}

/** A ring with no size to fill against: the short turning arc. */
private val TURNING = kotlinx.coroutines.flow.MutableStateFlow(-1f)

private fun Modifier.clip8() = clip(RoundedCornerShape(8.dp))


