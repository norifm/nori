package dev.nori.music.app.ui

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.os.PersistableBundle
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.layout.fillMaxWidth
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
 * The back camera's picture, upright, each frame read for a QR code: [onFound] hears every text read. The
 * camera runs only while this is on screen. Without a camera, [noCamera] shows in its place.
 */
@Composable
internal fun QrScanner(onFound: (String) -> Unit, noCamera: @Composable () -> Unit, square: Boolean = false) {
    val context = LocalContext.current
    val found by rememberUpdatedState(onFound)
    val camera = remember { QrCamera(context) { found(it) } }
    DisposableEffect(camera) { onDispose { camera.close() } }
    val size = camera.size ?: return noCamera()
    AndroidView(
        factory = { c ->
            SurfaceView(c).apply {
                holder.setFixedSize(size.width, size.height)
                holder.addCallback(object : SurfaceHolder.Callback {
                    override fun surfaceCreated(h: SurfaceHolder) = camera.start(h.surface)
                    override fun surfaceChanged(h: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                    override fun surfaceDestroyed(h: SurfaceHolder) = camera.stop()
                })
            }
        },
        // The sensor lies landscape; a portrait screen shows its frame turned upright.
        // Crop the preview to the code's square without stretching the camera frame.
        modifier = if (square) Modifier.fillMaxSize().clip(CardShape).wrapContentHeight(unbounded = true)
            .aspectRatio(size.height.toFloat() / size.width)
        else Modifier.fillMaxWidth(0.75f).aspectRatio(size.height.toFloat() / size.width).clip(CardShape),
    )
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
