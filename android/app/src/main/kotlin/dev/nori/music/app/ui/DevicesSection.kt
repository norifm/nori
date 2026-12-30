package dev.nori.music.app.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.DeviceRow
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.devices.OutputGlyph
import dev.nori.music.ffi.devices.OutputPort
import dev.nori.music.ffi.devices.outputLook
import dev.nori.music.playback.DeviceSound

/**
 * The equalizer's list of output devices, each with the sound it gets: the one playing now, the phone
 * speaker, and every pair of headphones or DAC seen before. Tapping one chooses its sound.
 */
@Composable
fun DevicesSection(vm: SettingsViewModel) {
    val rows by vm.deviceRows.collectAsStateWithLifecycle()
    val p by vm.prefs.collectAsStateWithLifecycle()
    var picking by remember { mutableStateOf<String?>(null) }
    NoriSheet(rows.firstOrNull { it.output == picking }, { picking = null }, skipPartiallyExpanded = false) { d -> DeviceSheet(vm, d) { picking = null } }
    val pick = { d: DeviceRow -> vm.clearAssignError(); picking = d.output }

    val current = rows.firstOrNull { it.current }
    val others = rows.filterNot { it.current }
    if (current != null) {
        GroupLabel(say.playingOn)
        GroupCard {
            AnimatedRows(listOf(current), { it.output }) { d -> DeviceItem(d, divider = false) { pick(d) } }
        }
    }
    if (others.isNotEmpty()) {
        GroupLabel(if (current != null) say.otherDevices else say.devices)
        GroupCard {
            AnimatedRows(others, { it.output }) { d -> DeviceItem(d, divider = d != others.last()) { pick(d) } }
        }
    }
    // Android keeps the names given in its settings behind the Bluetooth permission: asked for only from here.
    var named by remember { mutableStateOf(vm.outputNamesAllowed()) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted -> named = granted; if (granted) vm.readOutputNames() }
    AnimatedVisibility(!named && rows.any { it.port == OutputPort.BLUETOOTH }, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
        GroupCard(Modifier.padding(top = 10.dp)) {
            GroupRow(say.bluetoothNames, { ask.launch(android.Manifest.permission.BLUETOOTH_CONNECT) }, icon = Iconoir.Bluetooth, chevron = true, divider = false)
        }
    }
    AnimatedVisibility(!p.profilePerOutput, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
        Text(
            say.devicesNote,
            Modifier.padding(horizontal = Space.gutter, vertical = 6.dp),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error,
        )
    }
}

/** The playing device leads with its glyph in the accent and has its sound beside its kind; the others keep the sound at the end. */
@Composable
private fun DeviceItem(d: DeviceRow, divider: Boolean = true, onClick: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    Column {
        Row(
            Modifier.fillMaxWidth().clickable(onClick = onClick).padding(start = 14.dp, end = 10.dp, top = 11.dp, bottom = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (d.current) {
                val glyph = remember(d.output) { outputLook(d.output).glyph }
                Icon(outputIcon(glyph, LocalTv.current), null, Modifier.padding(end = 14.dp).size(20.dp), tint = scheme.primary)
            }
            Column(Modifier.weight(1f)) {
                Text(d.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (d.current) {
                    Text(listOfNotNull(d.kind, d.sound).joinToString(" · "), style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                } else {
                    d.kind?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                }
            }
            if (!d.current) {
                // The sound it gets cross-fades when it changes rather than being swapped in one frame. A long
                // profile name is capped so it can't squeeze the device's name.
                Crossfade(d.sound, Modifier.padding(start = 12.dp).widthIn(max = 140.dp), animationSpec = AppMotion.fadeIn(), label = "sound") { sound ->
                    Text(sound, style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            Icon(Iconoir.NavArrowRight, null, Modifier.padding(start = 6.dp).size(19.dp), tint = scheme.onSurfaceVariant.copy(alpha = 0.7f))
        }
        if (divider) Hairline(startIndent = 14.dp)
    }
}

/** The glyph for how an output is connected. */
internal fun outputIcon(glyph: OutputGlyph, tv: Boolean): ImageVector = when (glyph) {
    OutputGlyph.PHONE -> if (tv) Iconoir.Tv else Iconoir.SmartphoneDevice
    OutputGlyph.HEADPHONES -> Iconoir.Headset
    OutputGlyph.BLUETOOTH -> Iconoir.Bluetooth
    OutputGlyph.CAST -> Iconoir.Airplay
}

private class Shown<T>(item: T, val key: String, val state: MutableTransitionState<Boolean>) {
    var item by mutableStateOf(item)
}

/**
 * A short list whose rows unfold in when they join and fold away when they leave. What is there when it
 * first draws is simply there; only later changes move.
 */
@Composable
internal fun <T> AnimatedRows(items: List<T>, key: (T) -> String, content: @Composable (T) -> Unit) {
    val holder = remember { arrayOfNulls<List<Shown<T>>>(1) }
    val rows = remember(items) {
        val old = holder[0]
        val byKey = old.orEmpty().associateBy { it.key }
        val next = items.map { item ->
            val k = key(item)
            byKey[k]?.also { it.item = item; it.state.targetState = true }
                ?: Shown(item, k, MutableTransitionState(old == null).apply { targetState = true })
        }.toMutableList()
        val keys = next.mapTo(HashSet()) { it.key }
        old.orEmpty().forEachIndexed { i, r ->
            if (r.key !in keys && (r.state.currentState || r.state.targetState)) {
                r.state.targetState = false
                next.add(minOf(i, next.size), r)
            }
        }
        holder[0] = next
        next
    }
    rows.forEach { r ->
        key(r.key) {
            AnimatedVisibility(r.state, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                content(r.item)
            }
        }
    }
}

/** What one device gets: nothing chosen, flat, left alone, a saved profile, or a curve from AutoEQ. The inside of a [NoriSheet]. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DeviceSheet(vm: SettingsViewModel, d: DeviceRow, onDone: () -> Unit) {
    val p by vm.prefs.collectAsStateWithLifecycle()
    val profiles by vm.profiles.collectAsStateWithLifecycle()
    val eq by vm.autoEq.collectAsStateWithLifecycle()
    val busy by vm.assigning.collectAsStateWithLifecycle()
    val error by vm.assignError.collectAsStateWithLifecycle()
    val suggested by produceState(emptyList<dev.nori.music.ffi.model.AutoEqEntry>(), d.output, eq.count) { value = vm.autoEqFor(d.output) }
    var query by remember { mutableStateOf("") }
    // Which profiles it offers and whether it can be forgotten are the core's (device_sheet); what it says, Say's.
    val sheet = remember(d.output, d.current, profiles) {
        dev.nori.music.ffi.devices.deviceSheet(d.output, d.current, profiles.map { it.name })
    }
    val intro = remember(d.kind, say) { say.deviceIntro(d.kind) }
    val automatic = say.deviceAutomatic(p.autoEqEnabled && p.thirdPartyLookups, p.autoEqAuto && p.profilePerOutput)
    val curves = if (!eq.tooShort && eq.query == query) eq.hits else suggested
    val pick = { c: DeviceSound.Choice -> vm.assignDevice(d.output, c, onDone) }
    // While a plugin controls these headphones, all of it under their sound.
    val plugins: dev.nori.music.app.vm.PluginsViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val controlled by plugins.controlled.collectAsStateWithLifecycle()
    val controls = remember(controlled, d.output) { if (controlled.isEmpty()) null else dev.nori.music.ffi.plugins.controlledOnOutput(controlled, d.output) }

    LazyColumn(Modifier.remoteRestores().windowInsetsPadding(gestureBarRoom)) {
        item("head") {
            Column {
                SheetTitle(d.name)
                Text(
                    intro,
                    Modifier.padding(start = Space.gutter, end = Space.gutter, bottom = 6.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        item("choices") {
            GroupCard {
                Option(say.automatic, automatic, d.choice == DeviceSound.Choice.Automatic) { pick(DeviceSound.Choice.Automatic) }
                Option(say.flat, say.flatDetail, d.choice == DeviceSound.Choice.Flat) { pick(DeviceSound.Choice.Flat) }
                Option(say.noProcessing, say.noProcessingDetail, d.choice == DeviceSound.Choice.Bypass) { pick(DeviceSound.Choice.Bypass) }
                Option(say.leaveAsIs, say.leaveAsIsDetail, d.choice == DeviceSound.Choice.Quiet, divider = sheet.profiles.isNotEmpty()) { pick(DeviceSound.Choice.Quiet) }
                sheet.profiles.forEachIndexed { i, name ->
                    Option(name, say.savedProfile, d.choice == DeviceSound.Choice.Profile(name), divider = i < sheet.profiles.lastIndex) { pick(DeviceSound.Choice.Profile(name)) }
                }
            }
        }
        controls?.let { c -> item("plugin-device") { Column(Modifier.padding(top = 16.dp)) { ControlledDevicePage(plugins, c) } } }
        item("curves") { GroupLabel(say.autoeqCurves) }
        if (eq.count == 0) item("download") {
            DownloadHeadphones(vm, eq.busy)
        } else item("search") {
            SearchField(query, { q -> query = q; vm.searchAutoEq(q) }, remember(eq.count, say) { say.autoeqSearch(eq.count) }, Modifier.padding(horizontal = Space.gutter, vertical = 6.dp))
        }
        if (curves.isNotEmpty()) item("curve-list") {
            GroupCard {
                curves.forEachIndexed { i, e ->
                    Option(e.name, remember(e, say) { say.autoeqCaption(e) }, false, divider = i < curves.lastIndex) { pick(DeviceSound.Choice.Curve(e)) }
                }
            }
        }
        item("status") {
            Column {
                AnimatedVisibility(busy == d.output, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                    Box(Modifier.fillMaxWidth().padding(12.dp), Alignment.Center) { LoadingDots() }
                }
                AnimatedVisibility(error != null || eq.error != null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                    Text(error ?: eq.error.orEmpty(), Modifier.padding(horizontal = Space.gutter, vertical = 8.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        if (sheet.canForget) item("forget") {
            GroupCard {
                GroupRow(say.forgetDevice, { vm.forgetDevice(d.output); onDone() }, icon = Iconoir.Trash, divider = false)
            }
        }
    }
}

@Composable
private fun Option(title: String, subtitle: String?, selected: Boolean, divider: Boolean = true, onClick: () -> Unit) {
    GroupRow(
        title, onClick, subtitle = subtitle, divider = divider,
        trailing = {
            AnimatedVisibility(selected, enter = AppMotion.appear(), exit = AppMotion.vanish()) {
                Icon(Iconoir.Check, say.chosen, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurface)
            }
        },
    )
}
