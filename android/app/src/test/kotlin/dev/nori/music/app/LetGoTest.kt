package dev.nori.music.app

import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelStore
import dev.nori.music.app.vm.SharedLinks
import dev.nori.music.ffi.ShareKind
import dev.nori.music.ffi.SharedAt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingCommand
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.produceIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** When the hidden screen is let go of, and what waits for the one made in its place. */
class LetGoTest {
    private val hidden = Hidden(serviceHolds = true, leaving = false, covered = false, inPicture = false, otherDisplay = false, held = false)

    @After fun nothingKept() = KeptUi.drop()

    @Test fun `a hidden screen goes while the service keeps the process`() {
        assertTrue(letsGo(hidden))
        assertFalse(letsGo(hidden.copy(serviceHolds = false)))
    }

    @Test fun `a screen in use somehow stays`() {
        assertFalse("finishing or changing configuration", letsGo(hidden.copy(leaving = true)))
        assertFalse("under a picker or a permission question", letsGo(hidden.copy(covered = true)))
        assertFalse("picture in picture", letsGo(hidden.copy(inPicture = true)))
        assertFalse("another display", letsGo(hidden.copy(otherDisplay = true)))
        assertFalse("sign-in or payment", letsGo(hidden.copy(held = true)))
    }

    private class Ended : ViewModel() {
        var ended = false
        override fun onCleared() { ended = true }
    }

    private fun storeOf(vm: ViewModel) = ViewModelStore().also { it.put("vm", vm) }

    @Test fun `a stopped page gives up its rows only when the activity is released`() = runBlocking {
        withTimeout(5_000) {
            val readers = MutableStateFlow(1)
            val commands = KeptUi.pages(SharingStarted.WhileSubscribed()).command(readers).distinctUntilChanged().produceIn(this)
            assertEquals(SharingCommand.START, commands.receive())
            readers.value = 0
            assertEquals(SharingCommand.STOP, commands.receive())
            KeptUi.keep("a", ViewModelStore())
            assertEquals(SharingCommand.STOP_AND_RESET_REPLAY_CACHE, commands.receive())
            KeptUi.take("a")
            assertEquals(SharingCommand.STOP, commands.receive())
            readers.value = 1
            assertEquals(SharingCommand.START, commands.receive())
            // A reader still active during destruction keeps its value until it stops.
            KeptUi.keep("b", ViewModelStore())
            readers.value = 0
            assertEquals(SharingCommand.STOP_AND_RESET_REPLAY_CACHE, commands.receive())
            commands.cancel()
        }
    }

    @Test fun `the view models go to the screen made in its place, once`() {
        val vm = Ended()
        val store = storeOf(vm)
        KeptUi.keep("a", store)
        assertNull(KeptUi.take(null))
        assertNull(KeptUi.take("b"))
        assertSame(store, KeptUi.take("a"))
        assertNull(KeptUi.take("a"))
        KeptUi.drop()
        assertFalse(vm.ended)
    }

    @Test fun `a share resolved while the screen is gone opens once on return`() = runBlocking {
        val links = SharedLinks()
        val answer = CompletableDeferred<SharedAt>()
        val lookup = launch(start = CoroutineStart.UNDISPATCHED) { links.resolve { answer.await() } }
        KeptUi.keep("a", storeOf(links))
        val album = SharedAt.Here(null, ShareKind.ALBUM, "album", "Name")
        answer.complete(album)
        lookup.join()

        val restored = KeptUi.take("a")!!.get("vm") as SharedLinks
        val shown = mutableListOf<SharedAt>()
        repeat(2) {
            launch(start = CoroutineStart.UNDISPATCHED) { restored.deliver { shown.add(it) } }.cancelAndJoin()
        }
        assertEquals(listOf(album), shown)
    }

    @Test fun `downloads and search supersede a pending or unfinished share on return`() = runBlocking {
        for (destination in listOf(LaunchRoute.Downloads, LaunchRoute.Search)) {
            for (ready in listOf(true, false)) {
                val links = SharedLinks()
                val route = mutableStateOf<LaunchRoute?>(null)
                val album = SharedAt.Here(null, ShareKind.ALBUM, "album", "Name")
                val answer = CompletableDeferred<SharedAt>()
                if (ready) answer.complete(album)
                val lookup = launch(start = CoroutineStart.UNDISPATCHED) { links.resolve { answer.await() } }
                route.request(destination, links)
                if (!ready) answer.complete(album)
                lookup.join()

                val shown = mutableListOf<SharedAt>()
                launch(start = CoroutineStart.UNDISPATCHED) { links.deliver { shown.add(it) } }.cancelAndJoin()
                assertSame(destination, route.value)
                assertTrue("share delivered over $destination (ready=$ready)", shown.isEmpty())
            }
        }
    }

    @Test fun `a slower first link cannot open over a newer link`() = runBlocking {
        val links = SharedLinks()
        val first = CompletableDeferred<SharedAt>()
        val lookup = launch(start = CoroutineStart.UNDISPATCHED) { links.resolve { first.await() } }
        val newer = SharedAt.Here("source", ShareKind.PLAYLIST, "playlist", "Name")
        links.resolve { newer }
        first.complete(SharedAt.Elsewhere("Old", "https://example.com"))
        lookup.join()
        val shown = mutableListOf<SharedAt>()
        launch(start = CoroutineStart.UNDISPATCHED) { links.deliver { shown.add(it) } }.cancelAndJoin()
        assertEquals(listOf(newer), shown)
    }

    @Test fun `they end when nobody comes back for them`() {
        val swiped = Ended()
        KeptUi.keep("a", storeOf(swiped))
        KeptUi.drop()
        assertTrue(swiped.ended)

        val older = Ended()
        val newer = Ended()
        KeptUi.keep("a", storeOf(older))
        KeptUi.keep("b", storeOf(newer))
        assertEquals(true to false, older.ended to newer.ended)
    }
}
