package dev.nori.music.playback

import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.cache.Cache
import androidx.media3.datasource.cache.CacheSpan
import androidx.media3.datasource.cache.ContentMetadata
import androidx.media3.datasource.cache.ContentMetadataMutations
import androidx.media3.datasource.cache.DefaultContentMetadata
import java.io.File
import java.io.IOException
import java.lang.reflect.Proxy
import java.util.TreeSet
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

@UnstableApi
class DownloadFilesTest {
    @get:Rule val folder: TemporaryFolder = TemporaryFolder.builder().assureDeletion().build()

    @Test fun anIndexedSpanStillNeedsItsBytesOnDisk() {
        val file = folder.newFile("1.exo")
        val span = CacheSpan("dl:1", 0, 3, C.TIME_UNSET, file)
        assertThrows(IOException::class.java) { span.syncDownloadFile() }
        file.writeBytes(byteArrayOf(1, 2))
        assertThrows(IOException::class.java) { span.syncDownloadFile() }
        file.appendBytes(byteArrayOf(3))
        assertEquals(file, span.syncDownloadFile())
    }

    @Test fun anEmptyResumeCannotTurnTheCachedPrefixIntoTheWholeSong() {
        val response = DownloadResponse()
        val unknown = C.LENGTH_UNSET.toLong()
        val end = C.RESULT_END_OF_INPUT
        // A bounded open reports the requested length even if the body is empty.
        response.opened(21, 21, 206, 21)
        assertThrows(IOException::class.java) { response.read(end) }
        assertThrows(IOException::class.java) { response.opened(21, unknown, 206, 0) }
        response.opened(21, unknown, 206, unknown)
        assertThrows(IOException::class.java) { response.read(end) }

        response.opened(21, unknown, 206, unknown)
        response.read(21)
        response.read(end)
        response.opened(42, unknown, 206, unknown)
        assertThrows(IOException::class.java) { response.read(end) }
        response.opened(42, unknown, 416, 0)
        response.opened(42, unknown, 200, unknown)
        response.read(end)
    }

    @Test fun anEmptyDownloadFailsAndLetsTheRetryFetchBytes() {
        val key = "dl:42"
        val spans = TreeSet<CacheSpan>()
        var metadata = DefaultContentMetadata.EMPTY
        val cache = Proxy.newProxyInstance(Cache::class.java.classLoader, arrayOf(Cache::class.java)) { _, method, args ->
            assertEquals(key, checkNotNull(args)[0])
            when (method.name) {
                "getCachedSpans" -> spans
                "getContentMetadata" -> metadata
                "applyContentMetadataMutations" -> {
                    metadata = metadata.copyWithMutationsApplied(args[1] as ContentMetadataMutations)
                    null
                }
                else -> error(method.name)
            }
        } as Cache
        fun length(bytes: Long) = cache.applyContentMetadataMutations(key, ContentMetadataMutations().also {
            ContentMetadataMutations.setContentLength(it, bytes)
        })

        length(0)
        assertThrows(IOException::class.java) { cache.downloadSpans(key) }
        assertEquals(C.LENGTH_UNSET.toLong(), ContentMetadata.getContentLength(metadata))

        length(42)
        assertThrows(IOException::class.java) { cache.downloadSpans(key) }
        assertEquals(42L, ContentMetadata.getContentLength(metadata))
        val file = CacheSpan(key, 0, 42, C.TIME_UNSET, File("42.exo"))
        spans.add(file)
        assertEquals(setOf(file), cache.downloadSpans(key))
    }
}
