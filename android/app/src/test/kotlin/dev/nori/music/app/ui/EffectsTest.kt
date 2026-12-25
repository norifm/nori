package dev.nori.music.app.ui

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EffectsTest {
    /** The window's recomposer hangs off the page's job: a failure reaching it froze every page for good. */
    @Test
    fun aFailureOnAPageLeavesThePageAndItsWindowRunning() {
        val window = Job()
        val page = Job(window)
        val scope = supervised(page + Dispatchers.Unconfined)
        scope.launch { throw IllegalStateException("a panic in the core") }
        assertTrue(window.isActive && page.isActive)
        var after = false
        scope.launch { after = true }
        assertTrue(after)
    }

    @Test
    fun aCoroutineAnEffectLaunchesFailsInTheEffectAlone() {
        val window = Job()
        val effect = kotlinx.coroutines.CoroutineScope(window + Dispatchers.Unconfined).launch(block = guarded { launch { throw IllegalStateException("a panic in the core") } })
        assertTrue(effect.isCompleted && window.isActive)
    }

    @Test
    fun aPageGoneTakesItsScopeWithIt() {
        val page = Job()
        val waiting = supervised(page + Dispatchers.Unconfined).launch { kotlinx.coroutines.awaitCancellation() }
        page.cancel()
        assertFalse(waiting.isActive)
    }
}
