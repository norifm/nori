package dev.nori.music.app.ui

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class SleeveMoveTest {
    @Test fun `the sleeve and mini player only turn toward an available song`() {
        for (bar in listOf(false, true)) for (direction in listOf(-1, 1)) {
            fun release(distance: Float, speed: Float, available: Boolean = true) = swipeTurn(
                distance * direction, speed * direction, width = 1000f,
                hasBefore = direction < 0 || available, hasAfter = direction > 0 || available, bar = bar,
            )
            assertEquals(0, release(100f, 0f))
            assertEquals(direction, release(400f, 0f))
            assertEquals(0, release(100f, -1200f))
            assertEquals(if (bar) direction else 0, release(100f, 950f))
            assertEquals(direction, release(100f, 1200f))
            assertEquals(0, release(400f, 1200f, available = false))
        }
    }

    @Test fun `only the current move can settle the sleeve`() = runBlocking {
        val first = Job()
        val next = Job()
        var current = first
        val settled = mutableListOf<Job>()

        val oldCleanup = launch(start = CoroutineStart.UNDISPATCHED) {
            if (awaitCurrentSleeveMove(first) { current }) settled += first
        }
        current = next
        first.cancel()
        oldCleanup.join()

        val nextCleanup = launch(start = CoroutineStart.UNDISPATCHED) {
            if (awaitCurrentSleeveMove(next) { current }) settled += next
        }
        next.complete()
        nextCleanup.join()
        assertEquals(listOf(next), settled)
    }
}
