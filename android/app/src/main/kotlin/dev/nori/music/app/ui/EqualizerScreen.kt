package dev.nori.music.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Surface
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.drawText
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.layout.height
import kotlin.math.roundToInt
import androidx.compose.runtime.produceState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.compose.runtime.collectAsState
import dev.nori.music.ffi.settings.EqLevel
import dev.nori.music.ffi.settings.EqMode
import dev.nori.music.ffi.settings.SoundBand
import dev.nori.music.ffi.settings.StoredPrefs
import dev.nori.music.ffi.settings.BandField
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import dev.nori.music.ffi.settings.BandChannel
import dev.nori.music.ffi.model.EqKind
import dev.nori.music.ffi.model.SoundProfile
import dev.nori.music.settings.EqBands
import dev.nori.music.settings.EQ
import dev.nori.music.settings.effectivePreampDb
import dev.nori.music.settings.usesGain
import dev.nori.music.settings.slope

/** A meter's reading while this screen is [seen]; nothing is read while it is not. */
@Composable
internal fun meterReading(meter: kotlinx.coroutines.flow.Flow<Float>): Float {
    val seen = seen()
    val flow = remember(meter, seen) { if (seen) meter else kotlinx.coroutines.flow.emptyFlow() }
    return flow.collectAsState(0f).value
}

/** A band's label, its frequency and a mark for its channel or kind (nori-core's `settings::band_label`). */
private fun bandLabel(b: SoundBand): String = say.band(b.freq, dev.nori.music.ffi.settings.BandMark.entries[EqBands.mark(b.kind.ordinal, b.channel.ordinal)])

/** How far each control goes: the core's, the same ranges it holds every edit in. */
private val ranges get() = EQ.eqRanges

@Composable
fun EqualizerScreen(vm: SettingsViewModel) {
    val p by vm.prefs.collectAsStateWithLifecycle()
    val device by vm.onboard.view.collectAsStateWithLifecycle()
    // Opened, it reads again what the playing device holds.
    LifecycleStartEffect(vm) { vm.onboard.refresh(); vm.soundPageShown(dev.nori.music.ffi.queue.SoundPage.EQUALIZER, true); onStopOrDispose { vm.soundPageShown(dev.nori.music.ffi.queue.SoundPage.EQUALIZER, false) } }
    var headphones by remember { mutableStateOf(false) }
    var importing by remember { mutableStateOf(false) }

    NoriSheet(headphones, { headphones = false }) { HeadphonePresets(vm) }
    NoriDialog(importing, { importing = false }) { ImportDialog(vm) { importing = false } }

    Column(Modifier.underStatusBar().verticalScroll(rememberScrollState()).padding(top = LocalStatusRoom.current, bottom = LocalChromeInset.current)) {
        LargeTitle(say.equalizer, Modifier.padding(end = Space.gutter - Space.tight)) {
            if (!device.onDevice) NoriSwitch(p.eqEnabled, { on -> vm.update { it.copy(eqEnabled = on) } })
        }
        var showProfiles by remember { mutableStateOf(false) }
        GroupCard {
            GroupRow(say.profiles, { showProfiles = true }, icon = Iconoir.MusicNote, chevron = true, divider = false)
        }
        Spacer(Modifier.height(8.dp))
        OnboardEqualizer(vm, device)
        // On the device, nori's own is out of the path and its editor would change nothing heard.
        if (!device.onDevice) {
            // Two settings switch the whole sample chain off. Without this the screen looks broken: bands
            // move, the limiter says it is on, and nothing whatsoever happens to the sound.
            val dac by vm.dac.collectAsStateWithLifecycle()
            val bypass = remember(dac.bitPerfect, p.soundBypass, say) { dev.nori.music.ffi.settings.eqBypass(dac.bitPerfect, p.soundBypass)?.let(say::eqBypass) }
            if (bypass != null) Surface(
                shape = CardShape, color = MaterialTheme.colorScheme.errorContainer,
                modifier = Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 8.dp),
            ) {
                Text(bypass, Modifier.padding(12.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onErrorContainer)
            }

            val graphic = p.eqMode == EqMode.GRAPHIC
            val modeLine = remember { SlidingUnderlineState() }
            Row(
                Modifier.fillMaxWidth().padding(horizontal = Space.gutter),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()).slidingUnderline(modeLine, if (graphic) 0 else 1)) {
                    Chip(say.eqGraphic, graphic, sidePadding = 10.dp, drawUnderline = false, onLabelPlaced = { modeLine.placeLabel(0, it) }) { if (!graphic) vm.setEqMode(EqMode.GRAPHIC) }
                    Chip(say.eqParametric, !graphic, sidePadding = 10.dp, drawUnderline = false, onLabelPlaced = { modeLine.placeLabel(1, it) }) { if (graphic) vm.setEqMode(EqMode.PARAMETRIC) }
                }
                ResetAction(vm, p)
            }
            if (graphic) {
                val layouts = remember { dev.nori.music.ffi.settings.graphicLayouts().map { it.toInt() } }
                val layoutLine = remember(layouts) { SlidingUnderlineState() }
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = Space.gutter).horizontalScroll(rememberScrollState()).slidingUnderline(layoutLine, layouts.indexOf(p.eqGraphic.size)),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    layouts.forEachIndexed { index, count ->
                        Chip(say.eqBandCount(count), count == p.eqGraphic.size, sidePadding = 10.dp, drawUnderline = false, onLabelPlaced = { layoutLine.placeLabel(index, it) }) {
                            if (count != p.eqGraphic.size) vm.setEqLayout(count)
                        }
                    }
                }
            }
            val current by produceState<Int?>(null, p.eqMode, p.eqGraphic, p.eqBands) { value = vm.presetIndex(p) }
            var open by remember { mutableStateOf(false) }
            Row(
                Modifier.fillMaxWidth().padding(horizontal = GROUP_MARGIN),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                val color = MaterialTheme.colorScheme.surfaceContainer
                Surface(onClick = { open = true }, modifier = Modifier.weight(1f).remoteRing(CardShape), shape = CardShape, color = color) {
                    val selected = current?.let { vm.presets.getOrNull(it) }
                    val name = selected?.let { say.preset(it.kind) } ?: say.customCurve
                    val label = say.presets
                    BoxWithConstraints(Modifier.fillMaxWidth()) {
                        // Give the selected preset priority over the caption on a narrow phone or at large type sizes.
                        val measure = rememberTextMeasurer()
                        val labelStyle = MaterialTheme.typography.bodyMedium
                        val valueStyle = MaterialTheme.typography.labelLarge
                        val showLabel = measure.measure(label, labelStyle).size.width + measure.measure(name, valueStyle).size.width +
                            with(LocalDensity.current) { 54.dp.roundToPx() } <= constraints.maxWidth
                        Row(
                            Modifier.fillMaxWidth().height(44.dp).padding(horizontal = 12.dp).then(if (showLabel) Modifier else Modifier.semantics { contentDescription = label }),
                            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (showLabel) Text(label, style = labelStyle, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Text(
                                name, Modifier.weight(1f), style = valueStyle, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                textAlign = if (showLabel) androidx.compose.ui.text.style.TextAlign.End else androidx.compose.ui.text.style.TextAlign.Start,
                            )
                            Icon(Iconoir.NavArrowDown, null, Modifier.size(18.dp))
                        }
                        NoriPopover(open, { open = false }, Modifier.widthIn(min = minOf(maxWidth, 280.dp))) {
                            vm.presets.forEachIndexed { index, preset ->
                                PopoverItem(say.preset(preset.kind), chosen = current == index) {
                                    open = false
                                    vm.applyPreset(preset)
                                }
                            }
                        }
                    }
                }
                Surface(onClick = { headphones = true }, modifier = Modifier.size(44.dp).remoteRing(CardShape), shape = CardShape, color = color) {
                    Icon(Iconoir.Headset, say.headphonePresets, Modifier.padding(11.dp))
                }
                Surface(onClick = { importing = true }, modifier = Modifier.size(44.dp).remoteRing(CardShape), shape = CardShape, color = color) {
                    Icon(Iconoir.Copy, say.pastePreset, Modifier.padding(11.dp))
                }
            }
            Spacer(Modifier.height(8.dp))
            if (graphic) GraphicBands(vm, p) else ParametricBands(vm, p)

            GroupLabel(say.output)
            GroupCard {
                val automatic = p.eqPreampDb == null
                GroupRow(
                    say.autoPreamp, { vm.setAutoPreamp(!automatic) }, value = remember(p.effectivePreampDb, say) { say.preamp(p.effectivePreampDb) },
                    divider = !automatic, trailing = { NoriSwitch(automatic, vm::setAutoPreamp, Modifier.padding(start = 12.dp)) },
                )
                p.eqPreampDb?.let { v -> CardSlider(v, ranges.preamp.min..ranges.preamp.max, { x -> vm.setLevel(EqLevel.PREAMP, x) }, enabled = p.eqEnabled, divider = false) }
            }
        }
        Spacer(Modifier.height(10.dp))
        GroupCard {
            GroupRow(say.balance, value = remember(p.balance, say) { say.balance(p.balance) }, divider = false)
            CardSlider(p.balance, ranges.balance.min..ranges.balance.max, { v -> vm.setLevel(EqLevel.BALANCE, v) }, centred = true)
            Toggle(say.mono, say.monoDetail, p.mono) { on -> vm.update { it.copy(mono = on) } }
            Toggle(say.limiter, say.limiterDetail, p.limiter, divider = false) { on -> vm.update { it.copy(limiter = on) } }
            AnimatedVisibility(p.limiter, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                // The ceiling belongs to the limiter: one step in from it, its controls on the same end.
                Column(Modifier.padding(start = Space.tight)) {
                    Hairline(startIndent = GROUP_INSET)
                    GroupRow(remember(p.limiterThresholdDb, say) { say.ceiling(p.limiterThresholdDb) }, divider = false, trailing = { LimiterReduction() })
                    CardSlider(p.limiterThresholdDb, ranges.limiter.min..ranges.limiter.max, { v -> vm.setLevel(EqLevel.LIMITER, v) }, divider = false)
                }
            }
        }

        DevicesSection(vm)
        NoriSheet(showProfiles, { showProfiles = false }) {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                SheetTitle(say.profiles)
                val profiles by vm.profiles.collectAsStateWithLifecycle()
                val rows by vm.deviceRows.collectAsStateWithLifecycle()
                var deleting by remember { mutableStateOf<SoundProfile?>(null) }
                NoriDialog(deleting, { deleting = null }) { profile ->
                    val used = remember(profile, rows) { usedBy(profile, rows) }
                    AlertCard(
                        title = { Text(remember(profile.name, say) { say.deleteQuestion(profile.name) }) },
                        text = { Text(if (used.isEmpty()) say.cannotBeUndone else remember(used, say) { say.profileDeleteDevices(used) }) },
                        confirmButton = { TextAction(say.delete, { vm.deleteProfile(profile.name); deleting = null }, destructive = true) },
                        dismissButton = { TextAction(say.cancel, { deleting = null }) },
                    )
                }
                var naming by remember { mutableStateOf(false) }
                SaveProfileDialog(vm, naming, profiles, rows) { naming = false }
                GroupCard {
                    if (profiles.isEmpty()) GroupRow(say.noSavedProfiles)
                    AnimatedRows(profiles, { it.name }) { profile ->
                        val used = remember(rows, profile, say) { say.profileUse(usedBy(profile, rows)) }
                        GroupRow(
                            profile.name, { vm.applyProfile(profile); showProfiles = false }, subtitle = used,
                            trailing = { IconButton({ deleting = profile }) { Icon(Iconoir.Trash, remember(profile.name, say) { say.deleteNamed(profile.name) }, Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) } },
                        )
                    }
                    GroupRow(say.saveAsProfile, { naming = true }, icon = Iconoir.Plus, divider = false)
                }
            }
        }
    }
}

/**
 * Reset, for the equalizer shown: its bands and its pre-amp (the core's `eq_reset_bands`), nothing else
 * on Output. Asked first when it would throw away bands or a pre-amp set by hand.
 */
@Composable
private fun ResetAction(vm: SettingsViewModel, p: StoredPrefs) {
    val graphic = p.eqMode == EqMode.GRAPHIC
    val shaped = p.eqPreampDb != null ||
        if (graphic) p.eqGraphic.any { it != 0f } || p.eqGraphicTarget.isNotEmpty() else p.eqBands.isNotEmpty()
    var asking by remember { mutableStateOf(false) }
    TextAction(say.reset, { if (shaped) asking = true else vm.resetBands() })
    NoriDialog(asking, { asking = false }) {
        AlertCard(
            title = { Text(if (graphic) say.eqResetGraphic else say.eqResetParametric) },
            text = { Text(if (graphic) say.eqResetGraphicDetail else say.eqResetParametricDetail) },
            confirmButton = { TextAction(say.reset, { asking = false; vm.resetBands() }, destructive = true) },
            dismissButton = { TextAction(say.cancel, { asking = false }) },
        )
    }
}

/** The devices a profile is chosen for, by name, from the devices list. */
private fun usedBy(profile: SoundProfile, rows: List<dev.nori.music.app.vm.DeviceRow>): List<String> =
    rows.filter { it.output in profile.outputs }.map { it.name }

/**
 * Saving this sound as a profile: a name, then, for a name already saved, whether to replace that
 * profile (it keeps the devices it is chosen for: the core's `profile_save_sound`). It closes once the
 * profile is kept; when that fails it stays, with the name typed and why.
 */
@Composable
private fun SaveProfileDialog(vm: SettingsViewModel, open: Boolean, profiles: List<SoundProfile>, rows: List<dev.nori.music.app.vm.DeviceRow>, onDone: () -> Unit) {
    var name by remember { mutableStateOf("") }
    // The saved profile being asked about; it stays as it was while the dialog leaves.
    var replacing by remember { mutableStateOf<SoundProfile?>(null) }
    var busy by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf<String?>(null) }
    // Each save starts with an empty field, from its first frame; while closing it keeps what it showed.
    var started by remember { mutableStateOf(false) }
    if (open && !started) { name = ""; replacing = null; busy = false; failed = null }
    if (open != started) started = open
    val trimmed = name.trim()
    val save: () -> Unit = save@{
        if (trimmed.isEmpty() || busy) return@save
        if (replacing == null) profiles.firstOrNull { it.name == trimmed }?.let { replacing = it; return@save }
        busy = true
        vm.saveProfile(trimmed) { why ->
            busy = false
            if (why == null) onDone() else { failed = why; replacing = null }
        }
    }
    // Back from the question returns to the name; nothing closes under a save, so its answer is always seen.
    val back = { if (!busy) { if (replacing != null) replacing = null else onDone() } }
    NoriDialog(open, back) {
        val existing = replacing
        if (existing != null) {
            val used = remember(existing, rows, say) { say.profileUse(usedBy(existing, rows)) }
            AlertCard(
                title = { Text(remember(existing, say) { say.replaceQuestion(existing.name) }) },
                text = used?.let { { Text(it) } },
                confirmButton = { TextAction(say.replace, save, enabled = !busy) },
                dismissButton = { TextAction(say.cancel, back, enabled = !busy) },
            )
        } else AlertCard(
            title = { Text(say.saveTheseSettings) },
            text = {
                Column {
                    FormField(name, { name = it; failed = null }, label = { Text(say.name) }, singleLine = true, autofocus = true, onDone = save)
                    failed?.let { Text(it, Modifier.padding(top = 8.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
                }
            },
            confirmButton = { TextAction(say.save, save, enabled = trimmed.isNotEmpty() && !busy) },
            dismissButton = { TextAction(say.cancel, back, enabled = !busy) },
        )
    }
}

/** The editor on one plate: the [curve], and the chosen band's controls or a hint under it ([band]). */
@Composable
private fun EditorPlate(curve: @Composable () -> Unit, band: @Composable ColumnScope.() -> Unit) {
    GroupCard {
        curve()
        Hairline(startIndent = GROUP_INSET)
        band()
    }
}

/** A slider inside a [GroupCard], under the row it sets. */
@Composable
private fun CardSlider(
    value: Float, range: ClosedFloatingPointRange<Float>, onChange: (Float) -> Unit,
    enabled: Boolean = true, centred: Boolean = false, divider: Boolean = true,
) {
    NoriSlider(value, range, onChange, Modifier.padding(horizontal = GROUP_INSET).padding(bottom = 6.dp), enabled = enabled, centred = centred)
    if (divider) Hairline(startIndent = GROUP_INSET)
}

/** The graphic equalizer: the curve it plays with a point per band to drag, and its layouts. */
@Composable
private fun GraphicBands(vm: SettingsViewModel, p: StoredPrefs) {
    val sliders = p.eqGraphic
    val target = p.eqGraphicTarget
    val enabled = p.eqEnabled
    val count = sliders.size
    // The bands' labels and exact centres are the core's, asked once per layout.
    val bands = remember(count) { dev.nori.music.ffi.settings.graphicBands(count.toUInt()) }
    val response = remember(sliders) { dev.nori.music.ffi.settings.graphicResponse(sliders, CURVE_FREQS) }
    // A headphone correction's curve, drawn faintly at the level the sliders play it: both run 20 Hz to
    // 20 kHz on a log scale, so their means line them up.
    val aim = remember(target, response) {
        if (target.isEmpty()) emptyList() else { val shift = response.average().toFloat() - target.average().toFloat(); target.map { it + shift } }
    }
    val points = remember(bands, sliders) { sliders.mapIndexed { i, v -> CurvePoint(bands.getOrNull(i)?.let { EqBands.position(it.freq) } ?: 0f, v) } }
    val gain = ranges.gain
    // On a TV the first band is chosen from the start: a remote can't tap the curve, and the chosen band's card is its way in.
    val tv = LocalTv.current
    var chosen by androidx.compose.runtime.saveable.rememberSaveable(count) { mutableStateOf(if (tv) 0 else -1) }
    val label = { i: Int -> bands.getOrNull(i)?.let { say.hzTitle(it.labelHz) }.orEmpty() }
    val set = { i: Int, db: Float -> vm.setGraphic(i, ((db * 2f).roundToInt() / 2f).coerceIn(gain.min, gain.max)) }
    val v = sliders.getOrNull(chosen)
    EditorPlate(curve = {
        Curve(
            response, aim, points, enabled, label,
            nearestAcross = true, chosen = chosen,
            onTap = { chosen = if (chosen == it) -1 else it },
            onDrag = { i, _, db -> chosen = i; set(i, db) },
        )
    }) {
        // The hint takes the room the chosen band's controls do, so choosing one moves nothing under it.
        // Its number box, a line of text in 16 dp, outgrows the buttons beside it at large text sizes. A line
        // grows with its font, which Android scales less the larger it is, so it is measured from the font.
        val number = MaterialTheme.typography.bodyMedium
        val line = with(LocalDensity.current) { number.fontSize.toDp() } * (number.lineHeight.value / number.fontSize.value)
        Column(Modifier.fillMaxWidth().heightIn(min = GRAPHIC_BAND_HEIGHT + (line - 32.dp).coerceAtLeast(0.dp)), verticalArrangement = Arrangement.Center) {
            if (v == null) Hint(say.eqTapGraphic) else {
                BandHeader(remember(chosen, count, say) { label(chosen) }, chosen, count, { chosen = it }) {}
                Row(Modifier.padding(start = 4.dp, end = GROUP_INSET, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton({ set(chosen, v - 0.5f) }, enabled = enabled && v > gain.min) { Icon(Iconoir.MinusCircle, say.eqLower, Modifier.size(22.dp)) }
                    NoriSlider(v, gain.min..gain.max, { x -> set(chosen, x) }, Modifier.weight(1f), enabled = enabled, centred = true, step = 0.5f)
                    IconButton({ set(chosen, v + 0.5f) }, enabled = enabled && v < gain.max) { Icon(Iconoir.PlusCircle, say.eqRaise, Modifier.size(22.dp)) }
                    val index = chosen
                    androidx.compose.runtime.key(index) {
                        ValueField(say.gain, remember(v) { dev.nori.music.text.Fmt.signedDb(v) }, "dB", enabled) { typed ->
                            dev.nori.music.ffi.settings.bandTyped(BandField.GAIN, typed)?.let { set(index, it) }
                        }
                    }
                }
            }
        }
    }
    // After a headphone correction: how closely the sliders follow it, asked of the core once per change.
    if (target.isNotEmpty()) {
        val follow = remember(sliders, target) { dev.nori.music.ffi.settings.graphicFollow(sliders, target) }
        follow?.let {
            Text(
                remember(it.maxDb, count, say) { say.eqFollows(it.maxDb, count) },
                Modifier.padding(start = Space.gutter, end = Space.gutter, top = 8.dp),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * The parametric equalizer, as many bands as wanted anywhere: a tap on the curve adds one there, a drag
 * moves one in frequency and gain, and the chosen one is edited in full under the curve.
 */
@Composable
private fun ParametricBands(vm: SettingsViewModel, p: StoredPrefs) {
    val bands = p.eqBands
    val enabled = p.eqEnabled
    val tv = LocalTv.current
    var chosen by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(if (tv) 0 else -1) }
    val response = remember(bands) { dev.nori.music.ffi.settings.bandsResponse(bands, CURVE_FREQS) }
    val points = remember(bands) { bands.map { CurvePoint(EqBands.position(it.freq), if (it.kind.usesGain) it.gainDb else 0f) } }
    val gain = ranges.gain
    // A flat band at 1 kHz, chosen at once: for a remote, a keyboard or a screen reader, which can't tap the curve.
    val add = { chosen = bands.size; vm.addBand(1000f, 0f) }
    EditorPlate(curve = {
        Curve(
            response.left, response.right.orEmpty(), points, enabled,
            label = { i -> bands.getOrNull(i)?.let(::bandLabel).orEmpty() },
            nearestAcross = false,
            shapes = response.each, chosen = chosen,
            onTap = { chosen = it },
            onEmpty = { x, db ->
                chosen = bands.size
                vm.addBand(EqBands.freqAt(x), (db * 2f).roundToInt() / 2f)
            },
            onDrag = { i, x, db ->
                chosen = i
                val b = bands.getOrNull(i) ?: return@Curve
                val freq = EqBands.moved(b.freq, x)
                vm.setBand(i, if (b.kind.usesGain) b.copy(freq = freq, gainDb = ((db * 2f).roundToInt() / 2f).coerceIn(gain.min, gain.max)) else b.copy(freq = freq))
            },
        )
    }) {
        val band = bands.getOrNull(chosen)
        if (band == null) Row(Modifier.fillMaxWidth().padding(end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f)) { Hint(if (bands.isEmpty()) say.eqTapToAdd else say.eqTapABand) }
            TextAction(say.addBand, add, enabled = enabled)
        } else {
            val index = chosen
            androidx.compose.runtime.key(index) {
                BandEditor(band, index, bands.size, { chosen = it }, enabled, { b -> vm.setBand(index, b) }, add) { vm.removeBand(index); chosen = -1 }
            }
        }
    }
}

/** A quiet line under the curve saying what a touch does there. */
@Composable
private fun Hint(text: String) {
    Text(text, Modifier.padding(horizontal = GROUP_INSET, vertical = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/**
 * The top of a band's editor: its name between steps to the band before and after (bands too close to
 * tell apart by touch are reached this way), then [trailing].
 */
@Composable
private fun BandHeader(name: String, at: Int, count: Int, onGo: (Int) -> Unit, trailing: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = GROUP_INSET), verticalAlignment = Alignment.CenterVertically) {
        IconButton({ onGo(at - 1) }, enabled = at > 0) { Icon(Iconoir.NavArrowLeft, say.previous, Modifier.size(20.dp)) }
        Text(name, Modifier.widthIn(min = 44.dp), style = MaterialTheme.typography.titleMedium, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
        IconButton({ onGo(at + 1) }, enabled = at < count - 1) { Icon(Iconoir.NavArrowRight, say.next, Modifier.size(20.dp)) }
        Spacer(Modifier.weight(1f))
        trailing()
    }
}

/**
 * The chosen band in full: its kind (a list) and side, then its frequency, gain and width as numbers to
 * type, each with a slider under them for a coarse move, and ways to remove it and to add another.
 */
@Composable
private fun BandEditor(band: SoundBand, at: Int, count: Int, onGo: (Int) -> Unit, enabled: Boolean, onChange: (SoundBand) -> Unit, onAdd: () -> Unit, onRemove: () -> Unit) {
    val gain = ranges.gain
    val typed = { field: BandField, text: String ->
        dev.nori.music.ffi.settings.bandTyped(field, text)?.let { v ->
            onChange(when (field) { BandField.FREQUENCY -> band.copy(freq = v); BandField.GAIN -> band.copy(gainDb = v); BandField.Q -> band.copy(q = v) })
        }
    }
    BandHeader(remember(band.freq, band.channel, band.kind, say) { bandLabel(band) }, at, count, onGo) {
        IconButton(onAdd, enabled = enabled) { Icon(Iconoir.Plus, say.addBand, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
        IconButton(onRemove) { Icon(Iconoir.Trash, say.removeBand, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
    BandChoice(say.eqFilterType, EqKind.entries, band.kind, say::bandKind) { onChange(band.copy(kind = it)) }
    BandChoice(say.eqChannel, BandChannel.entries, band.channel, say::bandChannel) {
        onChange(band.copy(channel = it))
    }
    Spacer(Modifier.height(6.dp))
    ValueRow(say.frequency, remember(band.freq) { band.freq.roundToInt().toString() }, EqBands.position(band.freq), 0f..1f, enabled, unit = "Hz",
        onSlide = { x -> onChange(band.copy(freq = EqBands.freqAt(x))) }) { typed(BandField.FREQUENCY, it) }
    if (band.kind.usesGain) ValueRow(say.gain, remember(band.gainDb) { dev.nori.music.text.Fmt.signedDb(band.gainDb) }, band.gainDb, gain.min..gain.max, enabled, unit = "dB", centred = true,
        onSlide = { v -> onChange(band.copy(gainDb = (v * 2f).roundToInt() / 2f)) }) { typed(BandField.GAIN, it) }
    ValueRow(say.widthName(band.kind.slope), remember(band.q) { dev.nori.music.text.Fmt.fixed(band.q.toDouble(), 2) }, band.q, ranges.q.min..ranges.q.max, enabled,
        onSlide = { q -> onChange(band.copy(q = (q * 100f).roundToInt() / 100f)) }) { typed(BandField.Q, it) }
    Spacer(Modifier.height(8.dp))
}

/** Each choice gets a full row so translated channel names never squeeze the filter name. */
@Composable
private fun <T> BandChoice(title: String, choices: List<T>, value: T, label: (T) -> String, onPick: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    androidx.compose.foundation.layout.Box {
        GroupRow(title, { open = true }, value = label(value), chevron = true, wrapTitle = true)
        NoriPopover(open, { open = false }) {
            choices.forEach { choice ->
                PopoverItem(label(choice), choice == value) { open = false; if (choice != value) onPick(choice) }
            }
        }
    }
}

/**
 * A band's value as a number at the end of its row. A tap makes it typed, with the number keys; Done or leaving it hands the
 * words to [onTyped], which reads them through the core (`settings::band_typed`): words it cannot read
 * leave the value as it was.
 */
@Composable
private fun ValueField(name: String, shown: String, unit: String, enabled: Boolean, onTyped: (String) -> Unit) {
    val scheme = MaterialTheme.colorScheme
    var editing by remember { mutableStateOf(false) }
    var text by remember { mutableStateOf(androidx.compose.ui.text.input.TextFieldValue()) }
    var focused by remember { mutableStateOf(false) }
    val focus = remember { androidx.compose.ui.focus.FocusRequester() }
    val done = {
        if (editing) {
            editing = false
            focused = false
            onTyped(text.text)
        }
    }
    val shape = androidx.compose.foundation.shape.RoundedCornerShape(10.dp)
    Row(
        Modifier.width(22.dp + 76.dp * LocalDensity.current.fontScale)
            .semantics { contentDescription = name }
            .clip(shape)
            .background(scheme.surface)
            .border(1.dp, if (editing) scheme.primary else scheme.outlineVariant, shape)
            .clickable(enabled = enabled && !editing) {
                text = androidx.compose.ui.text.input.TextFieldValue(shown, androidx.compose.ui.text.TextRange(0, shown.length))
                editing = true
            }
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val style = MaterialTheme.typography.bodyMedium.copy(
            color = if (enabled) scheme.onSurface else scheme.onSurfaceVariant,
            textAlign = androidx.compose.ui.text.style.TextAlign.End,
            fontFeatureSettings = "tnum",
        )
        if (editing) {
            androidx.compose.foundation.text.BasicTextField(
                text, { text = it },
                Modifier.weight(1f).focusRequester(focus).keyboardOnSelect().onFocusChanged { f ->
                    if (f.isFocused) focused = true else if (focused) done()
                },
                singleLine = true, textStyle = style,
                keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                    keyboardType = androidx.compose.ui.text.input.KeyboardType.Decimal,
                    imeAction = androidx.compose.ui.text.input.ImeAction.Done,
                ),
                keyboardActions = androidx.compose.foundation.text.KeyboardActions(onDone = { done() }),
                cursorBrush = androidx.compose.ui.graphics.SolidColor(scheme.primary),
            )
            androidx.compose.runtime.LaunchedEffect(Unit) { focus.requestFocus() }
        } else Text(shown, Modifier.weight(1f), style = style, maxLines = 1)
        if (unit.isNotEmpty()) Text(unit, Modifier.padding(start = 4.dp), style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
    }
}

/** On phones the label and number sit above the full slider, as they do for the output controls. */
@Composable
private fun ValueRow(
    name: String, shown: String, at: Float, range: ClosedFloatingPointRange<Float>, enabled: Boolean,
    unit: String = "", centred: Boolean = false, onSlide: (Float) -> Unit, onTyped: (String) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = 2.dp)) {
        val compact = maxWidth < 400.dp * LocalDensity.current.fontScale
        val slider = Modifier.semantics { contentDescription = name }
        Column {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(name, if (compact) Modifier.weight(1f) else Modifier.width(118.dp * LocalDensity.current.fontScale), style = MaterialTheme.typography.bodyMedium)
                if (!compact) NoriSlider(at, range, onSlide, slider.weight(1f), enabled = enabled, centred = centred)
                ValueField(name, shown, unit, enabled, onTyped)
            }
            if (compact) NoriSlider(at, range, onSlide, slider, enabled = enabled, centred = centred)
        }
    }
}

/** The height of a chosen graphic band's controls at the usual text sizes, kept for the hint too. */
private val GRAPHIC_BAND_HEIGHT = 102.dp

/** Where the curve is read, 20 Hz to 20 kHz on a log scale. */
private val CURVE_FREQS: List<Float> = List(97) { 20f * Math.pow(1000.0, it / 96.0).toFloat() }

/** How far the curve reaches up and down, dB. */
private const val CURVE_DB = 15f

/** A point to drag on the curve: across, 0 to 1 over 20 Hz-20 kHz on a log scale, and its level in dB. */
private class CurvePoint(val x: Float, val db: Float)

/**
 * The curve an equalizer plays, with its grid, and [points] to drag. A press takes the point
 * nearest it ([nearestAcross]: by frequency alone, for bands too close to tell apart by touch), and a drag
 * moves it through [onDrag] (across, dB); a press that does not move is [onTap]. [faint] is a second curve
 * drawn quietly: a headphone correction, or the right channel.
 */
@Composable
private fun Curve(
    curve: List<Float>, faint: List<Float>, points: List<CurvePoint>, enabled: Boolean,
    label: (Int) -> String, nearestAcross: Boolean,
    onDrag: (Int, Float, Float) -> Unit, onTap: ((Int) -> Unit)? = null,
    onEmpty: ((Float, Float) -> Unit)? = null, shapes: List<List<Float>> = emptyList(), chosen: Int = -1,
) {
    val scheme = MaterialTheme.colorScheme
    val ink = if (enabled) scheme.onSurface else scheme.onSurfaceVariant
    val accent = scheme.primary
    val surface = scheme.surfaceContainer
    val measurer = androidx.compose.ui.text.rememberTextMeasurer()
    val small = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp, color = scheme.onSurfaceVariant)
    val bubbleStyle = MaterialTheme.typography.labelMedium.copy(color = scheme.onPrimary, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)
    var held by remember { mutableStateOf(-1) }
    val latest = androidx.compose.runtime.rememberUpdatedState(points)
    val drag = androidx.compose.runtime.rememberUpdatedState(onDrag)
    val tap = androidx.compose.runtime.rememberUpdatedState(onTap)
    val empty = androidx.compose.runtime.rememberUpdatedState(onEmpty)
    val axis = remember { listOf(100f, 1000f, 10000f).map { EqBands.position(it) to dev.nori.music.text.Fmt.isoBand(it) } }
    androidx.compose.foundation.Canvas(
        Modifier.fillMaxWidth().height(216.dp).padding(horizontal = 14.dp, vertical = 12.dp)
            .pointerInput(enabled) {
                if (!enabled) return@pointerInput
                val freqRoom = 16.dp.toPx()
                fun plotHeight() = size.height - freqRoom
                fun xOf(px: Float) = px / size.width
                fun dbOf(py: Float) = (1f - 2f * py / plotHeight()) * CURVE_DB
                fun nearest(at: androidx.compose.ui.geometry.Offset): Int {
                    val ps = latest.value
                    val reach = 40.dp.toPx()
                    val dy = { i: Int -> (1f - ps[i].db / CURVE_DB) * plotHeight() / 2f - at.y }
                    return ps.indices.minByOrNull { i ->
                        val dx = ps[i].x * size.width - at.x
                        if (nearestAcross) kotlin.math.abs(dx) else kotlin.math.hypot(dx, dy(i))
                    }?.takeIf { i ->
                        // Graphic bands stand closer than a finger: the nearest across is taken, but only
                        // near its height, so a swipe elsewhere on the curve still scrolls the page.
                        if (nearestAcross) kotlin.math.abs(dy(i)) < reach else kotlin.math.hypot(ps[i].x * size.width - at.x, dy(i)) < reach
                    } ?: -1
                }
                awaitEachGesture {
                    val down = awaitFirstDown()
                    val i = nearest(down.position)
                    if (i < 0) {
                        // Away from every point: a tap there is a new band, a drag is the page's scroll.
                        val up = waitForUpOrCancellation() ?: return@awaitEachGesture
                        if ((up.position - down.position).getDistance() < viewConfiguration.touchSlop && up.position.y < plotHeight()) {
                            empty.value?.invoke(xOf(up.position.x).coerceIn(0f, 1f), dbOf(up.position.y))
                        }
                        return@awaitEachGesture
                    }
                    held = i
                    val start = latest.value[i]
                    val grabbed = androidx.compose.ui.geometry.Offset(start.x * size.width, (1f - start.db / CURVE_DB) * plotHeight() / 2f) - down.position
                    var moved = false
                    val slop = viewConfiguration.touchSlop
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        if (!moved && (change.position - down.position).getDistance() > slop) moved = true
                        if (moved) {
                            change.consume()
                            val at = change.position + grabbed
                            // A finger moving up or down wavers sideways: under the slop the band stays
                            // where it was across, keeping its frequency.
                            val across = if (kotlin.math.abs(change.position.x - down.position.x) < slop) start.x else xOf(at.x)
                            drag.value(i, across, dbOf(at.y))
                        }
                    }
                    if (!moved) tap.value?.invoke(i)
                    held = -1
                }
            },
    ) {
        val freqRoom = 16.dp.toPx()
        val h = size.height - freqRoom
        val mid = h / 2f
        fun y(db: Float) = mid - db.coerceIn(-CURVE_DB, CURVE_DB) / CURVE_DB * mid
        val grid = ink.copy(alpha = 0.08f)
        for (db in listOf(-12f, -6f, 6f, 12f)) drawLine(grid, androidx.compose.ui.geometry.Offset(0f, y(db)), androidx.compose.ui.geometry.Offset(size.width, y(db)), 1f)
        drawLine(ink.copy(alpha = 0.2f), androidx.compose.ui.geometry.Offset(0f, mid), androidx.compose.ui.geometry.Offset(size.width, mid), 1f)
        for ((x, text) in axis) {
            drawLine(grid, androidx.compose.ui.geometry.Offset(x * size.width, 0f), androidx.compose.ui.geometry.Offset(x * size.width, h), 1f)
            val t = measurer.measure(text, small)
            drawText(t, topLeft = androidx.compose.ui.geometry.Offset(x * size.width - t.size.width / 2f, size.height - t.size.height))
        }
        for (db in listOf(12f, -12f)) {
            val t = measurer.measure(dev.nori.music.text.Fmt.signedDb(db).substringBefore('.'), small)
            drawText(t, topLeft = androidx.compose.ui.geometry.Offset(2f, y(db) - t.size.height - 1f))
        }
        fun trace(values: List<Float>): androidx.compose.ui.graphics.Path {
            val path = androidx.compose.ui.graphics.Path()
            values.forEachIndexed { i, db ->
                val x = size.width * i / (values.size - 1).coerceAtLeast(1)
                if (i == 0) path.moveTo(x, y(db)) else path.lineTo(x, y(db))
            }
            return path
        }
        val stroke = { w: Float -> androidx.compose.ui.graphics.drawscope.Stroke(width = w, cap = androidx.compose.ui.graphics.StrokeCap.Round, join = androidx.compose.ui.graphics.StrokeJoin.Round) }
        if (faint.isNotEmpty()) drawPath(trace(faint), ink.copy(alpha = 0.35f), style = stroke(1.5.dp.toPx()))
        // Each band's own shape, quietly; the chosen one in the accent.
        shapes.forEachIndexed { i, shape ->
            if (i == chosen || i == held) return@forEachIndexed
            drawPath(trace(shape), ink.copy(alpha = 0.22f), style = stroke(1.dp.toPx()))
        }
        shapes.getOrNull(if (held >= 0) held else chosen)?.let { shape ->
            val line = trace(shape)
            val area = androidx.compose.ui.graphics.Path().apply { addPath(line); lineTo(size.width, mid); lineTo(0f, mid); close() }
            drawPath(area, accent.copy(alpha = 0.2f))
        }
        if (curve.isNotEmpty()) {
            val line = trace(curve)
            val area = androidx.compose.ui.graphics.Path().apply {
                addPath(line); lineTo(size.width, mid); lineTo(0f, mid); close()
            }
            drawPath(area, ink.copy(alpha = 0.07f))
            drawPath(line, ink, style = stroke(2.dp.toPx()))
        }
        val r = if (points.size > 16) 3.5.dp.toPx() else 5.dp.toPx()
        points.forEachIndexed { i, pt ->
            if (i == held) return@forEachIndexed
            val c = androidx.compose.ui.geometry.Offset(pt.x * size.width, y(pt.db))
            drawCircle(surface, r + 1.5.dp.toPx(), c)
            drawCircle(if (i == chosen) accent else ink, r, c)
        }
        points.getOrNull(held)?.let { pt ->
            val c = androidx.compose.ui.geometry.Offset(pt.x * size.width, y(pt.db))
            drawLine(accent.copy(alpha = 0.5f), androidx.compose.ui.geometry.Offset(c.x, 0f), androidx.compose.ui.geometry.Offset(c.x, h), 1.dp.toPx())
            drawCircle(surface, 9.dp.toPx(), c)
            drawCircle(accent, 7.5.dp.toPx(), c)
            // What the held point is and where it sits, along the top of the curve above it: anywhere
            // nearer, the finger holding the point covers it.
            val t = measurer.measure("${label(held)}  ${dev.nori.music.text.Fmt.signedDb(pt.db)} dB", bubbleStyle)
            val pad = 8.dp.toPx()
            val w = t.size.width + pad * 2
            val bh = t.size.height + pad
            val left = (c.x - w / 2f).coerceIn(0f, size.width - w)
            val top = 0f
            drawRoundRect(accent, androidx.compose.ui.geometry.Offset(left, top), androidx.compose.ui.geometry.Size(w, bh), androidx.compose.ui.geometry.CornerRadius(bh / 2f))
            drawText(t, topLeft = androidx.compose.ui.geometry.Offset(left + pad, top + pad / 2f))
        }
    }
}

/**
 * Proof that the limiter is working: what it is pulling back, right now. Polled only while this screen
 * is on top, so it costs nothing the rest of the time. Its own scope, so each reading redraws this one
 * line rather than recomposing the whole screen every 120 ms.
 */
@Composable
private fun LimiterReduction() {
    val reduction = meterReading(appViewModel<SettingsViewModel>().limiterDb)
    // The words change only with the tenth of a dB they show; the meter moves far more finely.
    Text(
        remember(kotlin.math.round(reduction * 10f), say) { say.reduction(reduction) },
        style = MaterialTheme.typography.labelMedium,
        color = if (reduction > 0.05f) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
private fun ImportDialog(vm: SettingsViewModel, onDone: () -> Unit) {
    var text by remember { mutableStateOf("") }
    var error by remember { mutableStateOf(false) }
    AlertCard(
        title = { Text(say.importPreset) },
        text = {
            Column {
                Text(say.importPresetHint, style = MaterialTheme.typography.bodySmall)
                FormField(text, { text = it; error = false }, Modifier.fillMaxWidth().padding(top = 8.dp), minLines = 5, placeholder = { Text(say.importPresetExample) })
                if (error) Text(say.noFiltersFound, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
            }
        },
        confirmButton = { TextAction(say.import, { if (vm.importPreset(text) > 0) onDone() else error = true }) },
        dismissButton = { TextAction(say.cancel, onDone) },
    )
}
