package dev.nori.music.downloads

import org.junit.Assert.assertEquals
import org.junit.Test

class FeedTest {
    @Test fun aLibraryIsHandedOverALittleAtATimeInOrder() {
        val feed = Feed<Int>(most = 4, low = 2)
        feed.add((1..9).toList())
        assertEquals(listOf(1, 2, 3, 4), feed.next(held = 0))
        assertEquals("enough are with media3", emptyList<Int>(), feed.next(held = 3))
        assertEquals("topped up before it runs dry", listOf(5, 6), feed.next(held = 2))
        assertEquals("only those that still waited", listOf(8), feed.drop(listOf(5, 8, 42)))
        feed.add(listOf(7, 10))
        assertEquals("asked for twice, handed over once", listOf(7, 9, 10), feed.next(held = 1))
        assertEquals(emptyList<Int>(), feed.next(held = 0))
    }

    @Test fun nothingIsLeftOnceCleared() {
        val feed = Feed<Int>()
        feed.add((1..500).toList())
        feed.clear()
        assertEquals(emptyList<Int>(), feed.next(held = 0))
    }
}
