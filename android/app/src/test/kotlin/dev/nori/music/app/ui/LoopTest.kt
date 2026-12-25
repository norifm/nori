package dev.nori.music.app.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.runtime.BroadcastFrameClock
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LoopTest {
    @Test
    fun aLoopAsksForAFrameOnlyOnceItWasDrawn() = runBlocking {
        val clock = BroadcastFrameClock()
        val loop = Loop(1000, LinearEasing)
        val job = launch(Dispatchers.Unconfined + clock) { loop.run() }
        assertFalse("composed, not drawn", clock.hasAwaiters)
        assertEquals(0f, loop.value)
        assertTrue("drawn", clock.hasAwaiters)
        clock.sendFrame(0)
        assertTrue("the first frame moves nothing, so nothing would draw it again", clock.hasAwaiters)
        clock.sendFrame(250_000_000)
        assertFalse("moved, and not drawn since", clock.hasAwaiters)
        assertEquals(0.25f, loop.value, 0.001f)
        clock.sendFrame(1_500_000_000)
        assertEquals("round again", 0.5f, loop.value, 0.001f)
        job.cancel()
    }
}
