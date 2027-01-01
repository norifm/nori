package dev.nori.music.app.vm

import dev.nori.music.ffi.library.SearchGroup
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
        val groups = listOf(SearchGroup("mood", "Mood", NO_RESULTS))
        val answer = SearchView("aph", "aph", SearchShown.Asking(null), libraryOnly = false, libraryOffered = true, listOf(SearchKind.SONGS, SearchKind.ARTISTS), SearchKind.SONGS, layout, moreToLoad = listOf(SearchKind.SONGS), loadingMore = null, groups = groups, turn = 1u)
        val late = answer.copy(text = "ap", query = "ap", answer = SearchShown.NothingFound)
        assertEquals(typed, typed.with(late))
        val ui = typed.with(answer)
        assertEquals(" aph ", ui.query)
        assertEquals(answer.answer, ui.view.answer)
        assertEquals(ui, ui.with(late))
        assertEquals(listOf(SearchKind.SONGS, SearchKind.ARTISTS), ui.view.kinds)
        assertEquals(SearchKind.SONGS, ui.view.kind)
        assertEquals(layout, ui.view.layout)
        assertEquals(groups, ui.view.groups)
        assertEquals(false, ui.view.libraryOnly)
        assertEquals(listOf(SearchKind.SONGS), ui.view.moreToLoad)
        assertEquals(null, ui.view.loadingMore)
        val on = ui.with(answer.copy(libraryOnly = true))
        assertEquals(true, on.view.libraryOnly)
        assertEquals(layout, on.view.layout)
    }

    @Test
    fun anAnswerMadeBeforeAKindWasPickedDoesNotUndoIt() {
        val answer = SearchView("a", "a", SearchShown.Asking(null), libraryOnly = false, libraryOffered = false, listOf(SearchKind.ALBUMS), null, SearchLayout(null, emptyList()), emptyList(), null, emptyList(), turn = 1u)
        val picked = SearchUi(query = "a").with(answer.copy(kind = SearchKind.ALBUMS, turn = 2u))
        assertEquals(picked, picked.with(answer))
        assertEquals(null, picked.with(answer.copy(turn = 3u)).view.kind)
    }
}
