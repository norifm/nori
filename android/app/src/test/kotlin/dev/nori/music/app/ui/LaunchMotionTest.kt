package dev.nori.music.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class LaunchMotionTest {
    @Test fun `the mark only grows and turns forward through the reveal`() {
        for (reach in listOf(70f, 440f, 900f)) {
            var angle = launchAngle(0f)
            var radius = launchRadius(0f, 51f, reach)
            assertEquals(0f, angle, .001f)
            assertEquals(51f, radius, .001f)
            for (frame in 1..120) {
                val t = frame / 120f
                val nextAngle = launchAngle(t)
                val nextRadius = launchRadius(t, 51f, reach)
                assertTrue(nextAngle > angle)
                assertTrue(nextRadius >= radius)
                angle = nextAngle
                radius = nextRadius
            }
            assertTrue(radius >= reach - .001f)
        }
    }

    @Test fun `the lead in matches the speed of the zoom`() {
        for (f in listOf<(Float) -> Float>(::launchAngle, { t: Float -> launchRadius(t, 51f, 440f) })) {
            val left = f(.5f) - f(.499f)
            val right = f(.501f) - f(.5f)
            assertEquals(left, right, left * .02f)
        }
    }
}
