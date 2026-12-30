package dev.nori.music.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FirstFrameTest {
    private var now = 0L
    private val first = FirstFrame { now }

    /** The frames held before one goes out, 16 ms apart. */
    private fun held(): Int {
        var frames = 0
        while (!first.drawing()) { frames++; now += 16 }
        return frames
    }

    @Test fun `a start goes out with its first composition`() {
        assertFalse(first.drawing())
        first.composed()
        assertEquals(0, held())
        assertFalse(first.holding)
    }

    @Test fun `a screen that comes back waits for the covers it asks for`() {
        first.returns()
        first.composed()
        assertFalse(first.drawing())
        val one = first.waitFor()
        val two = first.waitFor()
        repeat(5) { assertFalse(first.drawing()) }
        one(); one()
        repeat(5) { assertFalse(first.drawing()) }
        two()
        assertEquals(2, held())
        first.waitFor()
        assertTrue(first.drawing())
    }

    @Test fun `it never waits longer than half a second`() {
        first.returns()
        first.composed()
        first.waitFor()
        now = 499
        assertFalse(first.drawing())
        now = 500
        assertTrue(first.drawing())
    }
}
