package dev.nori.music.app.ui

import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.assertEquals
import org.junit.Test

class CoverPlacementTest {
    @Test fun `a small stand-in and the full picture land on the same pixels`() {
        // A hero taller than square on a 1080 px wide phone: the card's 300 px copy, then the full picture.
        for ((w, h, left) in listOf(
            Triple(1080, 1212, -66), Triple(1080, 1080, 0), Triple(1440, 1600, -80), Triple(720, 803, -41),
        )) {
            val expected = IntOffset(left, 0) to IntSize(h, h)
            for (side in listOf(150, 300, 600, 1200)) {
                assertEquals("$side px into $w x $h", expected, coverPlacement(side, side, w.toFloat(), h.toFloat()))
            }
        }
    }

    @Test fun `the picture covers the area, centred`() {
        val (at, size) = coverPlacement(1000, 500, 300f, 300f)!!
        assertEquals(600, size.width)
        assertEquals(300, size.height)
        assertEquals(-150, at.x)
        assertEquals(0, at.y)
    }
}
