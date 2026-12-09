package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.app.ui.say
import dev.nori.music.data.ImportReview
import dev.nori.music.data.ImportSource
import dev.nori.music.data.ImportState
import dev.nori.music.ffi.model.M3uEntry
import dev.nori.music.ffi.model.Song
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn

/** The import review page over the import under way ([dev.nori.music.data.Imports]), which outlives it. */
class ImportViewModel(app: Application) : NoriViewModel(app) {
    private val imports = nori.imports
    val ui: StateFlow<Load<ImportReview>> = imports.state.map { load(it?.second) }.stateIn(viewModelScope, SharingStarted.Eagerly, load(imports.state.value?.second))
    /** Whether an import is open: a page brought back without one has nothing to show. */
    val opened: Boolean get() = imports.state.value != null
    /** Where the import open came from. */
    val source: ImportSource? get() = imports.state.value?.first

    fun open(source: ImportSource) = imports.open(source)

    /** What may stand in for [entry]'s song, searched by [query] (`Client::playlist_import_candidates`). */
    suspend fun candidates(entry: M3uEntry, query: String): List<Song> = imports.candidates(entry, query)

    /** Row [index] takes [song], or is left out. */
    fun choose(index: Int, song: Song?) = imports.choose(index, song)

    /** The import is over: made a playlist, or given up. */
    fun close() = imports.close()

    private fun load(state: ImportState?): Load<ImportReview> = when (state) {
        null, ImportState.Reading -> Load.Loading
        is ImportState.Review -> Load.Ready(state.review)
        ImportState.NotAList -> Load.Failed(say.linkNotAList)
        ImportState.Unreadable -> Load.Failed(say.linkUnreadable)
        is ImportState.Failed -> Load.Failed(say.pageFailure(state.error))
    }
}
