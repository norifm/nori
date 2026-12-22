package dev.nori.music.app.ui

import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import kotlinx.coroutines.channels.Channel

/**
 * A motion from 0 to 1 over [ms], again and again for as long as it is drawn: reading [value] while drawing
 * asks for the next frame. Composed but not drawn (a sheen that has faded out, a record in a player not
 * opened yet), it asks for none. Compose's infinite transition asks for every one, drawn or not, and kept
 * the app awake over a hundred times a second.
 */
@Stable
class Loop(private val ms: Int, private val easing: Easing) {
    private var at by mutableFloatStateOf(0f)
    private val drawn = Channel<Unit>(Channel.CONFLATED)

    val value: Float
        get() {
            drawn.trySend(Unit)
            return at
        }

    suspend fun run() {
        var began = -1L
        while (true) {
            drawn.receive()
            // Only another value draws it again.
            val was = at
            while (at == was) withFrameNanos { now ->
                if (began < 0) began = now
                at = easing.transform((now - began) / 1_000_000 % ms / ms.toFloat())
            }
        }
    }
}

@Composable
fun rememberLoop(ms: Int, easing: Easing = LinearEasing): Loop {
    val loop = remember(ms, easing) { Loop(ms, easing) }
    LaunchedEffect(loop) { loop.run() }
    return loop
}
