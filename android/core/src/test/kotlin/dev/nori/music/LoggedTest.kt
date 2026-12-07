package dev.nori.music

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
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
}
