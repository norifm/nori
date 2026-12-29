package dev.nori.music.playback

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class QueuePreparationsTest {
    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private val making = QueuePreparations(scope)
    private val installed = mutableListOf<String>()

    @After fun close() = scope.cancel()

    private fun prepare(songs: CompletableDeferred<String?>, pick: Boolean = false) {
        making.make(pick, { songs.await() }) { name, accept -> if (accept()) installed += name }
    }

    @Test fun `a new play drops both the unfinished play and its waiting append`() {
        val album = CompletableDeferred<String?>()
        prepare(album, pick = true)
        prepare(CompletableDeferred("append"))
        making.drop()
        assertFalse(making.busy)
        prepare(CompletableDeferred("new play"))
        album.complete("old play")
        assertEquals(listOf("new play"), installed)
    }

    @Test fun `a jump drops a pending play with its append but keeps additions to the playing queue`() {
        val album = CompletableDeferred<String?>()
        prepare(album, pick = true)
        prepare(CompletableDeferred("old append"))
        making.jump()
        album.complete("old play")
        assertTrue(installed.isEmpty())

        prepare(CompletableDeferred("play"), pick = true)
        val append = CompletableDeferred<String?>()
        prepare(append)
        making.jump()
        append.complete("append")
        assertEquals(listOf("play", "append"), installed)
    }

    @Test fun `a clear also invalidates a prepared list still waiting for the controller`() {
        lateinit var connected: () -> Unit
        making.make(true, { "play" }) { name, accept ->
            connected = { if (accept()) installed += name }
        }
        assertFalse(making.busy)
        making.drop()
        connected()
        assertTrue(installed.isEmpty())
    }

    @Test fun `appends finishing out of order still wait for the play even across a rejected append`() {
        val album = CompletableDeferred<String?>()
        val first = CompletableDeferred<String?>()
        prepare(album, pick = true)
        prepare(first)
        prepare(CompletableDeferred(value = null))
        prepare(CompletableDeferred("second"))
        first.complete("first")
        assertTrue(making.busy)
        assertTrue(installed.isEmpty())
        album.complete("play")
        assertEquals(listOf("play", "first", "second"), installed)
        assertFalse(making.busy)
    }
}
