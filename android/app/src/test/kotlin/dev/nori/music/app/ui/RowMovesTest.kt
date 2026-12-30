package dev.nori.music.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class RowMovesTest {
    private fun RowMoves.shows(now: String): String = over(now.toList()) { it.toString() }.joinToString("")
    private fun RowMoves.took(shown: String, from: Int, to: Int) = moved(shown.map { it.toString() }, from, to)
    private fun RowMoves.stored(now: String) = seen(now.map { it.toString() })

    @Test fun `a moved row never shows where it came from while the list catches up`() {
        val moves = RowMoves()
        moves.took("abcd", 0, 2)
        assertEquals("bcad", moves.shows("abcd"))
        // A second move before the first is stored, then each answer in turn.
        moves.took("bcad", 3, 0)
        for (now in listOf("abcd", "bcad", "dbca")) {
            assertEquals("dbca", moves.shows(now))
            moves.stored(now)
            assertEquals("dbca", moves.shows(now))
        }
        // Done: the list going back to an earlier order is somebody's change.
        assertEquals("abcd", moves.shows("abcd"))
    }

    @Test fun `a refused move and a change made elsewhere show the list as it is`() {
        val moves = RowMoves()
        moves.took("abcd", 0, 3)
        moves.failed()
        assertEquals("abcd", moves.shows("abcd"))
        moves.took("abcd", 0, 3)
        assertEquals("abd", moves.shows("abd"))
        moves.stored("abd")
        assertEquals("abcd", moves.shows("abcd"))
    }

    @Test fun `a song moved past its twin leaves nothing waiting`() {
        val moves = RowMoves()
        moves.took("aab", 0, 1)
        assertEquals("aab", moves.shows("aab"))
        moves.stored("aab")
        moves.took("aab", 2, 0)
        assertEquals("baa", moves.shows("aab"))
    }

    @Test fun `a drop rests past the rows between, whatever their heights`() {
        val drag = QueueDrag().apply { size = 4; heights += mapOf(0 to 50f, 1 to 80f, 2 to 60f, 3 to 50f) }
        assertEquals(140f, drag.rest(0, 2), 0f)
        assertEquals(-130f, drag.rest(2, 0), 0f)
        assertEquals(0f, drag.rest(1, 1), 0f)
    }
}
