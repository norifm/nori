package dev.nori.music.remote

import dev.nori.music.ffi.plugins.Cast
import dev.nori.music.ffi.plugins.CastKind
import dev.nori.music.ffi.plugins.CastLook
import dev.nori.music.ffi.plugins.CastTarget
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Test

class FollowCastTest {
    @Test fun followsOnlyChangesTheRemoteNeedsUntilItStops() = runBlocking {
        val speaker = CastTarget("p", "one", "Kitchen", CastLook.SPEAKER)
        val targets = MutableStateFlow(listOf(speaker))
        val playing = Cast("p", CastKind.TARGET, "Kitchen", CastLook.SPEAKER, true, 0uL, 70u, false)
        val cast = MutableStateFlow<Cast?>(playing)
        val outputs = mutableListOf<List<CastTarget>>()
        val levels = mutableListOf<UByte?>()
        val watch = followCast(targets, cast, { outputs.add(it) }, MutableStateFlow(0L), { levels.add(it) })
        assertEquals(listOf(listOf(speaker)), outputs)
        assertEquals(listOf(70u.toUByte()), levels)

        cast.value = playing.copy(positionMs = 1000uL)
        yield()
        targets.value = emptyList()
        yield()
        cast.value = playing.copy(volume = 0u)
        yield()
        cast.value = null
        yield()
        assertEquals(listOf(listOf(speaker), emptyList()), outputs)
        assertEquals(listOf(70u.toUByte(), 0u.toUByte(), null), levels)

        watch.cancelAndJoin()
        assertEquals(0, targets.subscriptionCount.value)
        assertEquals(0, cast.subscriptionCount.value)
    }

    @Test fun anOutputChangeCannotPublishATransientCastVolume() = runBlocking {
        val playing = Cast("p", CastKind.TARGET, "Kitchen", CastLook.SPEAKER, true, 0uL, 70u, false)
        val cast = MutableStateFlow<Cast?>(playing)
        val changes = MutableStateFlow(0L)
        val levels = mutableListOf<UByte>()
        var local: UByte = 30u
        val watch = followCast(MutableStateFlow(emptyList()), cast, {}, changes) {
            levels.add(it ?: local)
        }

        // The output callback runs first. The plugin restores the level before its collector runs.
        changes.value++
        launch { cast.value = playing }
        cast.value = playing.copy(volume = 20u)
        yield()
        assertEquals(listOf(70u.toUByte()), levels)

        cast.value = null
        yield()
        local = 40u
        changes.value++
        yield()
        assertEquals(listOf<UByte>(70u, 30u, 40u), levels)
        watch.cancelAndJoin()
        assertEquals(0, changes.subscriptionCount.value)
    }
}
