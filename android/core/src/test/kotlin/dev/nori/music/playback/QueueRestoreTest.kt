package dev.nori.music.playback

import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Test

class QueueRestoreTest {
    @Test fun `removing the playing song and undoing it keeps the copy chosen in shuffle order`() {
        val items = arrayListOf("x", "playing", "x", "y")
        val uids = arrayListOf(5L, 6L, 7L, 8L)
        // Play order 3, 1, 0, 2. The first x plays next even though the second x moves into slot 1.
        val next = removeQueueEntries(items, uids, current = 1, from = 1, to = 2, next = 0)
        assertEquals(5L, uids[next])
        assertEquals(listOf("x", "x", "y"), items)
        val restored = restoreQueueEntries(items, uids, next, 9L, listOf(1 to "playing"))
        assertEquals(5L, uids[restored])
        assertEquals(listOf(5L, 9L, 7L, 8L), uids)
    }

    @Test fun `undo matches sequential insertion even with duplicate songs and intervening edits`() {
        val random = Random(17)
        repeat(500) { trial ->
            val size = random.nextInt(80)
            val items = ArrayList(List(size) { it % 4 })
            val uids = ArrayList(List(size) { it.toLong() })
            val current = random.nextInt(size.coerceAtLeast(1))
            val positions = (0 until 100).shuffled(random).take(random.nextInt(101))
            val back = (if (trial % 5 == 0) positions else positions.sorted()).map { it to it % 4 }
            val expectedItems = ArrayList(items)
            val expectedUids = ArrayList(uids)
            var playing = current
            var uid = 200L
            for ((index, item) in back) {
                val at = index.coerceIn(0, expectedItems.size)
                if (expectedItems.isNotEmpty() && at <= playing) playing++
                expectedItems.add(at, item)
                expectedUids.add(at, uid++)
            }
            assertEquals(playing, restoreQueueEntries(items, uids, current, 200L, back))
            assertEquals(expectedItems, items)
            assertEquals(expectedUids, uids)
        }
    }
}
