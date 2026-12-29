package dev.nori.music.app.vm

import org.junit.Assert.assertEquals
import org.junit.Test

class DistinctPagesTest {
    @Test fun appendingReadsOnlyIncomingKeys() {
        var reads = 0
        val pages = DistinctPages<Int, Int> { reads++; it }
        var rows = Grown.empty<Int>()
        repeat(80) { page ->
            rows = pages.from(rows, rows.size, List(60) { page * 60 + it })
        }
        assertEquals((0 until 4800).toList(), rows.toList())
        assertEquals(4800, reads)
    }

    private data class Row(val source: String?, val id: String, val title: String)

    @Test fun freshAnswerReplacesOnlyTheCachedTail() {
        val pages = DistinctPages<Row, Pair<String?, String>> { it.source to it.id }
        val a = Row(null, "1", "春")
        val b = Row("local", "1", "Spring")
        val c = Row(null, "2", "Été")
        val first = pages.from(Grown.empty(), 0, listOf(a, a.copy(title = "duplicate")))
        val cached = pages.from(first, 1, listOf(a, b, c))
        val fresh = pages.from(cached, 1, listOf(c, a))
        assertEquals(listOf(a, b, c), cached.toList())
        assertEquals(listOf(a, c), fresh.toList())
        assertEquals(listOf(a, c, b), pages.from(fresh, 2, listOf(b, c)).toList())
    }

    @Test fun onlyPublishedRowsCountAfterCancellationOrRelist() {
        val pages = DistinctPages<Int, Int> { it }
        val first = pages.from(Grown.empty(), 0, listOf(1, 2))
        pages.from(first, 2, listOf(3)) // Grouping canceled before publication.
        assertEquals(listOf(1, 2, 3), pages.from(first, 2, listOf(2, 3)).toList())
        val changed = pages.replace(listOf(4, 5, 6))
        val next = pages.from(changed, 3, listOf(1, 4))
        assertEquals(listOf(4, 5, 6, 1), next.toList())
        assertEquals(listOf(5, 4), pages.from(next, 0, listOf(5, 4)).toList())
    }
}
