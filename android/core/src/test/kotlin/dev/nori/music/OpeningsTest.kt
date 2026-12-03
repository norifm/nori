package dev.nori.music

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class OpeningsTest {
    private class Core(val name: String) {
        override fun toString() = name
    }

    /** Long enough for anything that must happen on a machine under load: hitting it is a failure, never a pass. */
    private val stuck = 60_000L

    @Test fun eachOpeningOfTheProfileInUseComesOnce() = runBlocking {
        val active = MutableStateFlow("group")
        val opened = MutableStateFlow<Pair<String, Core>?>(null)
        val asked = MutableStateFlow(0)
        val seen = Channel<Pair<String, Core>>(Channel.UNLIMITED)
        val watching = launch(Dispatchers.Default) { openings(active, opened) { asked.value++ }.collect { seen.send(it) } }
        withTimeout(stuck) { asked.first { it > 0 } }
        assertTrue("nothing while it is not open", seen.tryReceive().isFailure)

        val other = Core("other")
        opened.value = "other" to other
        val first = Core("first")
        opened.value = "group" to first
        assertEquals("group" to first, withTimeout(stuck) { seen.receive() })
        // A member added: the group opens again under its key, with a new core.
        val again = Core("again")
        opened.value = "group" to again
        assertEquals("group" to again, withTimeout(stuck) { seen.receive() })
        watching.cancel()
    }
}
