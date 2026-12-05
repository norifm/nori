package dev.nori.music.app.ui

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class SleeveMoveTest {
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
