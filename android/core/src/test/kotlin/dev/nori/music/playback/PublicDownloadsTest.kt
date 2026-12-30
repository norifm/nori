package dev.nori.music.playback

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class PublicDownloadsTest {
    @Test fun folderLabelsKeepTheCardNameAndShowEachFolder() {
        assertEquals("Music › Nori", publicFolderLabel("Music/Nori", null))
        assertEquals("SD card › Music › Nori", publicFolderLabel("Music/Nori", "SD card"))
        assertEquals("Download › My songs › Live", publicFolderLabel("Download/My songs/Live", null))
    }

    @Test fun onlyLocalMusicAndDownloadSubtreesHaveMediaStoreDestinations() {
        assertEquals("Music", publicFolder("primary:Music"))
        assertEquals("Download/My songs", publicFolder("1234-ABCD:Download/My songs"))
        for (id in listOf("primary:", ":Music", "primary:Music2", "primary:Downloads", "primary:Documents/Music",
            "primary:Music/../Pictures", "primary:Music//Album", "primary:Music/.", "primary:Download/..\\Music")) {
            assertNull(id, publicFolder(id))
        }
    }

    @Test fun resumeRejectsAnUnrelatedOrTruncatedRangeBeforeAppending() {
        checkDownloadRange(20, 10, "bytes 20-29/30")
        assertEquals(10L, checkDownloadRange(20, -1, "bytes 20-29/*"))
        val remaining = checkDownloadRange(20, -1, "bytes 20-99/100")
        val expected = downloadLength(20, remaining, -1)
        assertEquals(100L, expected)
        assertThrows(EOFException::class.java) {
            writeDownload(ByteArrayOutputStream(), ByteArray(10), 10, 20, expected, { -1 }) {}
        }
        for (range in listOf(null, "bytes 10-19/30", "bytes 20-28/30", "bytes 20-29/40", "bytes */30")) {
            assertThrows(InvalidDownloadRange::class.java) { checkDownloadRange(20, 10, range) }
        }
    }

    @Test fun aResumeKeepsTheOriginalSizeEvenIfTheServerStopsSendingLengths() {
        assertEquals(42L, downloadLength(21, -1, 42))
        assertEquals(42L, downloadLength(21, 21, -1))
        assertEquals(42L, downloadLength(42, 0, 42))
        assertThrows(IOException::class.java) { downloadLength(21, 20, 42) }
        assertThrows(IOException::class.java) { downloadLength(0, 0, -1) }
    }

    @Test fun aShortReadLeavesThePrefixForResumeAndNeverWritesItTwice() {
        val song = ByteArray(10003) { it.toByte() }
        val buffer = song.copyOf(4096)
        val output = ByteArrayOutputStream()
        val first = ByteArrayInputStream(song, 4096, 201)
        assertThrows(EOFException::class.java) {
            writeDownload(output, buffer, 4096, 0, song.size.toLong(), first::read) {}
        }
        assertEquals(4297, output.size())
        val rest = ByteArrayInputStream(song, output.size(), song.size - output.size())
        val size = writeDownload(output, buffer, 0, output.size().toLong(), song.size.toLong(), rest::read) {}
        assertEquals(song.size.toLong(), size)
        assertArrayEquals(song, output.toByteArray())
    }

    @Test fun cancellationLeavesOnlyWrittenBytesAndUnknownLengthStillNeedsAudio() {
        val output = ByteArrayOutputStream()
        val buffer = byteArrayOf(1, 2, 3)
        assertThrows(InterruptedException::class.java) {
            writeDownload(output, buffer, 2, 0, -1, { throw InterruptedException() }) {}
        }
        assertArrayEquals(byteArrayOf(1, 2), output.toByteArray())
        assertThrows(EOFException::class.java) { writeDownload(output, buffer, 0, 0, -1, { -1 }) {} }
        assertEquals(2L, writeDownload(output, buffer, 0, 2, -1, { -1 }) {})
    }
}
