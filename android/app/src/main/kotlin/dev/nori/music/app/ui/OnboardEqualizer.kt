package dev.nori.music.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.R
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.devices.EqLimit
import dev.nori.music.ffi.devices.EqPlace
import dev.nori.music.ffi.devices.OnboardRead
import dev.nori.music.ffi.devices.OnboardSave
import dev.nori.music.ffi.devices.OnboardStatus
import dev.nori.music.ffi.devices.OnboardView
import java.text.DecimalFormat

/**
 * The playing device's own equalizer, first on the equalizer's screen: where the equalizer runs, what the
 * device holds, and saving nori's curve to it. Nothing while no plugin speaks for the device.
 */
@Composable
internal fun OnboardEqualizer(vm: SettingsViewModel, view: OnboardView) {
    val name = view.name ?: return
    if (view.choice) {
        SectionStrip(
            listOf(stringResource(R.string.onboard_in_nori), stringResource(R.string.onboard_on, name)),
            if (view.onDevice) 1 else 0, Modifier.padding(vertical = 3.dp),
        ) { index -> vm.onboard.choose(if (index == 0) EqPlace.NORI else EqPlace.DEVICE) }
        if (view.choiceFailed) Note(stringResource(R.string.onboard_choice_failed))
        // Whatever the read came to: a failed save is never hidden.
        saveText(name, view.save)?.let { Note(it) }
    }
    when (val read = view.read) {
        OnboardRead.Hidden -> Unit
        OnboardRead.Permission -> GroupCard { GroupRow(say.allowUsb, vm.onboard::allow, subtitle = name, divider = false) }
        OnboardRead.Reading -> Note(stringResource(R.string.onboard_reading, name))
        OnboardRead.Failed -> GroupCard { GroupRow(say.retry, vm.onboard::refresh, subtitle = stringResource(R.string.onboard_failed, name), divider = false) }
        is OnboardRead.Ready -> {
            val preview = (view.save as? OnboardSave.Preview)?.takeIf { view.onDevice }
            if (view.onDevice && read.writable) SaveActions(vm, name, read.slot, view.save, preview)
            else if (view.onDevice) Note(stringResource(R.string.onboard_read_only, name))
            Held(vm, name, read, view.onDevice, preview)
        }
    }
}

/** What the device holds, or while previewing, would hold. */
@Composable
private fun Held(vm: SettingsViewModel, name: String, read: OnboardRead.Ready, onDevice: Boolean, preview: OnboardSave.Preview?) {
    val status by vm.onboardStatus.collectAsStateWithLifecycle()
    var expanded by remember(onDevice) { mutableStateOf(onDevice) }
    var keep by remember(read, status) { mutableStateOf(false) }
    var copying by remember(read) { mutableStateOf(false) }
    val both = !onDevice && status == OnboardStatus.BOTH && !keep
    val curve = preview?.fit?.curve ?: read.curve
    val number = remember { DecimalFormat("0.0##") }
    val gain = remember { DecimalFormat("0.0") }
    if (both) Surface(
        shape = CardShape, color = MaterialTheme.colorScheme.errorContainer,
        modifier = Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 8.dp),
    ) {
        Column(Modifier.padding(12.dp)) {
            Text(stringResource(R.string.onboard_both, name), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onErrorContainer)
            TextAction(stringResource(R.string.onboard_keep), { keep = true })
        }
    }
    GroupCard {
        GroupRow(
            stringResource(if (expanded) R.string.onboard_hide_bands else R.string.onboard_show_bands), { expanded = !expanded },
            subtitle = if (both || preview != null) null else stringResource(if (read.active) R.string.onboard_active else R.string.onboard_flat, name),
            value = stringResource(R.string.onboard_preamp, say.preamp(curve.preampDb)), divider = expanded,
        )
        if (expanded) {
            val copies = !onDevice && curve.bands.isNotEmpty()
            read.slot?.let { GroupRow(stringResource(R.string.onboard_slot, it), divider = curve.bands.isNotEmpty()) }
            curve.bands.forEachIndexed { i, band ->
                GroupRow(
                    say.bandKind(band.kind), subtitle = "${band.freq.toInt()} Hz · Q ${number.format(band.q)}",
                    // Adding zero shows a rounded -0 as 0.
                    value = "${gain.format(band.gainDb + 0f)} dB", divider = i < curve.bands.lastIndex || copies,
                )
            }
            if (copies && read.canCopy) GroupRow(stringResource(R.string.onboard_copy), { copying = true }, divider = false)
            else if (copies) GroupRow(stringResource(R.string.onboard_copy_range), divider = false)
        }
    }
    NoriDialog(copying, { copying = false }) {
        AlertCard(
            title = { Text(stringResource(R.string.onboard_copy)) },
            text = { Text(stringResource(R.string.onboard_copy_hint, name)) },
            confirmButton = { TextAction(stringResource(R.string.onboard_copy), { copying = false; vm.copyOnboard(read) }) },
            dismissButton = { TextAction(say.cancel, { copying = false }) },
        )
    }
}

/** Fit, then Save, which asks first, or Load from the device. */
@Composable
private fun SaveActions(vm: SettingsViewModel, name: String, slot: String?, save: OnboardSave, preview: OnboardSave.Preview?) {
    var confirming by remember(preview) { mutableStateOf(false) }
    if (save == OnboardSave.Saving || save == OnboardSave.Restarting) return
    GroupCard {
        if (preview == null) {
            GroupRow(stringResource(R.string.onboard_fit, name), vm.onboard::preview, subtitle = stringResource(R.string.onboard_fit_hint), divider = false)
        } else {
            GroupRow(stringResource(R.string.onboard_save, name), { confirming = true }, subtitle = stringResource(R.string.onboard_preview, preview.fit.rmsDb))
            GroupRow(stringResource(R.string.onboard_load, name), vm.onboard::refresh, divider = false)
        }
    }
    Spacer(Modifier.height(10.dp))
    NoriDialog(confirming && preview != null, { confirming = false }) {
        AlertCard(
            title = { Text(stringResource(R.string.onboard_save, name)) },
            text = { Text(if (slot != null) stringResource(R.string.onboard_replace_slot, name, slot) else stringResource(R.string.onboard_replace, name)) },
            confirmButton = { TextAction(say.save, { confirming = false; vm.onboard.save() }) },
            dismissButton = { TextAction(say.cancel, { confirming = false }) },
        )
    }
}

@Composable
private fun saveText(name: String, save: OnboardSave): String? = when (save) {
    OnboardSave.Saving -> stringResource(R.string.onboard_saving, name)
    OnboardSave.Restarting -> stringResource(R.string.onboard_restarting, name)
    OnboardSave.Confirmed -> stringResource(R.string.onboard_confirmed, name)
    OnboardSave.Changed -> stringResource(R.string.onboard_changed, name)
    OnboardSave.NotSaved -> stringResource(R.string.onboard_not_saved, name)
    OnboardSave.Unconfirmed -> stringResource(R.string.onboard_unconfirmed, name)
    is OnboardSave.Refused -> limitText(name, save.limit)
    OnboardSave.Idle, is OnboardSave.Preview -> null
}

@Composable
private fun limitText(name: String, limit: EqLimit): String {
    val number = remember { DecimalFormat("0.###") }
    return when (limit) {
        EqLimit.Channels -> stringResource(R.string.onboard_limit_channels, name)
        EqLimit.Shape -> stringResource(R.string.onboard_limit_shape, name)
        is EqLimit.PreampDb -> stringResource(R.string.onboard_limit_preamp, name, number.format(limit.min), number.format(limit.max))
        is EqLimit.GainDb -> stringResource(R.string.onboard_limit_gain, name, number.format(limit.min), number.format(limit.max))
        is EqLimit.Q -> stringResource(R.string.onboard_limit_q, name, number.format(limit.min), number.format(limit.max))
        is EqLimit.FreqHz -> stringResource(R.string.onboard_limit_freq, name, number.format(limit.min), number.format(limit.max))
    }
}

/** A sentence about the device, wrapped in full: a status is never cut off. */
@Composable
private fun Note(text: String) {
    Text(
        text, Modifier.padding(horizontal = Space.gutter + 4.dp, vertical = 8.dp),
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
