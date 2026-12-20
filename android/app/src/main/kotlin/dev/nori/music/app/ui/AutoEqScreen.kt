package dev.nori.music.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.settings.EqMode

@Composable
internal fun DownloadHeadphones(vm: SettingsViewModel, busy: Boolean) {
    Box(Modifier.fillMaxWidth().padding(vertical = Space.tight), contentAlignment = Alignment.Center) {
        if (busy) LoadingDots()
        else PillButton(say.downloadTheList, Iconoir.Download, vm::downloadAutoEqIndex, prominent = true)
    }
}

/** The list is searched locally. Only the chosen correction curve needs another download. */
@Composable
internal fun HeadphonePresets(vm: SettingsViewModel) {
    val ui by vm.autoEq.collectAsStateWithLifecycle()
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    SheetTitle(say.headphonePresets)
    ui.error?.let { Text(it, Modifier.padding(horizontal = Space.gutter, vertical = Space.tight), color = MaterialTheme.colorScheme.error) }
    if (ui.count == 0) {
        DownloadHeadphones(vm, ui.busy)
        return
    }

    // Leave the field in reach and keep the sheet still as results come and go.
    Column(Modifier.fillMaxWidth().fillMaxHeight(0.7f)) {
        Row(Modifier.padding(start = Space.gutter, end = Space.tight, bottom = Space.tight), verticalAlignment = Alignment.CenterVertically) {
            SearchField(ui.query, vm::searchAutoEq, remember(ui.count, say) { say.autoeqSearch(ui.count) }, Modifier.weight(1f))
            GlyphButton(Iconoir.Refresh, say.refreshList, enabled = !ui.busy, onClick = vm::downloadAutoEqIndex)
        }
        if (ui.busy) LinearProgressIndicator(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.onSurface, trackColor = MaterialTheme.colorScheme.outlineVariant)
        val scroll = rememberLazyListState()
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll) {
            ui.applied?.let { name -> item { Text(say.autoeqApplied(name), Modifier.padding(Space.gutter)) } }
            if (ui.hits.isNotEmpty()) item {
                GroupCard {
                    ui.hits.forEachIndexed { i, e ->
                        GroupRow(e.name, if (ui.busy) null else ({ vm.applyAutoEq(e) }), subtitle = remember(e, say) { say.autoeqCaption(e) }, divider = i < ui.hits.lastIndex)
                    }
                }
            }
            if (!ui.tooShort && ui.hits.isEmpty()) item { Text(say.nothingMatches, Modifier.padding(Space.gutter), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            item { Text(if (prefs.eqMode == EqMode.GRAPHIC) say.autoeqCreditGraphic else say.autoeqCredit, Modifier.padding(Space.gutter), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}
