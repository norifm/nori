package dev.nori.music.app.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.unit.IntSize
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

    @Test fun `dragging the player out and back follows the finger on every mini player edge`() = runBlocking {
        for (edge in SheetEdge.entries) {
            val sheet = PlayerSheet(CoroutineScope(coroutineContext + Dispatchers.Unconfined))
            sheet.edge = edge
            sheet.rootSize = IntSize(1200, 2000)
            sheet.miniEdge = when (edge) {
                SheetEdge.BOTTOM -> 1800f
                SheetEdge.RIGHT -> 1000f
                SheetEdge.LEFT -> 200f
            }
            val closed = when (edge) {
                SheetEdge.BOTTOM -> Offset(0f, 1800f)
                SheetEdge.RIGHT -> Offset(1000f, 0f)
                SheetEdge.LEFT -> Offset(-1000f, 0f)
            }
            sheet.dragStart()
            var previous = 0
            for (step in (0..20) + (19 downTo 0)) {
                sheet.dragBy((previous - step) * closed.getDistance() / 20)
                val expected = closed * (1f - step / 20f)
                assertEquals("$edge step $step", expected.x, sheet.offset().x, 0.01f)
                assertEquals("$edge step $step", expected.y, sheet.offset().y, 0.01f)
                assertFalse(sheet.restsOpen)
                previous = step
            }
        }
    }

    @Test fun `predictive back keeps the player open as the finger moves and reverses`() = runBlocking {
        val sheet = PlayerSheet(this, startOpen = true)
        sheet.miniEdge = travel
        // Dropping Back on the first partial frame makes the player disappear instead of following the finger.
        val offsets = (0..20).map { step ->
            sheet.backBy(step / 20f)
            assertTrue(sheet.isOpen && sheet.restsOpen && sheet.shown)
            sheet.offset().y
        }
        assertTrue(offsets.last() in 1f..travel / 2)
        assertTrue(offsets.zipWithNext().all { (a, b) -> b > a && b - a < travel / 20 })
        for (step in 19 downTo 0) {
            sheet.backBy(step / 20f)
            assertEquals(offsets[step], sheet.offset().y, 0.01f)
            assertTrue(sheet.isOpen && sheet.restsOpen && sheet.shown)
        }
        assertTrue(sheet.covers)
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

    @Test fun `the flying cover leaves from the mini cover, only grows on the sheet and lands on the sleeve as drawn`() = runBlocking {
        // A phone's mini player (its top and its cover) and the sleeve as the player lays it out: from the top with
        // height to spare; raised by as much as its column runs past a short screen (footOnScreen), 27 px on a
        // 1080 x 2340 phone and 404 px on a 720 x 1280 one; and that grown by 8 px past every side (burn-in's bleed).
        class Phone(val miniEdge: Float, val miniCover: Rect, val sleeve: Rect)
        val tall = 1080f / 0.56f
        val mini = Rect(42f, 2134f, 150f, 2242f)
        val phones = mapOf(
            "height to spare" to Phone(2120f, mini, Rect(0f, 0f, 1080f, tall)),
            "overflowing" to Phone(2120f, mini, Rect(0f, -27f, 1080f, tall - 27f)),
            "overflowing, bleeding" to Phone(2120f, mini, Rect(-8f, -35f, 1088f, (1080f + 16f) / 0.56f - 35f)),
            "overflowing a short screen" to Phone(1100f, Rect(28f, 1110f, 124f, 1206f), Rect(0f, -404f, 720f, 720f / 0.56f - 404f)),
        )
        for ((layout, phone) in phones) {
            val sheet = PlayerSheet(CoroutineScope(Dispatchers.Unconfined))
            sheet.miniEdge = phone.miniEdge
            sheet.miniCover = phone.miniCover
            val sleeve = phone.sleeve
            val from = sheet.miniCover.translate(-sheet.closed())
            fun flown() = coverFlight(sheet.progress.value, from, sleeve).translate(sheet.offset())

            sheet.progress.snapTo(1e-4f)
            val left = flown()
            assertEquals("$layout: leaves from the mini cover's top", sheet.miniCover.top, left.top, 1f)
            assertEquals("$layout: leaves from the mini cover's left", sheet.miniCover.left, left.left, 1f)
            assertEquals("$layout: leaves at the mini cover's size", sheet.miniCover.height, left.height, 1f)

            // On its way, in the sheet's coordinates, where the sheet's top edge cuts it: over that edge once it has
            // eased onto it, and never less of it below the edge than a moment before, opening or put away.
            var shown = 0f
            for (step in 0..1000) {
                val t = step / 1000f
                val cover = coverFlight(t, from, sleeve)
                if (t >= 0.35f) assertTrue("$layout: covers the sheet's top edge at $t", cover.top <= 0f)
                val below = cover.bottom - maxOf(cover.top, 0f)
                assertTrue("$layout: $below px below the sheet's top at $t, $shown before", below >= shown - 0.01f)
                shown = below
            }

            // The move's last frame, then open: the sleeve draws the cover from there on, its square centered in it.
            sheet.progress.snapTo(1f - 1e-4f)
            val transport = sheet.offset().y
            val last = flown()
            sheet.progress.snapTo(1f)
            val held = Rect(sleeve.center.x - sleeve.height / 2f, sleeve.top, sleeve.center.x + sleeve.height / 2f, sleeve.bottom)
                .translate(sheet.offset())
            assertEquals("$layout: the transport holds its place", transport, sheet.offset().y, 1f)
            assertEquals("$layout: top", held.top, last.top, 1f)
            assertEquals("$layout: left", held.left, last.left, 1f)
            assertEquals("$layout: size", held.height, last.height, 1f)

            // As the sheet enters its final fade-out (t = 0.1), the cover is already mostly tucked into the
            // mini cover slot instead of lingering oversized and far off to the right.
            val docking = coverFlight(0.1f, from, sleeve)
            val horizontalLeft = (docking.center.x - from.center.x) / (sleeve.center.x - from.center.x)
            val sizeLeft = (docking.height - from.height) / (sleeve.height - from.height)
            assertTrue("$layout: still ${(horizontalLeft * 100).toInt()}% across at t=0.1", horizontalLeft < 0.1f)
            assertTrue("$layout: still ${(sizeLeft * 100).toInt()}% grown at t=0.1", sizeLeft < 0.06f)
        }
    }
}
