package dev.nori.music.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SleeveHeightTest {
    @Test fun `a phone keeps the sleeve it had`() {
        // 20:9, 19.5:9 and 21:9: the sleeve is still 0.56 of its width tall.
        for ((w, h) in listOf(1080 to 2400, 1080 to 2340, 1080 to 2520)) {
            assertEquals("$w x $h", 1929, sleeveHeight(w, h))
        }
    }

    @Test fun `a foldable's screens show the whole cover`() {
        // Galaxy Z Fold inner (3:4) and cover (10:16) screens, from #393: the sleeve fits under the window's
        // share instead of running past what the controls leave it.
        val inner = sleeveHeight(1848, 2307)
        assertTrue("inner $inner", inner in 1848..1910)
        val cover = sleeveHeight(1248, 1862)
        assertTrue("cover $cover", cover < 1248 / 0.56f && cover <= 1862 * 0.83f)
    }

    @Test fun `never shorter than square`() {
        assertEquals(1200, sleeveHeight(1200, 1300))
    }

    @Test fun `an unknown window keeps the ratio`() {
        assertEquals(1929, sleeveHeight(1080, 0))
    }
}
