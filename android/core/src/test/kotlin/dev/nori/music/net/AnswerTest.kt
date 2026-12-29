package dev.nori.music.net

import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody
import okio.Buffer
import okio.BufferedSource
import okio.Source
import okio.Timeout
import okio.buffer
import org.junit.Assert.assertArrayEquals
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
        var closed = false
        private val packet = ByteArray(8192) { it.toByte() }
        private val bytes = object : Source {
            override fun read(sink: Buffer, byteCount: Long): Long {
                val n = minOf(byteCount, length - read, packet.size.toLong())
                if (n == 0L) return -1
                sink.write(packet, 0, n.toInt())
                read += n
                return n
            }
            override fun timeout() = Timeout.NONE
            override fun close() { closed = true }
        }.buffer()
        override fun contentType() = null
        override fun contentLength() = if (said) length else -1
        override fun source(): BufferedSource = bytes
    }

    @Test fun streamErrorsKeepTheirStatusAndRangeWithoutReadingTheBody() {
        fun range(bytes: String) = Request.Builder().url("https://music.example/stream").header("Range", "bytes=$bytes").build()
        val error = Song(300L shl 20, said = false)
        val audio = Song(3, said = true)
        val client = OkHttpClient.Builder().addInterceptor(Stalls(1_000)).addInterceptor { chain ->
            val response = Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1)
            if (chain.request().header("Range") == "bytes=4-") {
                response.code(416).message("Range Not Satisfiable").header("Content-Range", "bytes */3").body(error).build()
            } else {
                response.code(206).message("Partial Content").header("Content-Range", "bytes 0-2/3").body(audio).build()
            }
        }.build()
        client.newCall(range("4-")).execute().use {
            assertEquals(416, it.code)
            assertEquals("bytes */3", it.header("Content-Range"))
            assertEquals(-1, it.body.byteStream().read())
            assertTrue(error.closed)
            assertEquals(0L, error.read)
        }
        client.newCall(range("0-2")).execute().use {
            assertEquals(206, it.code)
            assertEquals(0L, audio.read)
            assertArrayEquals(byteArrayOf(0, 1, 2), it.body.bytes())
        }
        assertTrue(audio.closed)
    }

    @Test fun aPartOfAWholeSongIsReadNoFurther() {
        for (said in listOf(true, false)) {
            val song = Song(300L shl 20, said)
            val part = song.answer(1000)
            assertEquals(1000, part.size)
            assertArrayEquals(byteArrayOf(0, 1, 2, 3), part.copyOf(4))
            assertTrue("${song.read}", song.read < 64 * 1024)
            assertArrayEquals("one shorter than asked comes whole", byteArrayOf(0, 1, 2), Song(3, said).answer(1000))
        }
    }

    @Test fun anAnswerTooLongForMemoryFailsUnread() {
        for (said in listOf(true, false)) {
            val song = Song(300L shl 20, said)
            assertThrows(AnswerTooLongException::class.java) { song.answer(null) }
            if (said) assertEquals("reject a known oversized length before reading", 0L, song.read)
            else assertTrue("read ${song.read} bytes", song.read in ((64L shl 20) + 1)..((64L shl 20) + 8192))
        }
        assertEquals(5 shl 20, Song(5L shl 20, false).answer(null).size)
    }
}
