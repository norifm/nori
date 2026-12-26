package dev.nori.music

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OpeningsTest {
    private class Core(val name: String) {
        override fun toString() = name
    }

    /** Long enough for anything that must happen on a machine under load: hitting it is a failure, never a pass. */
    private val stuck = 60_000L

    @Test fun anAccountEditKeepsItsOwnClientAndFollowsTheReopenedMember() {
        val active = Core("group")
        val old = Core("previous")
        val member = Core("reopened")
        val opening = "yt" to null
        assertNull(viewedAccount("g", active, emptyMap(), opening))
        val separate = "yt" to old
        assertEquals(separate, viewedAccount("g", active, emptyMap(), separate))
        assertEquals("yt" to member, viewedAccount("g", active, mapOf("yt" to member), separate))
        assertEquals("g" to active, viewedAccount("g", active, mapOf("yt" to member), null))
    }

    @Test fun aPairedProfileOpensWhenBothTheFailureAndTheProviderAreKnown() = runBlocking {
        for (installedFirst in listOf(true, false)) {
            val active = MutableStateFlow("yt" to "youtube-music")
            // Rendezvous so the first state really reaches the collector before the second.
            val missing = Channel<String?>()
            val running = Channel<Set<String>>()
            val ready = readyProfiles(active, missing.receiveAsFlow(), running.receiveAsFlow())
            val seen = Channel<String>(Channel.UNLIMITED)
            val watching = launch { ready.collect { seen.send(it) } }
            val installed = setOf("youtube-music")
            withTimeout(stuck) {
                if (installedFirst) {
                    running.send(installed)
                    missing.send("other")
                    missing.send("yt")
                } else {
                    missing.send("yt")
                    running.send(emptySet())
                    running.send(installed)
                }
                assertEquals("yt", seen.receive())
            }
            watching.cancel()
            // Already installed by the time the screen opens.
            assertEquals("yt", withTimeout(stuck) { readyProfiles(active, MutableStateFlow("yt"), MutableStateFlow(installed)).first() })
        }
    }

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
