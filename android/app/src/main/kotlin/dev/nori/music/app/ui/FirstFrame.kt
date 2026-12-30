package dev.nori.music.app.ui

import androidx.compose.runtime.staticCompositionLocalOf

/**
 * Holds the window's first frame until the page it opens on has what the device keeps for it, so that page
 * is whole in the first frame instead of filling in over the next ones. Only a page that reads nothing but
 * the device holds it ([claim]); a start on any other page lets it go once the first composition is in
 * ([composed]). Main thread.
 *
 * A screen made anew after it was let go of ([returns]) also waits for the covers in sight, which were let go of
 * with it, and their colors ([waitFor]): the user left it whole.
 *
 * What it waits for is the device's own reads, tens of milliseconds; a held window is an app that seems
 * frozen, so however slow the storage, the frame goes out after [LONGEST_HOLD_MS] whole or not.
 */
class FirstFrame(private val now: () -> Long = android.os.SystemClock::uptimeMillis) {
    private val since = now()
    private var claimed = false
    private var ready = false
    private var returning = false
    private var out = false
    private var waiting = 0
    private var quiet = 0

    /** Whether the frame may go out. */
    val open: Boolean get() = out || now() - since >= LONGEST_HOLD_MS || ready && (!returning || quiet >= QUIET_FRAMES)

    /** Whether covers still hold the frame. */
    val holding: Boolean get() = returning && !open

    /** The screen comes back as it was left. */
    fun returns() { returning = true }

    /** A frame is about to be drawn: whether it may go out. A page is measured in one and asks for its covers in the next. */
    fun drawing(): Boolean {
        if (ready && waiting == 0) quiet++ else quiet = 0
        if (open) out = true
        return out
    }

    /** Something in sight is on its way from the device; the answer ends the wait, however often it is given. */
    fun waitFor(): () -> Unit {
        if (!holding) return {}
        waiting++
        var over = false
        return { if (!over) { over = true; waiting-- } }
    }

    /** A page holds the frame until it is [ready]. */
    fun claim(ready: Boolean) {
        claimed = true
        if (ready) this.ready = true
    }

    /** The first composition is applied: with no page holding the frame, it goes out. */
    fun composed() {
        if (!claimed) ready = true
    }

    private companion object {
        const val LONGEST_HOLD_MS = 500L
        const val QUIET_FRAMES = 3
    }
}

val LocalFirstFrame = staticCompositionLocalOf { FirstFrame().also { it.composed() } }
