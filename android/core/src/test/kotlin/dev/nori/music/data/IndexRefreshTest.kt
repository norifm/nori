package dev.nori.music.data

import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class IndexRefreshTest {
    private data class Opening(val profile: String)

    @Test(timeout = 10_000) fun lateCheckDoesNotScanAnotherProfile() = switchWhileChecking(reopen = false)

    @Test(timeout = 10_000) fun lateCheckDoesNotScanTheSameProfileReopened() = switchWhileChecking(reopen = true)

    private fun switchWhileChecking(reopen: Boolean) = runBlocking {
        val original = Opening("home")
        val active = AtomicReference(original)
        val checking = CompletableDeferred<Opening>()
        val answer = CompletableDeferred<Boolean>()
        val scans = mutableListOf<Opening>()
        val pending = launch {
            refreshIndex(active::get, active::get, due = { owner ->
                checking.complete(owner)
                answer.await()
            }) { scans += it }
        }
        assertSame(original, checking.await())
        active.set(Opening("away"))
        if (reopen) active.set(Opening("home"))
        refreshIndex(active::get, active::get, due = { false }) { scans += it }
        answer.complete(true)
        pending.join()
        assertEquals("the current library was not due", emptyList<Opening>(), scans)

        refreshIndex(active::get, active::get, due = { true }) { scans += it }
        assertSame(active.get(), scans.single())
    }
}
