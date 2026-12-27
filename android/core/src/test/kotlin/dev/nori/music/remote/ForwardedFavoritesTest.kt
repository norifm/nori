package dev.nori.music.remote

import org.junit.Assert.assertEquals
import org.junit.Test

class ForwardedFavoritesTest {
    private val heard = mutableListOf<Boolean>()
    private var ready = false
    private val starts = ArrayDeque<() -> Unit>()
    private val favorites = ForwardedFavorites({ ready }) { starts += it }

    @Test fun `service registration cannot let a newer press pass one waiting for the controller`() {
        favorites.deliver { heard += true }
        ready = true
        favorites.deliver { heard += false }
        assertEquals(emptyList<Boolean>(), heard)
        starts.removeFirst()()
        assertEquals(listOf(true, false), heard)
        favorites.deliver { heard += true }
        assertEquals(listOf(true, false, true), heard)
        assertEquals(0, starts.size)
    }

    @Test fun `a failed start drops its presses before the next connection`() {
        favorites.deliver { heard += true }
        starts.removeFirst()()
        favorites.deliver { heard += false }
        ready = true
        starts.removeFirst()()
        assertEquals(listOf(false), heard)
    }
}
