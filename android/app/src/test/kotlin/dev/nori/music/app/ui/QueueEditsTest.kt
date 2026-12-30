package dev.nori.music.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class QueueEditsTest {
    @Test fun `dragging near either edge speeds up and scrolling keeps the held row under the finger`() {
        assertEquals(0f, queueScrollSpeed(50f, 100f, 56f), 0f)
        assertEquals(-5f, queueScrollSpeed(28f, 480f, 56f), 0f)
        assertEquals(5f, queueScrollSpeed(452f, 480f, 56f), 0f)
        assertEquals(10f, queueScrollSpeed(500f, 480f, 56f), 0f)
        val drag = QueueDrag().apply { from = 2; size = 100; rowHeight = 56f; startTop = 112f; placedTop = 112f }
        drag.moveBy(300f)
        drag.scrolled = 1120f
        drag.moveBy(drag.scrolled)
        drag.placedTop = -56f
        assertEquals(412f, drag.placedTop + drag.translation, 0f)
        assertEquals(27, drag.target())
        drag.clear()
        assertEquals(0f, drag.scrolled, 0f)
    }

    @Test fun `a row keeps its key when a song before it goes`() {
        val before = queueKeys(listOf("a", "b", "c", "b"))
        assertEquals(listOf("a#1", "b#1", "c#1", "b#2"), before)
        val after = queueKeys(listOf("b", "c", "b"))
        assertEquals(before.drop(1), after)
        // A song twice: taking out the first makes the second the first, which is the one that closes up.
        assertEquals(listOf("a#1", "c#1", "b#1"), queueKeys(listOf("a", "c", "b")))
    }

    @Test fun `the held row follows the finger and the rows it passes step aside`() {
        val h = 100f
        assertEquals(1, reorderTarget(1, 40f, h, 5))
        assertEquals(3, reorderTarget(1, 160f, h, 5))
        assertEquals(4, reorderTarget(1, 10_000f, h, 5))
        assertEquals(0, reorderTarget(1, -10_000f, h, 5))
        assertEquals("no row measured yet", 1, reorderTarget(1, 160f, 0f, 5))

        // Row 1 held and dragged down past two rows: 2 and 3 move up a row each, 0 and 4 stay.
        val shift = { at: Int -> reorderShift(at, 1, 3, 160f, h) }
        assertEquals(listOf(0f, 160f, -h, -h, 0f), (0..4).map(shift))
        // Dragged up past one row: that row moves down.
        assertEquals(listOf(0f, h, -60f, 0f), (0..3).map { reorderShift(it, 2, 1, -60f, h) })
    }

    @Test fun `a song is not dropped among the ones played or above the one playing`() {
        val h = 100f
        // Row 2 plays: a song held at row 4 goes no higher than row 3.
        assertEquals(3, reorderTarget(4, -10_000f, h, 6, first = 3))
        assertEquals(5, reorderTarget(4, 10_000f, h, 6, first = 3))
        // A row above the floor (never lifted) is not pushed down by it.
        assertEquals(1, reorderTarget(1, 0f, h, 6, first = 3))
        assertEquals(4, reorderTarget(4, -10_000f, h, 5, first = 9))
    }

    @Test fun `the queue follows the song playing unless scrolled away`() {
        assertTrue(queueFollows("a#1", "a#1", atEnd = false))
        assertTrue("at the end, where the song could go no higher", queueFollows("x#1", "a#1", atEnd = true))
        assertFalse("scrolled elsewhere", queueFollows("x#1", "a#1", atEnd = false))
        assertFalse("nothing playing", queueFollows("a#1", null, atEnd = true))
    }

    @Test fun `a drop holds the rows until the queue has changed or the move is answered`() {
        val d = QueueDrag()
        d.rowHeight = 100f
        d.size = 4
        d.from = 0
        d.offset.floatValue = 200f
        assertEquals(2, d.target())
        val queue = QueueOrder(listOf("a", "b", "c", "d"), listOf(0, 1, 2, 3))
        d.landing = dev.nori.music.data.Pending(queue, ticket = 7)
        assertFalse(d.landed(queue, answered = 6))
        assertEquals(-100f, d.step(1), 0f)
        assertTrue(d.landed(queue.copy(songs = listOf("b", "c", "a", "d")), answered = 6))
        assertTrue("shuffle changes only the order before the answer arrives",
            d.landed(queue.copy(order = listOf(1, 2, 0, 3)), answered = 6))
        assertTrue("answered, the queue as it was", d.landed(queue, answered = 7))
        d.clear()
        assertNull(d.from)
        assertNull(d.target())
        assertEquals(0f, d.step(1), 0f)
        assertFalse(d.landed(queue, answered = 7))
    }

    @Test fun `the held row stays among the places it can land in, and says when it changes place`() {
        val d = QueueDrag()
        d.rowHeight = 100f
        d.size = 6
        d.first = 2
        d.from = 3
        assertFalse(d.moveBy(40f))
        assertTrue(d.moveBy(20f))
        assertEquals(4, d.target())
        d.moveBy(10_000f)
        assertEquals("no further than the last row", 200f, d.offset.floatValue, 0f)
        d.moveBy(-10_000f)
        assertEquals("no higher than the first after the song playing", -100f, d.offset.floatValue, 0f)
        assertEquals(listOf(0f, 0f, 100f, 0f, 0f), (0..4).map { d.step(it) })
    }

    @Test fun `a song already played goes back among those to come, or stays where it was`() {
        // Row 3 plays, 40 px of captions in its item: rows 0..2 have played, 4 and 5 are to come.
        val d = QueueDrag().apply { rowHeight = 100f; nowHeight = 140f; size = 6; first = 4; from = 1 }
        assertFalse(d.moveBy(-50f))
        assertEquals("it has nowhere to go up there", 0f, d.offset.floatValue, 0f)
        assertFalse(d.moveBy(140f))
        assertEquals("nor among the songs played", listOf(0f, 0f, 0f), (2..4).map { d.step(it) })
        assertTrue(d.moveBy(30f))
        assertEquals("right after the song playing, which moves up", 3, d.target())
        assertEquals(listOf(0f, -100f, -100f, 0f, 0f), listOf(0, 2, 3, 4, 5).map { d.step(it) })
        assertEquals(240f, d.rest(1, 3), 0f)
        assertTrue(d.moveBy(130f))
        assertEquals(4, d.target())
        assertEquals(340f, d.rest(1, 4), 0f)
        d.moveBy(10_000f)
        assertEquals(440f, d.offset.floatValue, 0f)
        assertEquals(5, d.target())
        assertTrue(d.moveBy(-10_000f))
        assertEquals(1, d.target())
    }

    @Test fun `the undo offers the last song taken out, once`() {
        val u = QueueUndo<String>()
        assertNull(u.undo())
        val first = u.took("one", 3, "one#1", -1f)
        assertSame(first, u.shown)
        val second = u.took("two", 5, "two#1", 0f)
        assertSame(second, u.shown)
        u.expire(first)
        assertSame("an older undo running out leaves the newer", second, u.shown)

        val back = u.undo()!!
        assertEquals("two", back.item)
        assertEquals(5, back.index)
        assertNull(u.shown)
        assertNull("once", u.undo())
        assertSame(back, u.returning)
        u.arrived("one#1")
        assertSame(back, u.returning)
        u.arrived("two#1")
        assertNull(u.returning)
    }

    @Test fun `a late arrival cannot take the slide from the next swipe undo`() {
        val u = QueueUndo<String>()
        val first = u.took("song", 1, "song#1", -1f)
        u.undo()
        val second = u.took("song", 4, "song#2", -1f)
        assertNull(u.returning)
        u.undo()
        u.arrived(first.key!!)
        assertSame(second, u.returning)
        assertEquals(-1f, u.returning!!.side, 0f)
        u.arrived(second.key!!)
        assertNull(u.returning)
    }

    @Test fun `a clear's undo brings no row back sliding`() {
        val u = QueueUndo<String>()
        u.took("cleared", -1, null, 0f)
        assertEquals("cleared", u.undo()!!.item)
        assertNull(u.returning)
    }

    @Test fun `an undo not taken runs out`() {
        val u = QueueUndo<String>()
        val t = u.took("one", 0, "one#1", -1f)
        u.expire(t)
        assertNull(u.shown)
        assertNull(u.undo())
        assertNull(u.returning)
    }
}
