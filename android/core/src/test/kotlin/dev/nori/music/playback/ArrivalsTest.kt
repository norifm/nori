package dev.nori.music.playback

import dev.nori.music.playback.Arrivals.Song
import org.junit.Assert.assertEquals
import org.junit.Test

class ArrivalsTest {
    @Test fun aJumpOntoTheSongHeardLeavesTheNextEndingAnEnding() {
        val a = Arrivals()
        // Next, then previous during the fade: the second jump lands on the song still heard, which says no song.
        a.sent(1)
        a.sent(2)
        assertEquals(Song.STALE, a.song(1))
        a.landed(2)
        assertEquals(Song.ENDED, a.song(2))
    }

    @Test fun aJumpArrivesWhereverAnEditMovedItsEntry() {
        val a = Arrivals()
        a.sent(1)
        // The entry jumped to moved meanwhile; the song event says the jump, at the entry's new place.
        assertEquals(Song.JUMPED, a.song(1))
        a.landed(1)
        assertEquals(Song.ENDED, a.song(1))
    }

    @Test fun aChangeNoJumpAskedForIsAnEnding() {
        val a = Arrivals()
        assertEquals(Song.ENDED, a.song(0))
        a.sent(3)
        assertEquals(Song.ENDED, a.song(4))
        assertEquals(Song.STALE, a.song(2))
    }
}
