package dev.nori.music.playback

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TurnsTest {
    private val messages = ArrayDeque<() -> Unit>()
    private val log = ArrayList<String>()
    private val turns = Turns { messages += it }

    /** A controller's command: it reaches the service with the next message, as media3 sends it. */
    private fun ask(name: String) = turns.ask { log += "$name asked"; messages += { log += name } }
    private fun edit(name: String) = turns.edit {
        if (turns.commanded) { log += "$name by controller"; messages += { log += name } }
        else { log += name; messages += { log += "$name known" }; turns.edited() }
    }
    /** One too long for the controller. */
    private fun long(name: String): Unit = turns.past({ log += "$name by controller"; messages += { log += name } }) { edit(name) }
    private fun run() { while (messages.isNotEmpty()) messages.removeFirst()() }

    @Test fun `an edit alone lands at once, and so do fast repeats`() {
        edit("a"); edit("b"); edit("c")
        assertEquals(listOf("a", "b", "c"), log)
        run()
        assertFalse(turns.behind)
    }

    @Test fun `an edit does not overtake the play before it`() {
        ask("play"); edit("add")
        assertEquals("the queue the play sets would replace it", listOf("play asked", "add by controller"), log)
        run()
        assertEquals(listOf("play", "add"), log.takeLast(2))
        edit("next")
        assertEquals("the way is free again", "next", log.last())
    }

    @Test fun `what is asked after an edit finds it known, in the order asked`() {
        edit("add"); ask("skip"); edit("remove"); ask("pause")
        assertEquals(listOf("add"), log)
        run()
        assertEquals(listOf("add", "add known", "skip asked", "remove by controller", "pause asked", "skip", "remove", "pause"), log)
        assertFalse(turns.behind || turns.commanded)
    }

    @Test fun `a long list waits for the play before it, and what comes after waits for the list`() {
        ask("play"); long("album"); ask("skip"); edit("remove")
        assertEquals("the queue the play sets would replace it", listOf("play asked"), log)
        run()
        assertEquals(listOf("play asked", "play", "album", "album known", "skip asked", "remove by controller", "skip", "remove"), log)
        assertFalse(turns.behind || turns.commanded)
        long("next")
        assertEquals("nothing to wait for", "next", log.last())
    }

    @Test fun `two long lists behind a play land in their order`() {
        ask("play"); long("a"); turns.edit { long("b") }
        run()
        assertEquals(listOf("play asked", "play", "a", "a known", "b", "b known"), log)
        assertFalse(turns.behind || turns.commanded)
    }

    @Test fun `a long list still waiting goes through the controller before that goes`() {
        ask("clear"); long("album"); ask("skip")
        turns.finish()
        assertEquals(listOf("clear asked", "album by controller", "skip asked"), log)
        run()
        assertEquals(listOf("clear", "album", "skip"), log.takeLast(3))
        assertFalse(turns.behind || turns.commanded)
    }

    @Test fun `what waits is asked before the controller goes`() {
        edit("add"); ask("skip"); edit("remove")
        turns.finish()
        assertEquals(listOf("add", "skip asked", "remove by controller"), log)
        assertTrue(turns.commanded)
        run()
        assertEquals("nothing is asked twice", 1, log.count { it == "skip" })
        assertFalse(turns.behind || turns.commanded)
    }
}
