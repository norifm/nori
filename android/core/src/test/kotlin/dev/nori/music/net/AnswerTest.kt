package dev.nori.music.net

import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody
import okio.Buffer
import okio.BufferedSource
import okio.Source
import okio.Timeout
import okio.buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** How much of an answer is read into memory: a 300 MB song sent for a small part ended the app (#484). */
class AnswerTest {
    @Test fun credentialsStayOnTheOriginalSchemeHostAndPort() {
        val request = Request.Builder().url("https://music.example/login").build()
        for (code in listOf(307, 308)) {
            fun target(location: String) = Response.Builder().request(request).protocol(Protocol.HTTP_1_1)
                .code(code).message("Redirect").header("Location", location).build().withinOrigin().header("Location")
            for (here in listOf("/next", "https://music.example:443/next")) assertEquals(here, target(here))
            for (away in listOf("//other.example/", "http://music.example/", "https://music.example:8443/")) assertEquals(null, target(away))
        }
    }

    /** A body of [length] bytes that counts how many were read; its length unsaid when not [said]. */
    private class Song(val length: Long, val said: Boolean) : ResponseBody() {
        var read = 0L
        private val bytes = object : Source {
            override fun read(sink: Buffer, byteCount: Long): Long {
                val n = minOf(byteCount, length - read, 8192L)
                if (n == 0L) return -1
                sink.write(ByteArray(n.toInt()))
                read += n
                return n
            }
            override fun timeout() = Timeout.NONE
            override fun close() {}
        }.buffer()
        override fun contentType() = null
        override fun contentLength() = if (said) length else -1
        override fun source(): BufferedSource = bytes
    }

    @Test fun aPartOfAWholeSongIsReadNoFurther() {
        for (said in listOf(true, false)) {
            val song = Song(300L shl 20, said)
            assertEquals(1000, song.answer(1000).size)
            assertTrue("${song.read}", song.read < 64 * 1024)
        }
        assertEquals("one shorter than asked comes whole", 10, Song(10, true).answer(1000).size)
    }

    @Test fun anAnswerTooLongForMemoryFailsUnread() {
        for (said in listOf(true, false)) {
            val song = Song(300L shl 20, said)
            assertThrows(AnswerTooLongException::class.java) { song.answer(null) }
            assertTrue("${song.read}", song.read < 100L shl 20)
        }
        assertEquals(5 shl 20, Song(5L shl 20, false).answer(null).size)
    }
}
