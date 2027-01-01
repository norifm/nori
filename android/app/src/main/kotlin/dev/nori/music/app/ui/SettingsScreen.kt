package dev.nori.music.app.ui

import androidx.compose.foundation.lazy.rememberLazyListState
import android.content.Intent
import android.media.audiofx.AudioEffect
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.RadioButton
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.focus.focusProperties
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import kotlinx.coroutines.launch
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.zIndex
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.app.BuildConfig
import dev.nori.music.app.R
import dev.nori.music.app.vm.DownloadLocationChange
import dev.nori.music.app.vm.isPublicDownloadFolder
import dev.nori.music.downloads.DownloadMove
import dev.nori.music.app.vm.SettingCommand
import dev.nori.music.app.vm.SettingOption
import dev.nori.music.app.vm.SettingRow
import dev.nori.music.app.vm.SettingsHit
import dev.nori.music.app.vm.SettingsSection
import dev.nori.music.app.vm.settingKey
import dev.nori.music.ffi.settings.SectionId
import dev.nori.music.app.vm.YOUR_DEVICES
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import dev.nori.music.ffi.settings.KeyAction
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.SettingsLink
import dev.nori.music.text.Fmt

/**
 * Search lands on a row, not on a page: the group page is told which row to reveal, the row reports
 * where it is, and the page scrolls there and lets the highlight fade out. A row's key is its title
 * slugged (`settingKey`), the same key the search result carries.
 */
class SettingSpotlight(val key: String?, val onPlaced: (Int) -> Unit)

val LocalSpotlight = androidx.compose.runtime.compositionLocalOf { SettingSpotlight(null) {} }

/** The wash that says "this is the one you searched for", fading out once you have seen it. */
@Composable
internal fun Modifier.spotlight(key: String?): Modifier {
    val spot = LocalSpotlight.current
    val on = key != null && spot.key == key
    if (!on) return this
    val fade = remember { androidx.compose.animation.core.Animatable(1f) }
    LaunchedEffect(Unit) {
        kotlinx.coroutines.delay(900)
        fade.animateTo(0f, androidx.compose.animation.core.tween(1400))
    }
    val colour = MaterialTheme.colorScheme.onSurface
    return this
        .onGloballyPositioned { spot.onPlaced(it.placeInWindow().y.toInt()) }
        .drawBehind { drawRect(colour.copy(alpha = 0.10f * fade.value)) }
}

@Composable
fun Toggle(title: String, detail: String, value: Boolean, enabled: Boolean = true, key: String? = null, divider: Boolean = true, onChange: (Boolean) -> Unit) {
    GroupRow(
        title, if (enabled) ({ onChange(!value) }) else null, Modifier.spotlight(key).alpha(if (enabled) 1f else DIMMED),
        subtitle = detail, divider = divider, wrapTitle = true,
        trailing = { NoriSwitch(value, null, Modifier.padding(start = 10.dp)) },
    )
}

/** One setting with a few values as chips, the one it has lit; a tap chooses another. */
@Composable
private fun ChipChoice(row: SettingRow.ChipChoice, divider: Boolean, onChange: (String) -> Unit) {
    Column {
        Column(Modifier.fillMaxWidth().spotlight(row.key).padding(horizontal = GROUP_INSET, vertical = 12.dp).alpha(if (row.enabled) 1f else DIMMED)) {
            Text(row.title, style = MaterialTheme.typography.bodyLarge)
            if (row.detail.isNotEmpty()) Text(row.detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            ChipRow(row.options.map { it.label }, { i -> row.options[i].value == row.chosen }) { i -> if (row.enabled && row.options[i].value != row.chosen) onChange(row.options[i].value) }
        }
        if (divider) Hairline(startIndent = GROUP_INSET)
    }
}

/** Conditions that each count on their own, as chips: a tap turns one on or off, any number may be lit. */
@Composable
private fun Flags(row: SettingRow.Flags, divider: Boolean, onChange: (String) -> Unit) {
    Column {
        Column(Modifier.fillMaxWidth().spotlight(row.key).padding(horizontal = GROUP_INSET, vertical = 12.dp).alpha(if (row.enabled) 1f else DIMMED)) {
            Text(row.title, style = MaterialTheme.typography.bodyLarge)
            if (row.detail.isNotEmpty()) Text(row.detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            ChipRow(row.options.map { it.label }, { i -> dev.nori.music.ffi.settings.flagOn(row.value, row.options[i].value) }, multiple = true) { i ->
                if (row.enabled) onChange(dev.nori.music.ffi.settings.flagToggled(row.value, row.options[i].value))
            }
        }
        if (divider) Hairline(startIndent = GROUP_INSET)
    }
}

/** How close a chip's words may come to its sides, where that keeps a row on one line. */
private val CHIP_TIGHT_PADDING = 10.dp

/**
 * A setting's choices as chips on one line sharing its width, the narrower ones widened to a common
 * width, their padding narrowed first if that keeps them on one line. Chips whose words don't fit on
 * one line go into a grid of equal columns, as few rows as fit (two of two, not three and one), else
 * one to a line.
 */
@Composable
internal fun ChipRow(
    labels: List<String>, lit: (Int) -> Boolean,
    modifier: Modifier = Modifier.padding(top = 10.dp), chipModifier: (Int) -> Modifier = { Modifier }, multiple: Boolean = false,
    onClick: (Int) -> Unit,
) {
    val underline = if (!multiple) remember(labels) { SlidingUnderlineState() } else null
    val active = if (!multiple) labels.indices.firstOrNull(lit) ?: -1 else -1
    androidx.compose.ui.layout.Layout(
        {
            labels.forEachIndexed { i, l ->
                Chip(
                    l, lit(i), chipModifier(i), sidePadding = CHIP_TIGHT_PADDING,
                    drawUnderline = multiple,
                    onLabelPlaced = underline?.let { state -> { state.placeLabel(i, it) } },
                ) { onClick(i) }
            }
        },
        modifier.fillMaxWidth().then(if (underline != null) Modifier.slidingUnderline(underline, active) else Modifier),
    ) { measurables, constraints ->
        val gap = 8.dp.roundToPx()
        val ease = 2 * (CHIP_SIDE_PADDING - CHIP_TIGHT_PADDING).roundToPx()
        val tight = IntArray(measurables.size) { measurables[it].maxIntrinsicWidth(androidx.compose.ui.unit.Constraints.Infinity) }
        val room = constraints.maxWidth - gap * (measurables.size - 1)
        val shared = shareRow(IntArray(tight.size) { tight[it] + ease }, room) ?: shareRow(tight, room)
        val columns = if (shared != null) measurables.size else gridColumns(tight, constraints.maxWidth, gap)
        val cell = ((constraints.maxWidth - gap * (columns - 1)) / columns).coerceAtLeast(0)
        val placeables = measurables.mapIndexed { i, m -> m.measure(androidx.compose.ui.unit.Constraints.fixedWidth(shared?.get(i) ?: cell)) }
        val spots = ArrayList<androidx.compose.ui.unit.IntOffset>(placeables.size)
        var y = 0
        placeables.chunked(columns).forEach { line ->
            var x = 0
            line.forEach { p -> spots += androidx.compose.ui.unit.IntOffset(x, y); x += p.width + gap }
            y += line.maxOf { it.height } + gap
        }
        layout(constraints.maxWidth, maxOf(0, y - gap)) { placeables.forEachIndexed { i, p -> p.placeRelative(spots[i]) } }
    }
}

/** How many equal columns chips this wide take in [room], as few rows as fit: one to a line if none do. */
internal fun gridColumns(natural: IntArray, room: Int, gap: Int): Int {
    val widest = natural.maxOrNull() ?: return 1
    return (2..natural.size).map { rows -> (natural.size + rows - 1) / rows }.firstOrNull { c -> widest <= (room - gap * (c - 1)) / c } ?: 1
}

/**
 * The widths that fill [room] with chips no narrower than their [natural] widths, the narrow ones raised
 * to one common width; null when even their natural widths don't fit.
 */
internal fun shareRow(natural: IntArray, room: Int): IntArray? {
    if (natural.isEmpty() || natural.sum() > room) return null
    var left = room
    var raised = natural.size
    for (w in natural.sortedDescending()) {
        if (w * raised <= left) break
        left -= w
        raised--
    }
    val level = left / raised
    var spare = left - level * raised
    return IntArray(natural.size) { i ->
        if (natural[i] > level) natural[i] else level + if (spare > 0) { spare--; 1 } else 0
    }
}

/**
 * The four seasons as tiles, each its season's paper with its kanji in its accent and its name under it, the
 * one worn ringed in that accent. Picking a tile stops following; following again lets the calendar choose.
 */
@Composable
private fun SeasonPicker(row: SettingRow.Seasons, onChange: (String) -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val following = row.chosen == row.following
    val worn = if (following) row.now else row.tiles.indexOfFirst { it.value == row.chosen }
    Column(Modifier.spotlight(row.key)) {
        GroupLabel(row.title)
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), Arrangement.spacedBy(10.dp)) {
            row.tiles.forEachIndexed { i, t ->
                val chosen = i == worn
                val accent = Color(t.accent)
                Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        Modifier.fillMaxWidth().height(72.dp).clip(TileShape).background(Color(t.page))
                            .border(if (chosen) 2.dp else androidx.compose.ui.unit.Dp.Hairline, if (chosen) accent else scheme.outlineVariant, TileShape)
                            .clickable { if (t.value != row.chosen) onChange(t.value) }
                            .semantics { contentDescription = t.label; selected = chosen },
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(Kanji.seasons[t.season.ordinal], null, Modifier.size(32.dp), tint = accent)
                    }
                    Text(
                        t.label, Modifier.padding(top = 6.dp), style = MaterialTheme.typography.labelMedium, maxLines = 1,
                        color = if (chosen) scheme.onSurface else scheme.onSurfaceVariant,
                    )
                }
            }
        }
        GroupCard(Modifier.padding(top = 10.dp)) {
            Toggle(row.followTitle, "", following, divider = false) { on -> onChange(if (on) row.following else row.tiles[row.now].value) }
        }
    }
}

/** What a setting the app is going to ignore looks like: still there, still readable, plainly not live. */
private const val DIMMED = 0.38f

@Composable
private fun Choice(
    row: SettingRow.Choice, divider: Boolean,
    onChange: (SettingOption) -> Unit,
) {
    var open by rememberKept { false }
    GroupRow(
        row.title, if (row.enabled) ({ open = true }) else null, Modifier.spotlight(row.key).alpha(if (row.enabled || row.subtitle != null) 1f else DIMMED),
        value = row.shown, subtitle = row.subtitle, chevron = row.subtitle == null, divider = divider, wrapTitle = true,
        trailing = {
            NoriPopover(open, { open = false }) {
                row.options.forEach { o -> PopoverItem(o.label, chosen = o.value == row.selected) { onChange(o); open = false } }
            }
        },
    )
}

private object LocalDownloadTree : ActivityResultContracts.OpenDocumentTree() {
    override fun createIntent(context: android.content.Context, input: android.net.Uri?): Intent =
        super.createIntent(context, input).putExtra(Intent.EXTRA_LOCAL_ONLY, true)
}

@Composable
private fun StorageOption(
    title: String, subtitle: String?, selected: Boolean, enabled: Boolean, chevron: Boolean, onClick: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp)
            .selectable(selected, enabled = enabled, role = Role.RadioButton, onClick = onClick)
            .alpha(if (enabled) 1f else DIMMED)
            .padding(horizontal = GROUP_INSET, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(GROUP_INSET),
    ) {
        RadioButton(selected, onClick = null, modifier = Modifier.size(GROUP_ICON))
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            if (subtitle != null) Text(subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
        }
        if (chevron) Icon(Iconoir.NavArrowRight, null, Modifier.size(GROUP_ICON), tint = scheme.onSurfaceVariant)
    }
}

@Composable
private fun DownloadLocationChoice(vm: SettingsViewModel, row: SettingRow.Choice, divider: Boolean) {
    val move by vm.downloadMove.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    var checking by remember { mutableStateOf(false) }
    var change by rememberKept<DownloadLocationChange?> { null }
    val status = move
    val canChoose = row.enabled && !checking && status !is DownloadMove.Running
    fun choose(path: String, label: String?) {
        if (path == row.selected || checking) return
        checking = true
        scope.launch {
            try {
                change = vm.prepareDownloadLocation(path, label)
            } finally {
                checking = false
            }
        }
    }

    val picker = rememberLauncherForActivityResult(LocalDownloadTree) { tree -> tree?.let { choose(it.toString(), null) } }
    val tell = LocalMessages.current
    val unavailable = stringResource(R.string.settings_picker_unavailable)
    fun openPicker() {
        val initial = row.selected.takeIf { it.isPublicDownloadFolder() }?.let(android.net.Uri::parse)
        if (dev.nori.music.logged("open download folder picker") { picker.launch(initial) } == null) tell(unavailable)
    }
    if (android.os.Build.VERSION.SDK_INT < 30) {
        Choice(row.copy(enabled = canChoose), divider = divider && status == null) { choose(it.value, it.label) }
    } else {
        val custom = row.selected.isPublicDownloadFolder()
        val cards = row.options.size > 1
        var showVolumes by remember { mutableStateOf(false) }
        Column(Modifier.selectableGroup().spotlight(row.key)) {
            Box {
                StorageOption(
                    stringResource(R.string.settings_internal_storage),
                    if (custom) null else if (row.selected.isNotEmpty()) row.shown else row.options.first().label.takeIf { cards },
                    selected = !custom, enabled = canChoose, chevron = cards,
                ) {
                    if (cards) showVolumes = true else choose("", row.options.first().label)
                }
                NoriPopover(showVolumes && cards && canChoose, { showVolumes = false }) {
                    row.options.forEach { option ->
                        PopoverItem(option.label, chosen = option.value == row.selected) {
                            showVolumes = false
                            choose(option.value, option.label)
                        }
                    }
                }
            }
            Hairline(startIndent = GROUP_INSET * 2 + GROUP_ICON)
            StorageOption(
                stringResource(R.string.settings_custom_folder),
                if (custom) row.shown else stringResource(R.string.settings_folder_hint),
                selected = custom, enabled = canChoose, chevron = true, onClick = ::openPicker,
            )
        }
    }

    NoriDialog(change, { change = null }) { pending ->
        when (pending) {
            DownloadLocationChange.Unsupported -> AlertCard(
                title = { Text(stringResource(R.string.settings_download_folder)) },
                text = { Text(stringResource(R.string.settings_choose_local_folder)) },
                dismissButton = { TextAction(stringResource(R.string.cancel), { change = null }) },
                confirmButton = { TextAction(stringResource(R.string.settings_choose_folder), { change = null; openPicker() }) },
            )
            is DownloadLocationChange.Keep -> AlertCard(
                title = { Text(pending.label, maxLines = 3, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis) },
                text = {
                    Text(stringResource(R.string.settings_public_downloads), Modifier.verticalScroll(rememberScrollState()))
                },
                dismissButton = { TextAction(stringResource(R.string.cancel), { change = null }) },
                confirmButton = {
                    TextAction(stringResource(R.string.settings_use_folder), { vm.changeDownloadLocation(pending.path, publicLabel = pending.label); change = null })
                },
            )
            is DownloadLocationChange.Move -> AlertCard(
                title = { Text(stringResource(R.string.settings_move_downloads_title)) },
                text = {
                    val detail = stringResource(R.string.settings_move_downloads_detail)
                    val warning = pending.publicLabel?.let { it + "\n\n" + stringResource(R.string.settings_public_downloads) + "\n\n" }.orEmpty()
                    Text(warning + detail, Modifier.verticalScroll(rememberScrollState()))
                },
                dismissButton = {
                    TextAction(stringResource(R.string.settings_keep_downloads_in_place), { vm.changeDownloadLocation(pending.path, publicLabel = pending.publicLabel); change = null })
                },
                confirmButton = {
                    TextAction(stringResource(R.string.settings_move_downloads), { vm.changeDownloadLocation(pending.path, moveExisting = true, publicLabel = pending.publicLabel); change = null })
                },
            )
        }
    }
    if (status != null) {
        val scheme = MaterialTheme.colorScheme
        Column(Modifier.padding(horizontal = GROUP_INSET, vertical = Space.tight), verticalArrangement = Arrangement.spacedBy(Space.tight)) {
            when (status) {
                is DownloadMove.Running -> {
                    Text(stringResource(R.string.settings_moving_downloads), style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                    LinearProgressIndicator(
                        progress = { status.progress },
                        modifier = Modifier.fillMaxWidth(),
                        color = scheme.onSurface,
                        trackColor = scheme.outlineVariant,
                    )
                }
                DownloadMove.Failed -> Text(stringResource(R.string.settings_move_downloads_failed), style = MaterialTheme.typography.bodySmall, color = scheme.error)
                DownloadMove.LocationFailed -> Text(stringResource(R.string.settings_download_location_failed), style = MaterialTheme.typography.bodySmall, color = scheme.error)
            }
        }
        if (divider) Hairline(startIndent = GROUP_INSET)
    }
}

/** Each group's icon; the groups themselves, their order and their words are SettingsPages.kt's. */
private fun groupIcon(id: String): ImageVector = when (id) {
    "servers" -> Iconoir.Server
    "playing" -> Iconoir.Play
    "sound" -> Iconoir.ControlSlider
    "look" -> Iconoir.Palette
    "lyrics" -> Iconoir.QuoteMessage
    "library" -> Iconoir.AlbumList
    "devices" -> Iconoir.Computer
    "data" -> Iconoir.CloudDownload
    "about" -> Iconoir.InfoCircle
    else -> Iconoir.Sparks
}

/** A titled group: small-caps label over a card of rows. */
@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    GroupLabel(title)
    GroupCard(content = content)
}

/** A row with a line of text and a button at its end: a count, an action. */
/**
 * What the compressor is taking off right now: a line and a bar. Read from the player only while this
 * page is [seen], the way the equalizer screen reads the limiter's meter, and dropped the moment it is
 * not: nothing ticks with the screen off. Its own scope, so a reading redraws only this row.
 */
@Composable
private fun CompressionMeter(enabled: Boolean, divider: Boolean) {
    var visible by remember { mutableStateOf(false) }
    val db = if (enabled && visible) meterReading(appViewModel<SettingsViewModel>().compressionDb) else 0f
    val active = db > 0.05f
    val scheme = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().onGloballyPositioned { visible = !it.boundsInWindow().isEmpty }
        .padding(horizontal = GROUP_INSET, vertical = 8.dp).alpha(if (enabled) 1f else DIMMED)) {
        // The words change only with the tenth of a dB they show; the bar moves far more finely.
        Text(
            remember(kotlin.math.round(db * 10f), say) { say.compression(db) },
            style = MaterialTheme.typography.labelMedium,
            color = if (active) scheme.onSurface else scheme.onSurfaceVariant,
        )
        val track = scheme.surfaceVariant
        val fill = scheme.onSurface
        // Full width is 20 dB of reduction, more than any preset takes off music.
        Spacer(
            Modifier.padding(top = 6.dp).fillMaxWidth().height(4.dp).drawBehind {
                val r = androidx.compose.ui.geometry.CornerRadius(size.height / 2f)
                drawRoundRect(track, cornerRadius = r)
                val w = size.width * (db / 20f).coerceIn(0f, 1f)
                if (w > 0f) drawRoundRect(fill, size = size.copy(width = w), cornerRadius = r)
            },
        )
    }
    if (divider) Hairline(startIndent = GROUP_INSET)
}

/**
 * A setting that does one thing: its words and its button. The whole row is what a remote's D-pad stops on, as
 * for every other row; only the small button at the end was, and a move up or down from a row the page's width
 * went past it to the next row, so "Check for updates" could not be reached. A finger has both.
 */
@Composable
private fun ActionRowSetting(row: SettingRow.Action, divider: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().spotlight(row.key).clickable(enabled = row.enabled, onClick = onClick)
            .padding(start = GROUP_INSET, end = 8.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).alpha(if (row.enabled) 1f else DIMMED)) {
            Text(row.title, style = MaterialTheme.typography.bodyLarge)
            Text(row.detail, style = MaterialTheme.typography.bodySmall, color = if (row.error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
        }
        TextAction(row.button, onClick, Modifier.focusProperties { canFocus = false }, enabled = row.enabled)
    }
    if (divider) Hairline(startIndent = GROUP_INSET)
}

/** Search reveals the effects row. Tapping the row itself opens Android's panel. */
private fun Nav.openSetting(link: SettingsLink?, onRow: () -> Unit) {
    when (link) {
        SettingsLink.EQUALIZER -> equalizer()
        SettingsLink.HOME_ROWS -> homeRows()
        SettingsLink.LYRICS_SOURCES -> settingsGroup("lyrics-sources")
        SettingsLink.DOWNLOADS -> downloads()
        SettingsLink.YOUR_DEVICES -> settingsGroup(YOUR_DEVICES)
        SettingsLink.SYSTEM_EFFECTS, null -> onRow()
    }
}

@Composable
fun SettingsScreen(vm: SettingsViewModel) {
    val nav = LocalNav.current
    var query by rememberKept { "" }
    val res = androidx.compose.ui.platform.LocalResources.current
    val config = LocalConfiguration.current
    // The parts the profile's rules open, which grow as a group's members open.
    val reported by vm.reportedRules.collectAsStateWithLifecycle()
    val groups = remember(config, reported) { vm.settingsGroups(res) }
    val perf = dev.nori.music.app.PerfHooks.recorder != null
    val supported = remember { BuildConfig.STORE || dev.nori.music.ffi.supportOffered() }
    Column {
        LargeTitle(say.settings)
        SearchField(query, { query = it }, stringResource(R.string.settings_search), Modifier.padding(horizontal = Space.gutter, vertical = 6.dp))
        if (query.isNotBlank()) {
            val p by vm.prefs.collectAsStateWithLifecycle()
            val facts by vm.settingsFacts.collectAsStateWithLifecycle()
            val search = remember(config, reported, p, facts) { lazy { vm.settingsSearch(res, p, facts) } }
            val results by produceState<List<SettingsHit>?>(null, search, query) {
                value = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) { search.value.find(query) }
            }
            val hits = results ?: return@Column
            val scroll = rememberLazyListState()
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                items(hits, key = { it.group + it.title }) { e ->
                    Column(Modifier.clickable {
                        nav.openSetting(e.link) {
                            if (e.group == "plugins") nav.plugins() else nav.settingsGroup(e.group, e.key)
                        }
                    }) {
                        Column(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 11.dp)) {
                            Text(e.title, style = MaterialTheme.typography.bodyLarge)
                            Text(
                                e.detail,
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                            )
                        }
                        Hairline(startIndent = Space.gutter, endIndent = Space.gutter)
                    }
                }
                if (hits.isEmpty()) item { EmptyNote(stringResource(R.string.settings_nothing_matches, query)) }
            }
            return@Column
        }
        // One card, in a plain column: a remote reaches its rows below the screen, which a lazy list's one item hid.
        val scroll = rememberScrollState()
        Column(Modifier.fadesUnderTitle(scroll).verticalScroll(scroll).padding(top = 8.dp, bottom = LocalChromeInset.current)) {
            GroupCard {
                groups.forEachIndexed { i, g ->
                    GroupRow(g.title, { nav.settingsGroup(g.id) }, wrapTitle = true, subtitle = g.summary, icon = groupIcon(g.id), chevron = true, divider = i < groups.lastIndex || perf || supported)
                    // Plugins go before About, the last group.
                    if (i == groups.lastIndex - 1) GroupRow(say.plugins, nav::plugins, wrapTitle = true, subtitle = say.pluginsSummary, icon = Iconoir.Sparks, chevron = true)
                }
                if (BuildConfig.STORE) WebSupportRow()
                else if (supported) GroupRow(say.supportTitle, nav::support, icon = Kanji.Seal, chevron = true, divider = perf)
                // Only the perf build has a recorder, and with it the last row (docs/developers/building.md).
                if (perf) GroupRow(say.performance, { nav.go("perf") }, subtitle = say.performanceDetail, icon = Iconoir.DashboardSpeed, chevron = true, divider = false)
            }
        }
    }
}

/** F-Droid opens the whole Support page in the browser, even without a service compiled into the app. */
@Composable
private fun WebSupportRow() {
    val context = LocalContext.current
    val tell = LocalMessages.current
    val site = remember { android.net.Uri.parse("https://support.nori.fm/") }
    var failed by rememberKept { false }
    GroupRow(say.supportTitle, {
        failed = !context.openScreen(Intent(Intent.ACTION_VIEW, site))
        if (failed) tell(say.word(R.string.sign_in_browser_failed))
    }, subtitle = site.host, icon = Kanji.Seal, divider = false) {
        if (failed) TextAction(say.word(R.string.jam_copy_link), { context.copyPrivateLink(site.toString(), say.word(R.string.jam_link_copied)) })
        else Icon(Iconoir.ShareIos, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** One group's page: its rows on their plates, scrolled to whichever row the search sent us to. */
@Composable
fun SettingsGroupScreen(vm: SettingsViewModel, id: String, highlight: String = "") {
    val nav = LocalNav.current
    val p by vm.prefs.collectAsStateWithLifecycle()
    val facts by vm.settingsFacts.collectAsStateWithLifecycle()
    // The page's facts, fetched while it is open: the songs AutoMix measured, what is stored on the
    // phone, the server's music folders.
    if (id == "data" && LocalPageOnTop.current) LifecycleStartEffect(vm, p.activeServerId, p.downloadFolders) {
        val storage = vm.watchStorage()
        onStopOrDispose { storage.cancel() }
    }
    if (id == "sound") LifecycleStartEffect(vm) { vm.soundPageShown(dev.nori.music.ffi.queue.SoundPage.SOUND, true); onStopOrDispose { vm.soundPageShown(dev.nori.music.ffi.queue.SoundPage.SOUND, false) } }
    LaunchedEffect(id, p.activeServerId) { if (id == "servers") vm.loadMusicFolders() }
    val res = androidx.compose.ui.platform.LocalResources.current
    val config = LocalConfiguration.current
    val reported by vm.reportedRules.collectAsStateWithLifecycle()
    // Built once for the whole page, again only when the settings, its facts, the profile's rules or the language change.
    val page = remember(id, p, facts, config, reported) { vm.settingsPage(id, p, facts, res) } ?: return
    val scroll = rememberScrollState()
    var target by remember { mutableIntStateOf(-1) }
    LaunchedEffect(target) { if (target >= 0) scroll.animateScrollTo((scroll.value + target - 400).coerceAtLeast(0)) }
    CompositionLocalProvider(LocalSpotlight provides SettingSpotlight(highlight.ifEmpty { null }) { y -> if (target < 0) target = y }) {
        Column(Modifier.verticalScroll(scroll)) {
            LargeTitle(page.title)
            when (id) {
                // The build's facts, then the rows the page builder made for About (the update check).
                "about" -> AboutContent({ title, content -> Section(title, content) }, { nav.settingsGroup("licences") }, vm::reportProblem) {
                    page.sections.forEach { s -> SettingsSectionRows(vm, s) }
                }
                "licences" -> LicencesContent { title, content -> Section(title, content) }
                YOUR_DEVICES -> YourDevices(vm)
                // Profiles that may be one account, over the profiles themselves.
                "servers" -> { MergeOffers(vm); page.sections.forEach { s -> SettingsSectionRows(vm, s) } }
                else -> page.sections.forEach { s -> SettingsSectionRows(vm, s, sound = id == "sound") }
            }
            if (page.sections.lastOrNull()?.id != SectionId.ADVANCED_OUTPUT) {
                Spacer(Modifier.height(Space.section + LocalChromeInset.current))
            }
        }
    }
}

/** The password a new backup is locked with ([restore] false), or the one a backup to restore was. */
@Composable
internal fun BackupPasswordDialog(restore: Boolean, onDismiss: () -> Unit, onDone: (String, Boolean) -> Unit) {
    var restorePlugins by rememberKept { !BuildConfig.STORE }
    var text by rememberKept(secret = true) { "" }
    AlertCard(
        title = { Text(if (restore) say.backupPassword else say.backupPasswordNew) },
        text = {
            Column {
                if (!restore) Text(say.backupPasswordNewText, Modifier.padding(bottom = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                FormField(text, { text = it }, Modifier.fillMaxWidth(), singleLine = true, masked = true, autofocus = true, onDone = { if (text.isNotEmpty()) onDone(text, restorePlugins) })
                if (restore && BuildConfig.STORE) {
                    Toggle(say.restorePlugins, say.pluginDownloadWarning, restorePlugins, divider = false) { restorePlugins = it }
                }
            }
        },
        confirmButton = { TextAction(if (restore) say.backupOpen else say.backupSave, { onDone(text, restorePlugins) }, enabled = text.isNotEmpty()) },
        dismissButton = { TextAction(say.cancel, onDismiss) },
    )
}

/** Its first [most] characters, counted as the core counts them: an emoji's two halves are never parted. */
internal fun String.atMost(most: Int): String = if (codePointCount(0, length) <= most) this else substring(0, offsetByCodePoints(0, most))

/**
 * A new name for what is called [name]; [shown] stands in the field while it is blank. [title] what it asks,
 * [note] a line under the field, [most] the characters it takes, [startButton] another action at the left.
 */
@Composable
internal fun RenameDialog(
    name: String, shown: String, onDismiss: () -> Unit, title: String = say.rename, note: String? = null, most: Int = Int.MAX_VALUE,
    startButton: (@Composable () -> Unit)? = null, onSave: (String) -> Unit,
) {
    var text by rememberKept { name }
    AlertCard(
        title = { Text(title) },
        text = {
            Column {
                FormField(text, { text = it.atMost(most) }, Modifier.fillMaxWidth().testTag("rename"), placeholder = { Text(shown) }, singleLine = true, autofocus = true, onDone = { onSave(text) })
                if (note != null) Text(note, Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        },
        confirmButton = { TextAction(say.save, { onSave(text) }) },
        dismissButton = { TextAction(say.cancel, onDismiss) },
        startButton = startButton,
    )
}

/** A lyrics service's key, asked on its row: saved, the service is on; a cleared PaxSenix key turns off every
 *  service that needs it; cancelled, nothing changes. */
@Composable
private fun KeyDialog(row: SettingRow.Ranked, onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var text by rememberKept(row.id, secret = true) { "" }
    AlertCard(
        title = { Text(say.serviceKey(row.title)) },
        text = {
            Column {
                Text(if (row.keySet) (if (row.keyed) say.paxsenixKeyChange else say.keyChange) else if (row.keyed) say.paxsenixKeyAsk else say.betterLyricsKeyAsk, Modifier.padding(bottom = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                FormField(text, { text = it }, Modifier.fillMaxWidth(), singleLine = true, masked = true, autofocus = true, onDone = { if (!row.keyed || row.keySet || text.isNotBlank()) onSave(text) })
            }
        },
        confirmButton = { TextAction(say.save, { onSave(text) }, enabled = !row.keyed || row.keySet || text.isNotBlank()) },
        dismissButton = { TextAction(say.cancel, onDismiss) },
    )
}

/** One section of a page as SettingsPages.kt laid it out; this only draws the rows and hands back what was picked. */
@Composable
internal fun SettingsSectionRows(vm: SettingsViewModel, section: SettingsSection, sound: Boolean = false) {
    val nav = LocalNav.current
    val context = LocalContext.current
    val p by vm.prefs.collectAsStateWithLifecycle()
    var editing by androidx.compose.runtime.saveable.rememberSaveable(stateSaver = ProfileOpen) { mutableStateOf<SavedServer?>(null) }
    fun edit(profile: SavedServer) { editing = profile.also(vm::openLogin) }
    val profileOptions = section.id == SectionId.ACCOUNTS && dev.nori.music.ffi.settings.SettingsPart.SERVER_OPTIONS in LocalRules.current.settings
    var group by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<String?>(null) }
    if (section.id == SectionId.ACCOUNTS) {
        if (group != null && p.servers.none { it.id == group }) LaunchedEffect(group) { group = null }
        GroupProfiles(vm, group, editing == null, { group = null }, if (profileOptions) ::edit else null)
    }
    // A clearing that asks first: the downloads, or lyrics that are fetched again song by song from somebody else's services.
    var clearing by rememberKept<SettingCommand?>(p.activeServerId) { null }
    // Android tells an app of a Bluetooth device connecting only with this permission: asked as the switch turns on.
    val askBluetooth = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted -> if (granted) { vm.set("playOnBluetooth", "true"); vm.readOutputNames() } }
    val bluetoothAllowed = { android.os.Build.VERSION.SDK_INT < 31 || androidx.core.content.ContextCompat.checkSelfPermission(context, android.Manifest.permission.BLUETOOTH_CONNECT) == android.content.pm.PackageManager.PERMISSION_GRANTED }
    NoriDialog(editing, { editing = null }, DialogStyle.Page) { e -> LoginScreen(vm, e) { editing = null } }
    // A backup's file, picked first; its password is asked next (`restore`: a backup to open).
    var backupFile by rememberKept<Pair<android.net.Uri, Boolean>?> { null }
    val saveBackup = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri -> if (uri != null) backupFile = uri to false }
    val openBackup = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> if (uri != null) backupFile = uri to true }
    NoriDialog(backupFile, { backupFile = null }) { (uri, restore) ->
        BackupPasswordDialog(restore, { backupFile = null }) { password, plugins ->
            if (restore) vm.restoreBackup(uri, password, plugins) else vm.makeBackup(uri, password)
            backupFile = null
        }
    }
    fun open(to: SettingsLink) = nav.openSetting(to) {
        runCatching {
            context.startActivity(
                Intent(AudioEffect.ACTION_DISPLAY_AUDIO_EFFECT_CONTROL_PANEL).putExtra(AudioEffect.EXTRA_PACKAGE_NAME, context.packageName)
                    .putExtra(AudioEffect.EXTRA_CONTENT_TYPE, AudioEffect.CONTENT_TYPE_MUSIC),
            )
        }
    }
    fun act(action: SettingCommand) {
        when (action) {
            SettingCommand.SYNC_LIBRARY -> vm.syncLibrary()
            SettingCommand.CLEAR_STREAM -> vm.clearStreamCache()
            SettingCommand.CLEAR_COVERS -> vm.clearCovers()
            SettingCommand.CLEAR_DOWNLOADS, SettingCommand.CLEAR_LYRICS -> clearing = action
            SettingCommand.CHECK_UPDATE -> vm.checkForUpdates()
            SettingCommand.UPDATE_NOW -> vm.updateNow()
            SettingCommand.CANCEL_UPDATE -> vm.cancelUpdate()
            SettingCommand.PAIR_DEVICE -> nav.go("pair-device")
            SettingCommand.MAKE_BACKUP -> saveBackup.launchPicker(dev.nori.music.ffi.backup.backupFileName())
            SettingCommand.RESTORE_BACKUP -> openBackup.launchPicker(arrayOf("*/*"))
        }
    }
    NoriDialog(clearing, { clearing = null }) { action ->
        val downloads = action == SettingCommand.CLEAR_DOWNLOADS
        // As it was when asked: the card fades out while the size falls.
        val lyrics = remember { Fmt.bytes(vm.settingsFacts.value.storage.lyricsBytes) }
        AlertCard(
            title = { Text(stringResource(if (downloads) R.string.settings_clear_downloads_title else R.string.settings_clear_lyrics_title)) },
            text = { Text(if (downloads) stringResource(R.string.settings_clear_downloads_text) else stringResource(R.string.settings_clear_lyrics_text, lyrics)) },
            confirmButton = { TextAction(stringResource(R.string.settings_clear), { if (downloads) vm.clearDownloads() else vm.clearLyrics(); clearing = null }, destructive = downloads) },
            dismissButton = { TextAction(say.cancel, { clearing = null }) },
        )
    }
    // A ranked row held and dragged (the profiles; the lyrics services, one list whether on or off): which
    // one, in what order the rows were when it was picked up and where it would go, how far the finger has
    // gone, and each row's height (they differ: a service's line runs to two or three), which places are
    // measured in. The order is only changed when it is let go, in one step: moving a row's composition
    // while a finger is on it cancels the gesture, and the rest of the drag then scrolled the page instead.
    var drag by remember { mutableStateOf<RankDrag?>(null) }
    // A profile dropped on another in no group: the two, and the new group's name asked.
    var grouping by rememberKept<Pair<String, String>?> { null }
    NoriDialog(grouping, { grouping = null }) { (onto, id) ->
        RenameDialog("", say.newGroup, { grouping = null }, title = say.newGroup) { name -> grouping = null; if (name.isNotBlank()) vm.groupProfiles(onto, id, name) }
    }
    var placing by rememberKept<ProfileMove?> { null }
    ProfileMoveAsk(vm, placing) { placing = it }
    /** Profile [id] dropped on [onto]: it joins the group, or the two make a new one. */
    fun dropped(id: String, onto: String) = when (vm.profileDrop(id, onto)) {
        dev.nori.music.ffi.ProfileDrop.INTO -> placing = profileMove(vm, id, dev.nori.music.ffi.settings.ProfilePlace.Group(onto, null))
        dev.nori.music.ffi.ProfileDrop.NEW_GROUP -> grouping = onto to id
        null -> {}
    }
    var fingerY by remember { mutableFloatStateOf(0f) }
    val heights = remember { androidx.compose.runtime.mutableStateMapOf<String, Float>() }
    /** Where row [id] starts, in pixels from the first, with the rows in [list]'s order. */
    fun top(list: List<String>, id: String): Float { var y = 0f; for (o in list) { if (o == id) break; y += heights[o] ?: 0f }; return y }
    val order = section.rows.filterIsInstance<SettingRow.Placed>().map { it.id }
    val orderNow by androidx.compose.runtime.rememberUpdatedState(order)
    val shown = drag?.shown ?: order
    // Once the page shows the core's answer to the drop, the drag is over: the order shown, or another
    // the core placed it in (the rows then glide there).
    drag?.let { d -> if (!d.active && (d.shown == order || order != d.from)) androidx.compose.runtime.SideEffect { drag = null } }
    var showDetails by rememberKept(section.title) { false }
    var keying by rememberKept<SettingRow.Ranked?> { null }
    NoriDialog(keying, { keying = null }) { row -> KeyDialog(row, { keying = null }) { v -> vm.set(row.keyName, v); keying = null } }
    // Each row is drawn at its place in the order shown, gliding there, while it is laid out in the core's:
    // the neighbours make way as the held row passes them, and when it is let go it settles into its place
    // as the core's order catches up, with nothing jumping at either end. [content] puts the modifier that
    // picks the row up where a long press should, anywhere on it like the home page's rows (a plain drag
    // scrolls the page, and never moves a row); it picks nothing up where the row is not [movable].
    @Composable
    fun Placing(row: SettingRow.Placed, movable: Boolean, content: @Composable (Modifier) -> Unit) {
        val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
        // The held row is lifted over its neighbours, so it needs the plate's own colour behind its words.
        val plate = MaterialTheme.colorScheme.surfaceContainer
        val raised = MaterialTheme.colorScheme.surfaceContainerHighest
        val scope = rememberCoroutineScope()
        val mine = drag?.id == row.id
        val target = drag?.onto == row.id
        val following = mine && drag?.active == true
        // Where it is drawn, from the top of the list: it glides to its place in the order shown when a
        // drag moves it, and is simply there when anything else does (rows being measured, a page
        // opening). Not restarted when the drag ends, so a row settling finishes its glide.
        val shownY = top(shown, row.id)
        val slot = remember { androidx.compose.animation.core.Animatable(shownY) }
        // Whether a drag moved it is read here, in the composition that moved it: by the time the effect
        // starts the core may already have taken the drop and ended the drag.
        val glide = drag != null
        LaunchedEffect(shownY, following) {
            if (following) return@LaunchedEffect
            if (!glide) slot.snapTo(shownY)
            else slot.animateTo(shownY, AppMotion.settle())
        }
        // Picked up and put down over a moment, not in a frame: its lift, shadow and plate.
        val lift = androidx.compose.animation.core.animateFloatAsState(
            if (following) 1f else 0f, AppMotion.fadeIn(), label = "lift",
        )
        val above by remember { androidx.compose.runtime.derivedStateOf { lift.value > 0f } }
        Column(
            Modifier.fillMaxWidth()
                .zIndex(if (mine || above) 1f else 0f)
                .graphicsLayer {
                    val at = if (following) top(drag?.from ?: order, row.id) + fingerY else slot.value
                    translationY = at - top(order, row.id)
                    val l = lift.value
                    shadowElevation = 14f * l; scaleX = 1f + 0.02f * l; scaleY = 1f + 0.02f * l
                }
                .drawBehind {
                    lift.value.takeIf { it > 0f }?.let { drawRect(plate.copy(alpha = plate.alpha * it)) }
                    // A profile held over it: it is raised to take it.
                    if (target) drawRect(raised)
                }
                .onGloballyPositioned { val h = it.size.height.toFloat(); if (heights[row.id] != h) heights[row.id] = h },
        ) {
            val pickUp = if (!movable) Modifier else Modifier.pointerInput(row.id) {
                /** The drag over, the rows back as they were. */
                fun home(d: RankDrag) { drag = d.copy(to = d.home, onto = null, active = false) }
                detectDragGesturesAfterLongPress(
                    onDragStart = {
                        drag = RankDrag(row.id, orderNow, orderNow.indexOf(row.id), active = true); fingerY = 0f
                        haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                    },
                    onDragEnd = {
                        val d = drag ?: return@detectDragGesturesAfterLongPress
                        // From where the finger left it; the core is told once, where it was dropped.
                        scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { slot.snapTo(top(d.from, row.id) + fingerY) }
                        val place = d.place
                        when {
                            d.onto != null -> { home(d); dropped(row.id, d.onto) }
                            row is SettingRow.Ranked -> if (d.to == d.home || vm.placeRanked(row, d.to)) drag = d.copy(active = false) else home(d)
                            // A move that asks first, or that the core doesn't make, leaves the rows as they were.
                            place == null -> home(d)
                            else -> {
                                drag = d.copy(active = false)
                                placing = profileMove(vm, row.id, place) { drag?.let(::home) }
                                if (placing != null) home(d)
                            }
                        }
                    },
                    onDragCancel = {
                        val d = drag ?: return@detectDragGesturesAfterLongPress
                        scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { slot.snapTo(top(d.from, row.id) + fingerY) }
                        home(d)
                    },
                ) { change, moved ->
                    change.consume()
                    fingerY += moved.y
                    val d = drag ?: return@detectDragGesturesAfterLongPress
                    val edge = top(d.from, row.id) + fingerY
                    val foot = edge + (heights[row.id] ?: 0f)
                    val middle = edge + (heights[row.id] ?: 0f) / 2f
                    // A profile's middle over the middle of another it can be dropped on: it goes there, and
                    // the rows stay where they are.
                    val onto = if (row !is SettingRow.Server || row.members != null) null else d.shown.firstOrNull { o ->
                        val y = top(d.shown, o)
                        val h = heights[o] ?: 0f
                        o != d.id && middle in (y + h * DROP_EDGE)..(y + h * (1 - DROP_EDGE)) && vm.profileDrop(row.id, o) != null
                    }
                    if (onto != d.onto) {
                        drag = d.copy(onto = onto)
                        if (onto != null) haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                    }
                    if (onto != null) return@detectDragGesturesAfterLongPress
                    // The rows over it: each one before it whose middle its top edge has not come up past,
                    // and each one after it whose middle its foot has gone down past.
                    // One it could be dropped on keeps its middle for that: it is passed only once the held
                    // row's middle has gone beyond it.
                    var to = 0
                    d.from.forEachIndexed { at, o ->
                        if (o == d.id) return@forEachIndexed
                        val y = top(d.from, o)
                        val h = heights[o] ?: 0f
                        val takes = row is SettingRow.Server && row.members == null && vm.profileDrop(row.id, o) != null
                        val passed = when {
                            !takes -> if (at < d.home) edge > y + h / 2f else foot > y + h / 2f
                            at < d.home -> middle > y + h * DROP_EDGE
                            else -> middle > y + h * (1 - DROP_EDGE)
                        }
                        if (passed) to++
                    }
                    if (to == d.asked) return@detectDragGesturesAfterLongPress
                    val slotAt = if (row is SettingRow.Server) vm.profileSlot(row.id, to) else null
                    val next = d.copy(to = slotAt?.at?.toInt() ?: to, asked = to, onto = null, place = slotAt?.to)
                    if (next.to != d.to || next.place != d.place) haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                    drag = next
                }
            }
            content(pickUp)
        }
    }
    // Each row under a key of its own, so a ranked row moved in the core's order is the same row, its
    // glide and lift carried with it: keyed inside the `when` instead, a moved row began again from
    // nothing and was drawn at its new place in one frame.
    @Composable
    fun RowOf(at: Int, row: SettingRow, divider: Boolean) = androidx.compose.runtime.key((row as? SettingRow.Placed)?.id ?: "#$at") {
            when (row) {
                // Without the permission (settings restored on a new phone) it cannot play on a connection: shown off, a tap asks.
                is SettingRow.Toggle -> Toggle(row.title, row.detail, row.on && (row.name != "playOnBluetooth" || bluetoothAllowed()), enabled = row.enabled, key = row.key, divider = divider) { on ->
                    if (on && row.name == "playOnBluetooth" && !bluetoothAllowed()) askBluetooth.launch(android.Manifest.permission.BLUETOOTH_CONNECT) else vm.set(row.name, on.toString())
                }
                is SettingRow.Choice -> if (row.name == "downloadFolder") DownloadLocationChoice(vm, row, divider)
                    else Choice(row, divider) { vm.set(row.name, it.value) }
                is SettingRow.ChipChoice -> ChipChoice(row, divider) { v -> vm.set(row.name, v) }
                is SettingRow.Flags -> Flags(row, divider) { v -> vm.set(row.name, v) }
                is SettingRow.Note -> Text(row.text, Modifier.padding(horizontal = GROUP_INSET, vertical = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                is SettingRow.Link -> GroupRow(
                    row.title, if (row.enabled) ({ open(row.to) }) else null,
                    Modifier.spotlight(row.key).alpha(if (row.dimmed || !row.enabled) DIMMED else 1f),
                    value = row.status, chevron = true, divider = divider, wrapTitle = true,
                )
                is SettingRow.Action -> ActionRowSetting(row, divider) { act(row.action) }
                is SettingRow.Usage -> UsageBar(row, divider)
                is SettingRow.Info -> GroupRow(row.title, modifier = Modifier.spotlight(row.key), subtitle = row.detail, divider = divider, wrapTitle = true)
                is SettingRow.Slider -> {
                    Text(row.label, Modifier.spotlight(row.key).padding(start = GROUP_INSET, end = GROUP_INSET, top = 10.dp).alpha(if (row.enabled) 1f else DIMMED), style = MaterialTheme.typography.bodySmall)
                    // A slider with a level is edited in place on every step, like the equalizer's.
                    NoriSlider(row.value, row.min..row.max, { v -> row.level?.let { vm.setLevel(it, v) } ?: vm.set(row.name, v.toString()) }, Modifier.padding(horizontal = GROUP_INSET), enabled = row.enabled, centred = row.centred, insetThumb = true)
                    if (divider) Hairline(startIndent = GROUP_INSET)
                }
                is SettingRow.CompressionMeter -> CompressionMeter(row.enabled, divider)
                is SettingRow.Seasons -> SeasonPicker(row) { v -> vm.set(row.name, v) }
                is SettingRow.Server -> p.servers.firstOrNull { it.id == row.id }?.let { profile ->
                    var picking by rememberKept(row.id) { false }
                    ProfileIconPicker(vm, profile.takeIf { picking }) { picking = false }
                    Placing(row, movable = profileOptions) { pickUp ->
                        ProfileLine(
                            vm, profile, active = false, divider = divider && row.libraries.isEmpty(), pickUp.testTag("profile-${row.id}"), called = row.label, detail = row.detail,
                            onMark = if (profileOptions) ({ picking = true }) else null,
                            trailing = {
                                if (row.members != null) GroupMarks(vm, row.members)
                                if (profileOptions) ProfileActions(vm, profile, row.label, onEdit = { edit(profile) })
                            },
                            onClick = when {
                                row.members != null -> ({ group = profile.id })
                                profileOptions -> ({ edit(profile) })
                                else -> null
                            },
                        )
                        // The server's own libraries, under it: which of them the app shows.
                        if (row.libraries.isNotEmpty()) Column(Modifier.fillMaxWidth().padding(start = GROUP_INSET, end = GROUP_INSET, bottom = 12.dp)) {
                            Text(row.note, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            androidx.compose.foundation.layout.FlowRow(
                                Modifier.padding(top = 8.dp),
                                horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) { row.libraries.forEach { l -> Chip(l.label, l.on) { vm.set(l.name, l.tapped) } } }
                        }
                        if (divider && row.libraries.isNotEmpty()) Hairline(startIndent = GROUP_INSET)
                    }
                }
                is SettingRow.AddServer -> GroupRow(row.title, { vm.openLogin(null); editing = vm.newProfile() }, icon = Iconoir.Plus, divider = divider)
                // The switch still turns the service on or off where it stands with a tap.
                is SettingRow.Ranked -> Placing(row, movable = true) { pickUp ->
                    Row(
                        Modifier.fillMaxWidth().spotlight(row.key).then(pickUp).padding(start = GROUP_INSET, top = 12.dp, bottom = 12.dp, end = GROUP_INSET),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f).padding(end = 14.dp)) {
                            Text(row.title, style = MaterialTheme.typography.bodyLarge, color = if (row.on) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant)
                            if (showDetails) Text(row.detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            // Under the words, in line with them: a key is set where the service is.
                            val keyLabel = when (row.keyButton) { KeyAction.CHANGE -> say.changeKey; KeyAction.ADD -> say.addKey; KeyAction.NONE -> null }
                            if (keyLabel != null) Text(
                                keyLabel, Modifier.padding(top = 6.dp).clickable { keying = row },
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                        NoriSwitch(row.on, { on -> if (on && row.asksKey) keying = row else vm.set(row.name, on.toString()) })
                    }
                    if (divider) Hairline(startIndent = GROUP_INSET)
                }
            }
    }
    // The season picker stands on the page above the group's card.
    val (seasons, rows) = section.rows.partition { it is SettingRow.Seasons }
    seasons.forEachIndexed { at, row -> RowOf(at, row, divider = false) }
    if (rows.isEmpty()) return
    @Composable
    fun Controls(rows: List<SettingRow>) {
        rows.forEachIndexed { at, row ->
            if (row in section.nested) {
                Column(Modifier.padding(start = 20.dp)) { RowOf(at, row, divider = at < rows.lastIndex) }
            } else {
                RowOf(at, row, divider = at < rows.lastIndex)
            }
        }
    }
    if (section.id == SectionId.DOWNLOADS && android.os.Build.VERSION.SDK_INT >= 30) {
        val location = rows.filterIsInstance<SettingRow.Choice>().firstOrNull { it.name == "downloadFolder" }
        if (location != null) {
            if (rows.size > 1) Section(section.title) { Controls(rows - location) }
            Section(location.title) { DownloadLocationChoice(vm, location, divider = false) }
            return
        }
    }
    if (section.id == SectionId.ADVANCED_OUTPUT) {
        AdvancedOutput(section) { Controls(rows) }
        return
    }
    if (rows.any { it is SettingRow.Ranked }) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            GroupLabel(section.title, Modifier.weight(1f))
            Row(
                Modifier.padding(end = Space.gutter).clickable { showDetails = !showDetails }.padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(say.details, style = MaterialTheme.typography.labelLarge)
                Icon(if (showDetails) Iconoir.NavArrowDown else Iconoir.NavArrowRight, null, Modifier.size(16.dp))
            }
        }
    } else if (sound && section.id == SectionId.OUTPUT) {
        val devices by vm.deviceRows.collectAsStateWithLifecycle()
        val current = devices.firstOrNull { it.current }
        GroupLabel(current?.let { say.outputDescription(it.port, it.givenName) } ?: section.title)
    } else if ((rows.first() as? SettingRow.Link)?.title != section.title) GroupLabel(section.title)
    else if (section.id == SectionId.EQUALIZER) Spacer(Modifier.height(10.dp))
    GroupCard { Controls(rows) }
}

/** Open the group before a search result reports its position. A tap reveals the group itself. */
@Composable
private fun AdvancedOutput(section: SettingsSection, content: @Composable ColumnScope.() -> Unit) {
    val sought = LocalSpotlight.current.key
    val key = settingKey(section.title)
    var opened by androidx.compose.runtime.saveable.rememberSaveable(sought) { mutableStateOf<Boolean?>(null) }
    val expanded = opened ?: (sought != null && (key == sought || section.rows.any {
        when (it) {
            is SettingRow.Toggle -> it.key == sought
            is SettingRow.Choice -> it.key == sought
            is SettingRow.Slider -> it.key == sought
            else -> false
        }
    }))
    val reveal = remember { BringIntoViewRequester() }
    // Include the floating navigation bar in the space scrolled into view.
    GroupCard(Modifier.bringIntoViewRequester(reveal).padding(top = 10.dp, bottom = Space.section + LocalChromeInset.current)) {
        GroupRow(section.title, { opened = !expanded }, Modifier.spotlight(key), divider = expanded) {
            Icon(if (expanded) Iconoir.NavArrowUp else Iconoir.NavArrowDown, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (expanded) {
            content()
            if (opened == true) LaunchedEffect(Unit) { reveal.bringIntoView() }
        }
    }
}

/** The held row moves to [to] unless it is over a drop target [onto]. */
private data class RankDrag(
    val id: String, val from: List<String>, val to: Int, val active: Boolean, val asked: Int = to,
    val onto: String? = null, val place: dev.nori.music.ffi.settings.ProfilePlace? = null,
) {
    val home = from.indexOf(id)
    val shown = (from - id).toMutableList().apply { add(to, id) }
}

/** How far into a row, as a share of its height from either edge, a profile held over it starts being dropped on it. */
private const val DROP_EDGE = 0.25f

/** Where the downloads are in [SettingRow.Usage.parts]. */
private const val DOWNLOADS_PART = 1

/** What is stored on this device: the total, one bar split by kind, and a line per kind with its dot. */
@Composable
private fun UsageBar(row: SettingRow.Usage, divider: Boolean) {
    val total = row.parts.sumOf { it.bytes }.coerceAtLeast(1)
    // The core's accents (`usage_accents`), then a share of the ink.
    val colors = row.accents.map(::Color) + MaterialTheme.colorScheme.onSurfaceVariant
    Column(Modifier.fillMaxWidth().spotlight(row.key).padding(horizontal = GROUP_INSET, vertical = 12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(row.title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
            Text(row.total, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Row(
            Modifier.padding(top = 10.dp, bottom = 10.dp).fillMaxWidth().height(10.dp).clip(androidx.compose.foundation.shape.RoundedCornerShape(5.dp))
                .background(MaterialTheme.colorScheme.outlineVariant),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            row.parts.forEachIndexed { i, p ->
                if (p.bytes > 0) Box(Modifier.weight(p.bytes.toFloat() / total).fillMaxHeight().background(colors[i % colors.size]))
            }
        }
        row.parts.forEachIndexed { i, p ->
            Row(Modifier.padding(vertical = 2.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(8.dp).clip(androidx.compose.foundation.shape.CircleShape).background(colors[i % colors.size]))
                Text(p.label, Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(p.size, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // The downloads, each profile's under them, in from the dot.
            if (i == DOWNLOADS_PART) row.byProfile.forEach { d ->
                Row(Modifier.padding(start = 16.dp, top = 1.dp, bottom = 1.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(d.label, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                    Text(d.size, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
    if (divider) Hairline(startIndent = GROUP_INSET)
}
