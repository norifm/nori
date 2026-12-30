package dev.nori.music.app.ui

import android.graphics.Bitmap
import dev.nori.music.SafeHandler
import dev.nori.music.app.PerfHooks
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.painter.BitmapPainter
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import dev.nori.music.data.CoverLoader
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/**
 * One cover as a view draws it: the picture kept in memory at once when there is one, otherwise the one
 * the core's loader decodes for the view's size (CoverLoader). Composables only read [image] and
 * [state]; nothing here runs per frame.
 */
@Stable
class CoverImage internal constructor(val url: String?, private val loader: CoverLoader?, standIns: List<String?> = emptyList(), private val frame: FirstFrame? = null) {
    private val kept = url?.let { loader?.kept(it) }

    /**
     * What shows first, as the core picks it ([CoverLoader.standIn]): the cover's own kept in memory, or
     * another that stands in until it comes, of the same address at a smaller size or of [standIns] (the
     * same cover asked for at a list's size). With none in memory, one kept on disk comes through the
     * loader.
     */
    private val first = if (url == null || loader == null) null else loader.standIn(listOf(url) + standIns)?.bitmap

    /** The picture, once there is one. */
    var image by mutableStateOf(first?.asImageBitmap())
        private set

    /** In memory when the view was composed: drawn at once, not faded in. */
    var fromMemory: Boolean = image != null
        private set

    var state by mutableStateOf(if (url == null) MISSING else if (kept != null) READY else LOADING)
        private set

    private val fetch = CoverFetch(
        url, if (loader != null) Loads(loader, standIns.filterNotNull()) else Nowhere, first,
        shown = { b -> if (image?.asAndroidBitmap() !== b) image = b.asImageBitmap(); state = READY },
        missing = { state = MISSING },
    )
    private var painted: Pair<ImageBitmap, Painter>? = null

    /** [image] as a painter, made once per picture, for the places that take one. */
    val painter: Painter?
        get() {
            val i = image ?: return null
            painted?.let { (b, p) -> if (b === i) return p }
            return BitmapPainter(i, filterQuality = FilterQuality.Low).also { painted = i to it }
        }

    /**
     * Asks for the picture a view [width] x [height] pixels draws, unless what is kept will do; a load
     * that fails is asked again once, a moment later (see [CoverFetch]). Main thread.
     *
     * On a screen that was let go of and is back, its first frame has its covers ([FirstFrame]): the frame
     * waits while the device alone is asked, and the picture is then simply there, as one from memory is.
     */
    internal fun want(width: Int, height: Int) {
        looking?.cancel()
        val from = url
        if (from == null || loader == null || image != null || frame?.holding != true) return fetch.want(width, height)
        val looked = frame.waitFor()
        looking = scope.launch {
            try {
                loader.keepFromDevice(listOf(from), maxOf(width, height))
                fetch.want(width, height)
                if (image != null) fromMemory = true
            } finally {
                looked()
            }
        }
    }
    private var looking: kotlinx.coroutines.Job? = null

    /** The view has gone, or wants another size: whatever is on its way is let go. */
    internal fun stop() {
        looking?.cancel()
        fetch.stop()
    }

    /** The app's loader, as a [CoverFetch] asks it. */
    private class Loads(private val loader: CoverLoader, private val standIns: List<String>) : CoverFetch.Source<Bitmap> {
        override fun kept(url: String, width: Int, height: Int): Pair<Bitmap, Boolean>? =
            loader.kept(url)?.let { it.bitmap to it.fits(width, height) }

        override fun load(url: String, width: Int, height: Int, standing: Boolean, done: (Bitmap?, Int) -> Unit): CoverFetch.Handle {
            val r = loader.request(url, width, height, if (standing) standIns else emptyList(), done)
            return CoverFetch.Handle { r.cancel() }
        }

        override fun later(ms: Long, run: () -> Unit): CoverFetch.Handle {
            val r = Runnable(run)
            main.postDelayed(r, ms)
            return CoverFetch.Handle { main.removeCallbacks(r) }
        }

        override fun failed(url: String, status: Int, again: Boolean) {
            PerfHooks.recorder?.coverFailed(url, status, again)
        }

        override fun whenBack(run: () -> Unit): CoverFetch.Handle {
            val remove = loader.whenBack(run)
            return CoverFetch.Handle { remove() }
        }
    }

    /** No loader (a preview): nothing is ever asked for. */
    private object Nowhere : CoverFetch.Source<Bitmap> {
        override fun kept(url: String, width: Int, height: Int): Pair<Bitmap, Boolean>? = null
        override fun load(url: String, width: Int, height: Int, standing: Boolean, done: (Bitmap?, Int) -> Unit) = CoverFetch.Handle {}
        override fun later(ms: Long, run: () -> Unit) = CoverFetch.Handle {}
        override fun failed(url: String, status: Int, again: Boolean) {}
        override fun whenBack(run: () -> Unit) = CoverFetch.Handle {}
    }

    companion object {
        private val main = SafeHandler()
        /** Only the look on the device before a first frame ([want]) runs here. */
        private val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.Main.immediate + dev.nori.music.caught)

        const val LOADING = 0
        const val READY = 1
        /** No cover, or none that can be drawn: the plate stays. */
        const val MISSING = 2
    }
}

/**
 * The cover at [url] for a view [width] x [height] pixels. Asked for once the size is known (0 until the
 * view is measured) and let go when the view leaves composition, so a row scrolled past before its cover
 * came never decodes it.
 */
@Composable
fun rememberCover(url: String?, width: Int, height: Int = width, standIns: List<String?> = emptyList()): CoverImage {
    val context = LocalContext.current
    val frame = LocalFirstFrame.current
    val cover = remember(url) { CoverImage(url, url?.let { CoverLoader.get(context) }, standIns, frame) }
    DisposableEffect(cover, width, height) {
        if (width > 0 && height > 0) cover.want(width, height)
        onDispose { cover.stop() }
    }
    return cover
}

/**
 * [image] filling this area the way ContentScale.Crop draws it: the middle of the picture in the area's shape.
 * The whole picture is placed in screen pixels and clipped, so a small stand-in and the full picture of one
 * cover land on the same pixels.
 */
internal fun DrawScope.drawCover(image: ImageBitmap, alpha: Float) {
    val (at, drawn) = coverPlacement(image.width, image.height, size.width, size.height) ?: return
    clipRect { drawImage(image, dstOffset = at, dstSize = drawn, alpha = alpha, filterQuality = FilterQuality.Low) }
}

/** Where a picture of [imageWidth] x [imageHeight] lands filling [width] x [height] as ContentScale.Crop: its offset and size on screen. */
internal fun coverPlacement(imageWidth: Int, imageHeight: Int, width: Float, height: Float): Pair<IntOffset, IntSize>? {
    if (width <= 0f || height <= 0f || imageWidth <= 0 || imageHeight <= 0) return null
    val scale = maxOf(width / imageWidth, height / imageHeight)
    val drawn = IntSize((imageWidth * scale).roundToInt(), (imageHeight * scale).roundToInt())
    return IntOffset(((width - drawn.width) / 2).roundToInt(), ((height - drawn.height) / 2).roundToInt()) to drawn
}
