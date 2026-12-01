package dev.nori.music

import kotlinx.coroutines.CancellationException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class LoggedTest {
    @Test
    fun aPanicInTheCoreIsAnAnswerOfNothing() {
        assertNull(logged("a call") { throw uniffi.InternalException("the core panicked") })
        assertNull(logged("a call") { throw java.io.IOException("gone") })
    }

    @Test
    fun anAnswerComesThrough() {
        assertEquals(3, logged("a call") { 3 })
    }

    @Test
    fun cancellationGoesOnThrough() {
        assertThrows(CancellationException::class.java) { logged("a call") { throw CancellationException("left") } }
    }
}
