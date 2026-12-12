package dev.nori.music.playback

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class DownloadCardsTest {
    @Test fun aReturningCardReopensBeforePlayback() {
        val events = mutableListOf<String>()
        val cards = DownloadCards({ events += "open"; Any() }, { events += "release" })
        val mounted = mapOf("card" to File("card/downloads"))
        cards.refresh(emptyMap())
        assertNull(cards["card"])
        cards.refresh(mounted)
        val first = cards["card"]
        cards.refresh(mounted)
        assertSame(first, cards["card"])
        cards.refresh(emptyMap())
        assertNull(cards["card"])
        assertEquals(listOf("open"), events)
        cards.refresh(mounted)
        assertNotSame(first, cards["card"])
        assertEquals(listOf("open", "release", "open"), events)
    }
}
