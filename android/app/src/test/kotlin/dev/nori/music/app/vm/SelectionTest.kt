package dev.nori.music.app.vm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The selection bar's state: picked rows end with back and with any change of page. */
class SelectionTest {
    private fun picked() = Selection { item: String -> item }

    @Test fun `a long press picks and a second one puts back`() {
        val s = picked()
        s.toggle("a"); s.toggle("b")
        assertEquals(listOf("a", "b"), s.items.value)
        s.toggle("a")
        assertEquals(listOf("b"), s.items.value)
    }

    @Test fun `back is taken only while selection is active`() {
        val s = picked()
        assertFalse("back belongs to the page before any selection", s.back())
        s.onPage("album/1")
        s.toggle("a")
        assertTrue("back is taken by the selection", s.back())
        assertEquals(emptyList<String>(), s.items.value)
        assertFalse("back belongs to the page after clearing the selection", s.back())
    }

    @Test fun `only leaving a known page ends selection`() {
        for ((from, to, want) in listOf(
            Triple(null, "home", listOf("a")),
            Triple("album/1", "album/1", listOf("a")),
            Triple("album/1", "home", emptyList()),
        )) {
            val s = picked()
            from?.let(s::onPage)
            s.toggle("a")
            s.onPage(to)
            assertEquals("$from to $to", want, s.items.value)
        }
    }
}
