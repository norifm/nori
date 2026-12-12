package dev.nori.music.app.vm

import dev.nori.music.ffi.library.SearchItem
import dev.nori.music.ffi.library.SearchKind
import dev.nori.music.ffi.library.SearchLayout
import dev.nori.music.ffi.library.SearchSection
import dev.nori.music.ffi.library.SearchShown
import dev.nori.music.ffi.library.SearchView
import org.junit.Assert.assertEquals
import org.junit.Test

class SearchUiTest {
    @Test
    fun onlyTheCurrentQueryUpdatesThePageAndKeepsTheFieldAsTyped() {
        val typed = SearchUi(query = " aph ")
        val layout = SearchLayout(SearchItem(SearchKind.ARTISTS, 0u), listOf(SearchSection(SearchKind.SONGS, listOf(0u, 1u), more = true)))
        val answer = SearchView("aph", "aph", SearchShown.Asking(null), libraryOnly = false, libraryOffered = true, listOf(SearchKind.SONGS, SearchKind.ARTISTS), SearchKind.SONGS, layout)
        val late = answer.copy(text = "ap", query = "ap", answer = SearchShown.NothingFound)
        assertEquals(typed, typed.with(late))
        val ui = typed.with(answer)
        assertEquals(" aph ", ui.query)
        assertEquals(answer.answer, ui.answer)
        assertEquals(ui, ui.with(late))
        assertEquals(listOf(SearchKind.SONGS, SearchKind.ARTISTS), ui.kinds)
        assertEquals(SearchKind.SONGS, ui.kind)
        assertEquals(layout, ui.layout)
        assertEquals(true, ui.libraryOffered)
        assertEquals(false, ui.libraryOnly)
        val on = ui.with(answer.copy(libraryOnly = true))
        assertEquals(true, on.libraryOnly)
        assertEquals(layout, on.layout)
        assertEquals(false, on.with(answer.copy(libraryOffered = false)).libraryOffered)
    }
}
