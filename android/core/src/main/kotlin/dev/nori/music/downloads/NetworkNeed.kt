package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download

/**
 * Whether the downloads need the network: one waits or runs, or was added and media3 has not said it yet.
 * Busy from the moment a download is added, so its first attempt waits for a network rather than failing
 * without one. Main thread.
 */
internal class NetworkNeed {
    private val unsaid = HashSet<String>()

    // A stop from the previous opening can arrive after a resume was sent. Keep the claim
    // until the download leaves the manager or the profile changes, even for an active name.
    private val claimed = HashSet<String>()

    fun claim(reasons: List<Pair<String, Int>>) {
        claimed.clear()
        for ((name, reason) in reasons) if (reason == Download.STOP_REASON_NONE) claimed += name
    }

    fun finished(name: String) {
        claimed -= name
    }

    fun held(active: Sequence<String>): Int =
        unsaid.size + claimed.count { it !in unsaid } + active.count { it !in unsaid && it !in claimed }

    /** Request names handed to media3 but not yet acknowledged on the main thread. */
    val adding: Set<String> get() = unsaid

    /** Download [id] is being added. */
    fun added(id: String) {
        unsaid += id
    }

    /** media3 said download [id] (changed or removed). */
    fun said(id: String) {
        unsaid -= id
    }

    /** Whether the network is needed, media3's downloads being in [states]. */
    fun busy(states: Iterable<Int>): Boolean =
        claimed.isNotEmpty() || unsaid.isNotEmpty() || states.any { it == Download.STATE_QUEUED || it == Download.STATE_DOWNLOADING || it == Download.STATE_RESTARTING }
}
