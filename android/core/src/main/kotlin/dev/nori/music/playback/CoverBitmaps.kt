package dev.nori.music.playback

import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import androidx.media3.common.util.BitmapLoader
import androidx.media3.common.util.UnstableApi
import com.google.common.util.concurrent.ListenableFuture
import dev.nori.music.Nori
import dev.nori.music.SafeHandler
import dev.nori.music.data.CoverLoader
import dev.nori.music.ffi.coverRendition
import dev.nori.music.logged
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.guava.await
import kotlinx.coroutines.guava.future
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume

/**
 * The media session's pictures: a queue's cover ([CarArt]) comes straight from the app's covers, decoded
 * once at the size shown, not through the provider, which draws it, makes a JPEG of it and writes that to
 * the disk for other apps to open. What the covers do not have, and every other address, is [other]'s:
 * the provider draws the plate a song without a picture has.
 */
@UnstableApi
internal class CoverBitmaps(private val context: Context, private val scope: CoroutineScope, private val side: Int, private val other: BitmapLoader) : BitmapLoader by other {
    private val main = SafeHandler()

    override fun loadBitmap(uri: Uri): ListenableFuture<Bitmap> {
        val (id, size) = CarArt.coverOf(uri) ?: return other.loadBitmap(uri)
        return scope.future {
            val address = withContext(Dispatchers.IO) {
                // Its profile opened first, which the covers' addresses need.
                val nori = Nori.get(context)
                logged("session cover: opening the profile") { nori.core }?.let { nori.library.coverUrl(id, coverRendition(size.toUInt()).toInt()) }
            }
            address?.let { withTimeoutOrNull(WAIT_MS) { picture(it) } } ?: other.loadBitmap(uri).await()
        }
    }

    /** The cover's middle square, as the provider draws it, in memory the system can read: the loader's own may be the GPU's. */
    private suspend fun picture(address: String): Bitmap? {
        val covers = CoverLoader.get(context)
        val made = withContext(Dispatchers.Main.immediate) {
            suspendCancellableCoroutine<Bitmap?> { c ->
                val request = covers.load(address, side, side) { if (c.isActive) c.resume(it) }
                c.invokeOnCancellation { main.post { request.cancel() } }
            }
        } ?: return null
        return withContext(Dispatchers.Default) {
            val read = if (made.config == Bitmap.Config.HARDWARE) made.copy(Bitmap.Config.ARGB_8888, false) ?: return@withContext null else made
            val square = minOf(read.width, read.height)
            if (read.width == read.height) read else Bitmap.createBitmap(read, (read.width - square) / 2, (read.height - square) / 2, square, square)
        }
    }

    private companion object {
        /** How long the provider waits for a cover too. */
        const val WAIT_MS = 10_000L
    }
}
