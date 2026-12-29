package dev.nori.music

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class OpeningsTest {
    private class Core(val name: String) {
        override fun toString() = name
    }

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
        val active = MutableStateFlow("yt" to "youtube-music")
        val installed = setOf("youtube-music")
        for (installedFirst in listOf(true, false)) {
            val missing = MutableStateFlow<String?>(null)
            val running = MutableStateFlow(emptySet<String>())
            val seen = mutableListOf<String>()
            // Keep the collector on this thread so each update is observed before the next.
            val watching = launch(Dispatchers.Unconfined) {
                readyProfiles(active, missing, running).collect { seen += it }
            }
            if (installedFirst) {
                running.value = installed
                missing.value = "other"
                assertEquals("another profile failed", emptyList<String>(), seen)
                missing.value = "yt"
            } else {
                missing.value = "yt"
                running.value = setOf("other-provider")
                assertEquals("only another provider is ready", emptyList<String>(), seen)
                running.value = installed
            }
            assertEquals(listOf("yt"), seen)
            running.value = installed + "other-provider"
            assertEquals("no second retry for the same failure", listOf("yt"), seen)
            missing.value = null
            missing.value = "yt"
            assertEquals("a new failure gets its own retry", listOf("yt", "yt"), seen)
            watching.cancel()
        }

        // Already installed by the time the screen opens.
        val seen = mutableListOf<String>()
        val watching = launch(Dispatchers.Unconfined) {
            readyProfiles(active, MutableStateFlow("yt"), MutableStateFlow(installed)).collect { seen += it }
        }
        assertEquals(listOf("yt"), seen)
        watching.cancel()
    }

    @Test fun eachOpeningOfTheProfileInUseComesOnce() = runBlocking {
        val active = MutableStateFlow("group")
        // A shared flow delivers duplicate notifications to openings itself.
        val opened = MutableSharedFlow<Pair<String, Core>?>(replay = 1)
        opened.emit(null)
        var asked = 0
        val seen = mutableListOf<Pair<String, Core>>()
        val watching = launch(Dispatchers.Unconfined) {
            openings(active, opened) { asked++ }.collect { seen += it }
        }
        assertEquals(1, asked)
        assertEquals("nothing while it is not open", emptyList<Pair<String, Core>>(), seen)
        opened.emit("other" to Core("other"))
        assertEquals(2, asked)
        assertEquals("another profile opened", emptyList<Pair<String, Core>>(), seen)

        val first = "group" to Core("first")
        opened.emit(first)
        opened.emit(first)
        assertEquals(listOf(first), seen)
        // A member added: the group opens again under its key, with a new core.
        val again = "group" to Core("again")
        opened.emit(again)
        assertEquals(listOf(first, again), seen)
        watching.cancel()
    }
}
