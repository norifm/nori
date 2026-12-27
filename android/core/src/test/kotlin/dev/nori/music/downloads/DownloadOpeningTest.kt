package dev.nori.music.downloads

import org.junit.Assert.assertEquals
import org.junit.Test

class DownloadOpeningTest {
    private data class Profile(val id: String)

    @Test fun keptPlaylistRemovalBelongsToTheOpeningThatReportedTheSongGone() {
        val first = Profile("a")
        val opening = DownloadOpening(first, 1L)
        val files = mapOf(1L to "a/42", 2L to "b/42")
        fun removedAfterSwitchTo(next: Profile?): List<String> {
            var current: Profile? = first
            val removed = mutableListOf<String>()
            val posted = opening.removal({ current }) { handle -> removed += files.getValue(handle) }
            current = next
            posted.run()
            return removed
        }

        assertEquals(listOf("a/42"), removedAfterSwitchTo(first))
        assertEquals("same song ID on another profile", emptyList<String>(), removedAfterSwitchTo(Profile("b")))
        assertEquals("between profiles", emptyList<String>(), removedAfterSwitchTo(null))
        assertEquals("reopened original profile", emptyList<String>(), removedAfterSwitchTo(Profile("a")))
    }
}
