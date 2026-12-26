package dev.nori.music.app.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PageZoomTest {
    private val page = Size(1000f, 2000f)
    private val whole = CardPose(0f, 0f, 1000f, 2000f, 0f)
    private val cover = CardPose(600f, 1200f, 300f, 300f, 1f)

    /** The page's point under the finger stays under it, from either edge, however far it goes. */
    @Test fun theHeldPointStaysUnderTheFinger() {
        for (side in listOf(1f, -1f)) for (along in listOf(200f, 500f, 900f)) {
            val down = Offset(if (side > 0) 40f else 960f, 900f)
            val finger = Offset(down.x + side * along, 1100f)
            val p = heldPose(whole, down, finger, side, page, 0.55f)
            val scale = p.width / page.width
            assertEquals(finger.x, p.left + down.x * scale, 0.5f)
            assertEquals(finger.y, p.top + down.y * scale, 0.5f)
            assertEquals(p.width / p.height, 0.5f, 0.001f)
        }
    }

    /** Taken hold of, and pushed the wrong way, the page is where it was. */
    @Test fun nothingJumpsAsItIsTaken() {
        val down = Offset(300f, 700f)
        for (from in listOf(whole, CardPose(120f, 340f, 620f, 1100f, 0.4f))) {
            for (finger in listOf(down, down - Offset(200f, 90f))) assertTrue(heldPose(from, down, finger, 1f, page, 0.55f).off(from) < 0.01f)
        }
    }

    @Test fun aShortDiagonalSwipeKeepsItsVerticalSpeedFromEitherEdge() {
        for (side in listOf(1f, -1f)) {
            val down = Offset(if (side > 0) 40f else 960f, 900f)
            val finger = down + Offset(side * 75f, 50f)
            val speed = Offset(side * 1800f, -400f)
            val step = 0.0005f
            fun top(t: Float) = heldPose(whole, down, finger + speed * t, side, page, 0.55f).top
            val measured = (top(step) - top(-step)) / (2 * step)
            assertEquals(measured, heldSpeed(whole, down, finger, speed, side, page, 0.55f).top, 1f)
        }
    }

    /** Let go, it goes on from where it is at the speed it had, and ends in the cover with no bounce at rest. */
    @Test fun theSpringCarriesOnFromTheFinger() {
        val down = Offset(40f, 900f)
        val speed = Offset(1800f, -400f)
        val finger = Offset(500f, 1000f)
        val step = 0.0005f
        val held = heldPose(whole, down, finger, 1f, page, 0.55f)
        val before = heldPose(whole, down, finger - speed * step, 1f, page, 0.55f)
        val at = heldSpeed(whole, down, finger, speed, 1f, page, 0.55f)
        assertEquals((held.left - before.left) / step, at.left, 40f)
        assertEquals((held.top - before.top) / step, at.top, 40f)
        assertEquals((held.width - before.width) / step, at.width, 40f)

        val spring = CardSpring(held, at, 320f)
        assertTrue(spring.at(cover, 0f).off(held) < 0.01f)
        assertEquals(at.left, spring.speedAt(cover, 0f).left, 0.01f)
        assertTrue(spring.at(cover, 0.7f).off(cover) < 1f)

        val still = CardSpring(whole, CardPose.STILL, 320f)
        val widths = (0..60).map { still.at(cover, it / 60f).width }
        assertTrue(widths.zipWithNext().all { (a, b) -> b <= a + 0.01f } && widths.all { it >= cover.width - 0.01f })
    }
}
