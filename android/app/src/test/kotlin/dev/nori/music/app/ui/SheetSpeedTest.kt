package dev.nori.music.app.ui

import androidx.compose.ui.geometry.Rect
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SheetSpeedTest {
    private val travel = 2000f

    @Test fun `the sheet carries on the finger's way, and from rest when the finger went the other way`() {
        // target, finger velocity (positive towards putting it away), sheets a second (positive towards opening)
        val cases = listOf(
            Triple(1f, -400f, 0.2f),
            Triple(0f, 400f, -0.2f),
            Triple(1f, 400f, 0f),
            Triple(0f, -400f, 0f),
            Triple(1f, 0f, 0f),
        )
        for ((target, velocity, speed) in cases) {
            assertEquals("to $target at $velocity px/s", speed, sheetSpeed(target, velocity, travel), 1e-6f)
        }
    }

    @Test fun `coverInFlight holds only while moving between endpoints with a measured mini cover`() = runBlocking {
        val sheet = PlayerSheet(CoroutineScope(Dispatchers.Unconfined))
        sheet.fliesCover = true
        sheet.miniCover = Rect(16f, 2000f, 124f, 2108f)

        assertFalse("closed at rest", sheet.coverInFlight)
        sheet.progress.snapTo(0.01f)
        assertTrue("just lifted", sheet.coverInFlight)
        sheet.progress.snapTo(0.5f)
        assertTrue("mid flight", sheet.coverInFlight)
        sheet.progress.snapTo(1f)
        assertFalse("open at rest", sheet.coverInFlight)

        sheet.progress.snapTo(0.5f)
        sheet.fliesCover = false
        assertFalse("panel does not fly cover", sheet.coverInFlight)

        sheet.fliesCover = true
        sheet.miniCover = Rect.Zero
        assertFalse("mini cover not measured yet", sheet.coverInFlight)
    }
}
