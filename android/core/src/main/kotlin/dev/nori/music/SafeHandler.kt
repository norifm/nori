package dev.nori.music

import android.os.Handler
import android.os.Looper
import android.os.Message

/**
 * The handler for everything the app posts to itself, the main thread's unless [looper] is another's, and for
 * the callbacks it is given to: one that throws (a core error, a panic in the core, a service gone meanwhile) is logged and the next goes
 * on. Android's own ends the app.
 */
class SafeHandler(looper: Looper = Looper.getMainLooper()) : Handler(looper) {
    override fun dispatchMessage(msg: Message) = surviving("a posted task failed") { super.dispatchMessage(msg) }
}

/** [block], where nothing above it catches: what it throws is logged, a cancellation too. */
inline fun surviving(what: String, block: () -> Unit) {
    try {
        block()
    } catch (e: Exception) {
        NoriLog.w(what, e)
    }
}
