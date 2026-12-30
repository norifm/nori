package dev.nori.music.playback

import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.cache.Cache
import androidx.media3.datasource.cache.CacheDataSink
import java.io.File
import java.util.concurrent.ConcurrentHashMap

/**
 * [cache], knowing which file each song's bytes are being written to: the core measures a song as it comes from there
 * (nori-engine's `arriving::Written`) and keeps none of its bytes in memory. media3 writes a file under the name it stays at.
 */
@UnstableApi
internal class WrittenFiles(cache: Cache) : Cache by cache {
    /** A [file] with the song's bytes from [position] on. */
    class Part(val file: File, val position: Long)

    private val cache = cache
    private val parts = ConcurrentHashMap<String, Part>()

    override fun startFile(key: String, position: Long, length: Long): File =
        cache.startFile(key, position, length).also { parts[key] = Part(it, position) }

    /** The file [key]'s bytes went to last, until [closed]. */
    fun of(key: String): Part? = parts[key]

    /** Nobody writes [key] any more. */
    fun closed(key: String) {
        parts.remove(key)
    }

    companion object {
        /** Bytes media3 may hold back from the file. */
        const val LATE = CacheDataSink.DEFAULT_BUFFER_SIZE
    }
}
