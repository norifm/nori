package dev.nori.music.app.ui

import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** What a page remembers, through its screen being let go of and through the process ending. */
class KeptTest {
    private enum class Stage { MENU, DETAILS }
    private class Song

    @Test fun `the screen made anew takes the same state, and sees what changed meanwhile`() {
        val kept = KeptStates()
        val state = mutableStateOf<Song?>(null)
        val saved = kept.save("a", state, secret = false)
        val song = Song()
        state.value = song
        val back = kept.restore<Song?>(saved)
        assertSame(state, back)
        assertSame(song, back?.value)
    }

    @Test fun `text, switches and choices outlive the process`() {
        for (value in listOf("typed", true, 7, Stage.DETAILS, null)) {
            val back: MutableState<Any?>? = KeptStates().restore(KeptStates().save("a", mutableStateOf(value), secret = false))
            assertTrue(back != null)
            assertEquals(value, back!!.value)
        }
    }

    @Test fun `a password never reaches Android's saved state, nor does what it can't hold`() {
        assertEquals(listOf("a"), KeptStates().save("a", mutableStateOf("hunter2"), secret = true))
        assertEquals(listOf("b"), KeptStates().save("b", mutableStateOf(Song()), secret = false))
        assertEquals(listOf("c"), KeptStates().save("c", mutableStateOf("x".repeat(100_000)), secret = false))
        assertNull(KeptStates().restore<String>(listOf("a")))
    }

    @Test fun `pages left for good do not pile up`() {
        val kept = KeptStates()
        val first = kept.save("0", mutableStateOf(Song()), secret = false)
        for (i in 1..KeptStates.MOST) kept.save("$i", mutableStateOf(Song()), secret = false)
        assertNull(kept.restore<Song>(first))
    }
}
