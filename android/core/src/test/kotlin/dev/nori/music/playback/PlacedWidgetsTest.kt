package dev.nori.music.playback

import org.junit.Assert.assertEquals
import org.junit.Test

class PlacedWidgetsTest {
    @Test fun announcementsFollowOnlyTheProvidersStillPlaced() {
        var reads = 0
        val widgets = PlacedWidgets { reads++; emptySet() }
        val announcements = mutableListOf<Set<String>>()
        widgets.onPlaced = { announcements.add(widgets.providers) }

        assertEquals(emptySet<String>(), widgets.providers)
        widgets.enabled("player")
        widgets.enabled("lyrics")
        widgets.disabled("player")
        assertEquals(setOf("lyrics"), widgets.providers)
        widgets.disabled("lyrics")
        assertEquals(emptySet<String>(), widgets.providers)
        widgets.enabled("player")
        assertEquals(listOf(setOf("player"), setOf("player", "lyrics"), setOf("player")), announcements)
        assertEquals(1, reads)
    }

    @Test fun placementAfterProcessRestartKeepsAlreadyPlacedProviders() {
        val widgets = PlacedWidgets { setOf("player", "cover") }
        widgets.enabled("cover")
        assertEquals(setOf("player", "cover"), widgets.providers)
        widgets.disabled("cover")
        assertEquals(setOf("player"), widgets.providers)
    }
}
