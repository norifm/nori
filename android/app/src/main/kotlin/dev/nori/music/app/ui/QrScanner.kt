package dev.nori.music.app.ui

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.os.PersistableBundle
import android.view.Surface
import android.view.TextureView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import dev.nori.music.remote.QrCamera

/** Keep pairing codes and jam keys out of clipboard labels and system previews. */
internal fun Context.copyPrivateLink(link: String, copied: String) {
    val clipboard = getSystemService(ClipboardManager::class.java) ?: return
    val clip = ClipData.newPlainText(null, link)
    clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
    if (dev.nori.music.logged("copy a link") { clipboard.setPrimaryClip(clip) } == null) return
    // Android 13 and later show the copy themselves.
    if (android.os.Build.VERSION.SDK_INT < 33) android.widget.Toast.makeText(this, copied, android.widget.Toast.LENGTH_SHORT).show()
}

/**
 * The back camera's picture, upright and cropped to the square it is given, each frame read for a QR code:
 * [onFound] hears every text read. The camera runs only while this is on screen. Without a camera, [noCamera]
 * shows in its place.
 */
@Composable
internal fun QrScanner(onFound: (String) -> Unit, noCamera: @Composable () -> Unit) {
    val context = LocalContext.current
    val found by rememberUpdatedState(onFound)
    val camera = remember { QrCamera(context) { found(it) } }
    DisposableEffect(camera) { onDispose { camera.close() } }
    val size = camera.size ?: return noCamera()
    // Turning the screen over its side draws this again, to turn the picture with it.
    val configuration = LocalConfiguration.current
    AndroidView(
        // A SurfaceView's picture lies behind the window, where neither a scroller nor the sheet's edge clips it.
        factory = { c ->
            TextureView(c).apply {
                addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> upright(size) }
                surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                    private var preview: Surface? = null
                    override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
                        texture.setDefaultBufferSize(size.width, size.height)
                        camera.start(Surface(texture).also { preview = it })
                    }
                    override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) = Unit
                    override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
                    override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                        camera.stop()
                        preview?.release()
                        preview = null
                        return true
                    }
                }
            }
        },
        update = { configuration.orientation; it.upright(size) },
        modifier = Modifier.fillMaxSize().clip(CardShape),
    )
}

/**
 * The sensor lies landscape, and its [frame] comes turned for the phone held upright, stretched over this square.
 * Undo the stretch by cropping the long side, and turn it back by as much as the screen is turned.
 */
private fun TextureView.upright(frame: android.util.Size) {
    val (x, y) = width / 2f to height / 2f
    setTransform(Matrix().apply {
        postScale(1f, frame.width.toFloat() / frame.height, x, y)
        postRotate(-90f * (display?.rotation ?: Surface.ROTATION_0), x, y)
    })
}

internal val QrPadding = 18.dp

/** [text] as a QR code, black on white whatever the theme, as a scanner wants it; the room is kept while it is made. */
@Composable
internal fun QrPicture(text: String, side: androidx.compose.ui.unit.Dp, modifier: Modifier = Modifier) {
    val qr by produceState<dev.nori.music.ffi.remote.QrCode?>(null, text) {
        value = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) { dev.nori.music.ffi.remote.qrCode(text) }
    }
    androidx.compose.foundation.layout.Box(
        modifier.clip(androidx.compose.foundation.shape.RoundedCornerShape(20.dp)).background(Color.White).padding(QrPadding).size(side),
    ) {
        qr?.let { code ->
            androidx.compose.foundation.layout.Spacer(Modifier.fillMaxSize().drawWithCache {
                val n = code.size.toInt()
                val cell = size.width / n
                val path = Path()
                for (y in 0 until n) for (x in 0 until n) {
                    if (code.dark[y * n + x]) path.addRect(Rect(Offset(x * cell, y * cell), Size(cell + 0.5f, cell + 0.5f)))
                }
                onDrawBehind { drawPath(path, Color.Black) }
            })
        }
    }
}
