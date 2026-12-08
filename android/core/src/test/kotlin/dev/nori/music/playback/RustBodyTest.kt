package dev.nori.music.playback

import android.net.Uri
import androidx.media3.common.C
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSpec
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class RustBodyTest {
    @Test fun availableBytesReachTheDecoderBeforeTheNextPacket() {
        for ((first, second) in listOf(
            byteArrayOf(1, 2, 3) to byteArrayOf(4, 5, 6, 7),
            ByteArray(8192) { it.toByte() } to byteArrayOf(9),
        )) {
            val source = Packets(first, second)
            val body = RustBody(source, (first.size + second.size).toLong()) {}
            for (packet in listOf(first, second)) {
                val read = body.read(body.buffer.size)
                assertEquals(packet.size, read)
                assertArrayEquals(packet, body.buffer.copyOf(read))
                source.nextReady = true
            }
            assertEquals(-1, body.read(body.buffer.size))
        }
    }

    /** A network that brings [packets] one read each, the next only once it is [nextReady]. */
    private class Packets(private vararg val packets: ByteArray) : BaseDataSource(false) {
        var nextReady = false
        private var reads = 0

        override fun open(dataSpec: DataSpec) = packets.sumOf { it.size }.toLong()
        override fun getUri(): Uri? = null
        override fun close() {}
        override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
            if (reads > 0 && !nextReady) throw AssertionError("the next network packet has not arrived")
            val packet = packets.getOrNull(reads++) ?: return C.RESULT_END_OF_INPUT
            require(length >= packet.size)
            packet.copyInto(buffer, offset)
            return packet.size
        }
    }
}
