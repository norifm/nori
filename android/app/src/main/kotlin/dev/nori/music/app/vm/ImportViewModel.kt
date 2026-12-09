package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.app.ui.say
import dev.nori.music.ffi.LinkRead
import dev.nori.music.ffi.library.ImportList
import dev.nori.music.ffi.model.M3uEntry
import dev.nori.music.ffi.model.Song
import dev.nori.music.net.lifted
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Where an import's songs come from: a link the core reads, or a list a picked file held. */
sealed interface ImportSource {
    data class Link(val link: String) : ImportSource
    data class Of(val list: ImportList) : ImportSource
}

/** What one song of the list under review became. */
sealed interface ImportPick {
    data object Looking : ImportPick
    data class Found(val song: Song) : ImportPick
    data object Missing : ImportPick
    data object LeftOut : ImportPick
}

/** The list under review: its songs as named, what each became, and whether Spotify gave only part of it ([cut]). */
data class ImportReview(val list: ImportList, val picks: List<ImportPick>, val cut: Boolean) {
    val matching: Boolean get() = picks.any { it == ImportPick.Looking }
    val chosen: List<Song> get() = picks.mapNotNull { (it as? ImportPick.Found)?.song }
}

/** The import review page: the list read, its songs matched a page at a time (`Client::playlist_link_match`), each pick changeable. */
class ImportViewModel(app: Application) : NoriViewModel(app) {
    private val _ui = MutableStateFlow<Load<ImportReview>>(Load.Loading)
    val ui: StateFlow<Load<ImportReview>> = _ui.asStateFlow()
    private var source: ImportSource? = null
    /** Whether a source was opened: a page brought back without one has nothing to show. */
    val opened: Boolean get() = source != null

    fun open(source: ImportSource) {
        if (source == this.source) return
        this.source = source
        viewModelScope.launch {
            try {
                val (list, cut) = when (source) {
                    is ImportSource.Of -> source.list to false
                    is ImportSource.Link -> when (val read = withContext(Dispatchers.IO) { lifted { client().playlistLinkRead(source.link) } }) {
                        LinkRead.NotAList -> { _ui.value = Load.Failed(say.linkNotAList); return@launch }
                        LinkRead.Unreadable -> { _ui.value = Load.Failed(say.linkUnreadable); return@launch }
                        is LinkRead.List -> read.list to read.cut
                    }
                }
                _ui.value = Load.Ready(ImportReview(list, list.songs.map { ImportPick.Looking }, cut))
                var from: UInt? = 0u
                while (from != null) {
                    val at = from
                    val page = withContext(Dispatchers.IO) { lifted { client().playlistLinkMatch(list.songs, at) } }
                    edit { picks -> page.found.forEachIndexed { i, s -> picks[at.toInt() + i] = s?.let(ImportPick::Found) ?: ImportPick.Missing } }
                    from = page.next
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("import", e)
                _ui.value = Load.Failed(say.pageFailure(e))
            }
        }
    }

    /** What may stand in for [entry]'s song, searched by [query] (`Client::playlist_import_candidates`). */
    suspend fun candidates(entry: M3uEntry, query: String): List<Song> =
        withContext(Dispatchers.IO) { lifted { client().playlistImportCandidates(entry, query) } }

    /** Row [index] takes [song], or is left out. */
    fun choose(index: Int, song: Song?) = edit { it[index] = song?.let(ImportPick::Found) ?: ImportPick.LeftOut }

    private fun edit(change: (MutableList<ImportPick>) -> Unit) = _ui.update { load ->
        if (load is Load.Ready) Load.Ready(load.data.copy(picks = load.data.picks.toMutableList().also(change))) else load
    }
}
