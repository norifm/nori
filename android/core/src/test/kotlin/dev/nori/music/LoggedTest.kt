package dev.nori.music

import kotlinx.coroutines.CancellationException
import org.junit.Assert.assertThrows
import org.junit.Test

class LoggedTest {
    @Test
    fun cancellationGoesOnThrough() {
        assertThrows(CancellationException::class.java) { logged("a call") { throw CancellationException("left") } }
    }
}
