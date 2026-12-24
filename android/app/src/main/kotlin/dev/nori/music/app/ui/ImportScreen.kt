package dev.nori.music.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.ImportViewModel
import dev.nori.music.data.ImportSource
import dev.nori.music.ffi.library.ImportPick
import dev.nori.music.ffi.model.M3uEntry
import dev.nori.music.ffi.model.Song
import kotlinx.coroutines.launch

/**
 * An import under review: each song of the list as found, changed by a tap, then made a playlist; or the
 * songs a sync of an imported playlist could not find, Done adding those chosen to it.
 */
@Composable
fun ImportScreen(source: ImportSource?, actions: ActionsViewModel, vm: ImportViewModel = viewModel()) {
    val nav = LocalNav.current
    LaunchedEffect(source) { if (source != null) vm.open(source) else if (!vm.opened) nav.back() }
    val load by vm.ui.collectAsStateWithLifecycle()
    val tell = LocalMessages.current
    LaunchedEffect(vm) { vm.failures.collect { tell(say.pageFailure(it)) } }
    var reviewing by remember { mutableStateOf<Int?>(null) }
    var naming by remember { mutableStateOf(false) }
    // The playlist being made: the review stays until it is, and is not sent twice.
    var sending by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val send: (suspend () -> Boolean) -> Unit = { done -> if (!sending) scope.launch { sending = true; if (done()) nav.back() else sending = false } }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.SONGS) }) { review ->
        val name = remember(review.list, say) { say.importName(review.list) }
        val chosen = review.chosen
        val missed = vm.source as? ImportSource.Missed
        Column {
            LargeTitle(name) {
                if (missed != null) TextAction(say.done, { send { actions.answerImported(missed.playlist, missed.asked, review.picks) } }, enabled = !sending)
                else TextAction(say.createPlaylist, { naming = true }, enabled = !sending && !review.matching && chosen.isNotEmpty())
            }
            if (review.matching) {
                Caption(say.importFinding(review.looked, review.picks.size, review.secondsLeft), Modifier.padding(horizontal = Space.gutter), caps = false)
                LinearProgressIndicator(
                    progress = { review.looked.toFloat() / review.picks.size.coerceAtLeast(1) },
                    Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 8.dp),
                    color = MaterialTheme.colorScheme.onSurface, trackColor = MaterialTheme.colorScheme.outlineVariant,
                )
            } else Caption(say.importFound(chosen.size, review.picks.size), Modifier.padding(horizontal = Space.gutter), caps = false)
            if (review.cut) Caption(say.importCut(review.picks.size), Modifier.padding(horizontal = Space.gutter), caps = false)
            val scroll = rememberLazyListState()
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(top = 8.dp, bottom = Space.section + LocalChromeInset.current)) {
                itemsIndexed(review.picks) { i, pick ->
                    ImportRow(review.list.songs[i], pick, { vm.cover(it, CoverSize.ROW) }) { reviewing = i }
                }
            }
        }
        NoriDialog(naming, { naming = false }) {
            NewPlaylistDialog(name, { naming = false }) { named ->
                naming = false
                val link = (vm.source as? ImportSource.Link)?.link
                send { actions.saveImported(named, link, review.list, review.picks) }
            }
        }
        val at = reviewing
        NoriSheet(at != null, { reviewing = null }) {
            if (at != null) StandIns(review.list.songs[at], vm) { song -> vm.choose(at, song); reviewing = null }
        }
    }
}

/** A song of the list: the one found, or the list's own words, quiet, with what became of it. */
@Composable
private fun ImportRow(entry: M3uEntry, pick: ImportPick, cover: (String?) -> String?, onClick: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val song = (pick as? ImportPick.Found)?.song
    Row(
        Modifier.fillMaxWidth().clickable(enabled = pick != ImportPick.Looking, onClick = onClick).padding(horizontal = Space.gutter, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Cover(song?.let { cover(it.coverArt) }, 44.dp, mark = song?.source)
        Column(Modifier.weight(1f).padding(start = 12.dp, end = 8.dp)) {
            Text(
                song?.title ?: entry.title, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyLarge, color = if (song != null) scheme.onSurface else scheme.onSurfaceVariant,
            )
            val line = song?.line ?: entry.artist
            if (line.isNotEmpty()) RemoteLine(line, song?.isExternal == true, MaterialTheme.typography.bodySmall)
        }
        val state = when (pick) {
            ImportPick.Missing -> say.importNotFound
            ImportPick.LeftOut -> say.importLeftOut
            else -> null
        }
        if (state != null) Text(state, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
    }
}

/** The share of the screen the stand-ins' list takes. */
private const val STAND_INS_HEIGHT = 0.6f

/** What may stand in for [entry]'s song: the profile's search, its words changeable, and leaving the song out. */
@Composable
private fun StandIns(entry: M3uEntry, vm: ImportViewModel, onChoose: (Song?) -> Unit) {
    var query by remember(entry) { mutableStateOf(dev.nori.music.ffi.library.importQuery(entry)) }
    var asked by remember(entry) { mutableStateOf(query) }
    var found by remember(entry) { mutableStateOf<List<Song>?>(null) }
    LaunchedEffect(entry, asked) {
        found = null
        found = runCatching { vm.candidates(entry, asked) }.getOrDefault(emptyList())
    }
    SheetTitle(entry.title)
    if (entry.artist.isNotEmpty()) Text(
        entry.artist, Modifier.padding(start = Space.gutter, end = Space.gutter, bottom = 10.dp),
        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    SearchField(query, { query = it }, say.search, Modifier.padding(horizontal = Space.gutter), onSearch = { asked = query.trim() })
    // One height whatever it holds, the placeholders or one song or twenty: the sheet never jumps.
    LazyColumn(Modifier.remoteRestores().padding(top = 8.dp).fillMaxHeight(STAND_INS_HEIGHT)) {
        when (val songs = found) {
            null -> sketchItem(dev.nori.music.ffi.library.Reading.SEARCH)
            else -> {
                if (songs.isEmpty()) item { EmptyNote(say.importNotFound) }
                itemsIndexed(songs) { _, s ->
                    ImportRow(M3uEntry(null, s.artist, s.title, ""), ImportPick.Found(s), { vm.cover(it, CoverSize.ROW) }) { onChoose(s) }
                }
            }
        }
        item { ActionRow(say.leaveOut, Iconoir.Xmark, { onChoose(null) }, divider = false) }
    }
}
