package dev.nori.music.remote

import dev.nori.music.ffi.plugins.Cast
import dev.nori.music.ffi.plugins.CastKind
import dev.nori.music.ffi.plugins.CastLook
import dev.nori.music.ffi.plugins.CastTarget
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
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
        val watch = followCast(targets, cast, { outputs.add(it) }, { levels.add(cast.value?.volume) })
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
}
