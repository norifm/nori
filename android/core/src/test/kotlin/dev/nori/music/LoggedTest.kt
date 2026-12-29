package dev.nori.music

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class LoggedTest {
    @Test
    fun cancellationGoesOnThrough() {
        assertThrows(CancellationException::class.java) { logged("a call") { throw CancellationException("left") } }
    }

    @Test
    fun aFailedLaunchEndsNeitherTheThreadNorItsScope() {
        val thread = Thread.currentThread()
        val before = thread.uncaughtExceptionHandler
        val ended = mutableListOf<Throwable>()
        thread.uncaughtExceptionHandler = Thread.UncaughtExceptionHandler { _, e -> ended += e }
        try {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined + caught)
            scope.launch { throw IllegalStateException("a panic in the core") }
            var after = false
            scope.launch { after = true }
            assertEquals(emptyList<Throwable>(), ended)
            assertTrue(after)
        } finally {
            thread.uncaughtExceptionHandler = before
        }
    }

    @Test
    fun aHandlersTaskSurvivesACancellationToo() {
        val ran = mutableListOf<String>()
        surviving("a posted task") { ran += "cancel"; throw CancellationException("a future given up") }
        surviving("a posted task") { ran += "fail"; throw IllegalStateException("a panic in the core") }
        surviving("a posted task") { ran += "next" }
        assertEquals(listOf("cancel", "fail", "next"), ran)
    }

    @Test
    fun onlyAWorkersFailureLeavesTheAppRunning() {
        assertTrue(Report.goesOnWithout(IllegalStateException(), messages = false))
        assertFalse(Report.goesOnWithout(IllegalStateException(), messages = true))
        assertFalse(Report.goesOnWithout(OutOfMemoryError(), messages = false))
    }
}
