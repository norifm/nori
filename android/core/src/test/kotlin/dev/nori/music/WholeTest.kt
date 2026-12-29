package dev.nori.music

import java.io.File
import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class WholeTest {
    @get:Rule val folder: TemporaryFolder = TemporaryFolder.builder().assureDeletion().build()
    private val dir get() = folder.root

    @Test
    fun aWriteReplacesTheFile() {
        val file = File(dir, "covers/1.jpg")
        file.writeWhole { it.write(byteArrayOf(1, 2)) }
        file.writeWhole { it.write(byteArrayOf(3)) }
        assertArrayEquals(byteArrayOf(3), file.readBytes())
        assertEquals(listOf("1.jpg"), file.parentFile!!.list()!!.toList())
    }

    @Test
    fun aFailedWriteLeavesTheFileThatWasThere() {
        val file = File(dir, "2.jpg")
        file.writeBytes(byteArrayOf(9, 9))
        val full = IOException("No space left on device")
        val thrown = assertThrows(IOException::class.java) {
            file.writeWhole {
                it.write(byteArrayOf(1))
                throw full
            }
        }
        assertSame(full, thrown)
        assertArrayEquals(byteArrayOf(9, 9), file.readBytes())
        assertEquals(listOf("2.jpg"), dir.list()!!.toList())
    }
}
