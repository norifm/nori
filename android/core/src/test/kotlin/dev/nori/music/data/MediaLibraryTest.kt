package dev.nori.music.data

import java.io.FileNotFoundException
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Test

class MediaLibraryTest {
    @Test fun onlyMediaStoresNoPictureIsAnAnswer() {
        assertEquals("a picture", MediaLibrary.pictureOrNone { "a picture" })
        assertEquals(null, MediaLibrary.pictureOrNone<String> { throw FileNotFoundException("No album art found") })
        for (failure in listOf(IOException("decode failed"), IllegalStateException("MediaStore died"), SecurityException("permission taken back"))) {
            val thrown = runCatching { MediaLibrary.pictureOrNone<String> { throw failure } }.exceptionOrNull()
            assertEquals("${failure.message} reaches the core as a failure", failure, thrown)
        }
    }
}
