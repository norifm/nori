package dev.nori.music.app.ui

import android.animation.ValueAnimator
import android.app.Activity
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.os.Build
import android.view.View
import android.view.ViewGroup
import android.view.animation.AnimationUtils
import dev.nori.music.Nori
import dev.nori.music.app.R
import dev.nori.music.ffi.settings.Motion
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.ln
import kotlin.math.pow

/** Replaces the system splash as it leaves. The overlay never holds the first frame or takes input. */
internal class LaunchMotion(private val activity: Activity, private val tv: Boolean) {
    private var reveal: RecordReveal? = null

    fun prepare() {
        if (Build.VERSION.SDK_INT >= 31) {
            activity.splashScreen.setOnExitAnimationListener { splash ->
                try {
                    play()
                } finally {
                    splash.remove()
                }
            }
        }
    }

    /** Before Android 12 the activity itself owns the first frame. */
    fun firstFrame() {
        if (Build.VERSION.SDK_INT < 31) play()
    }

    fun stop() {
        if (Build.VERSION.SDK_INT >= 31) activity.splashScreen.clearOnExitAnimationListener()
        reveal?.remove()
        reveal = null
    }

    private fun play() {
        val nori = Nori.get(activity)
        if (activity.isFinishing || nori.settings.value.motion != Motion.FULL ||
            nori.player.state.value.playing || !ValueAnimator.areAnimatorsEnabled()) return
        val host = activity.window.decorView as? ViewGroup ?: return
        reveal = RecordReveal(host, if (tv) 480f else 420f, ::stop).also { host.overlay.add(it) }
    }
}

private fun smooth(t: Float): Float {
    val x = t.coerceIn(0f, 1f)
    return x * x * (3 - 2 * x)
}

// Match both the position and speed of the expanding mark at the halfway point.
private fun approach(t: Float, start: Float, span: Float): Float {
    val v = .345f / .845f
    val mid = start + span * smooth(v)
    val slope = span * 6 * v * (1 - v) / .845f
    return if (t < .5f) mid * (2 * t).pow(.5f * slope / mid) else start + span * smooth((t - .155f) / .845f)
}

internal fun launchAngle(t: Float): Float {
    val tail = ((t - .81f) / .19f).coerceAtLeast(0f)
    return approach(t, -9f, 92f) + 3 * tail * tail
}

internal fun launchRadius(t: Float, start: Float, reach: Float): Float {
    // Even in a tiny window the opening must grow away from the icon.
    val zoom = ln(maxOf(2f, reach / (.915f * start)))
    return start * exp(approach(t, ln(.915f), zoom))
}

private class RecordReveal(private val host: ViewGroup, private val duration: Float, private val done: () -> Unit) : View(host.context) {
    // The icon without a backplate occupies 288dp. Android hands us a smaller, masked icon view
    // on exit, so use the artwork's viewport and inset to match the visible mark.
    private val radius = resources.displayMetrics.density * 288f * .70f * .54f * 51f / 108f
    private var start = 0L
    private val ink = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = host.context.getColor(R.color.launch_ink) }
    private val paper = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = host.context.getColor(R.color.launch_paper) }
    private val mask = Path()
    private val reach = hypot(host.width / 2f, host.height / 2f)

    // The four parts of nori_mark, in its original 51-unit radius.
    private class Piece(start: Float, end: Float, val direction: Float, val lag: Float, inset: Float = 0f) {
        val path = Path().apply {
            arcTo(-51f, -51f, 51f, 51f, start, end - start, true)
            arcTo(-20f, -20f, 20f, 20f, end - inset, start - end + 2 * inset, false)
            close()
        }
    }
    private val parts = arrayOf(
        Piece(163.37f, 336.63f, 250f, .31f, 5.26f),
        Piece(-16f, 32f, 8f, .2f),
        Piece(41f, 49f, 45f, .04f),
        Piece(75f, 156f, 115f, .26f),
    )

    init {
        layout(0, 0, host.width, host.height)
    }

    fun remove() { host.overlay.remove(this) }

    override fun onDraw(canvas: Canvas) {
        val now = AnimationUtils.currentAnimationTimeMillis()
        if (start == 0L) start = now
        val t = (now - start) / duration
        if (t >= 1f) {
            host.post { done() }
            return
        }
        postInvalidateOnAnimation()
        val u = ((t - .155f) / .845f).coerceIn(0f, 1f)
        val size = launchRadius(t, radius, reach + 1) / 51f
        canvas.translate(width / 2f, height / 2f)
        mask.rewind()
        mask.fillType = Path.FillType.EVEN_ODD
        mask.addRect(-reach, -reach, reach, reach, Path.Direction.CW)
        mask.addCircle(0f, 0f, size * 51, Path.Direction.CW)
        canvas.drawPath(mask, paper)
        paper.alpha = (255 * (1 - smooth(u / .36f))).toInt()
        canvas.drawCircle(0f, 0f, size * 51, paper)
        paper.alpha = 255
        canvas.rotate(launchAngle(t))
        for (piece in parts) {
            val move = smooth((u - piece.lag) / .77f)
            canvas.save()
            canvas.rotate(piece.direction)
            canvas.translate(reach * .94f * move * move, 0f)
            canvas.rotate(-piece.direction)
            canvas.scale(size, size)
            canvas.drawPath(piece.path, ink)
            canvas.restore()
        }
    }
}
