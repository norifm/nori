package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download

/**
 * The songs waiting to be handed to media3, in the order they were asked for. media3 sorts and copies its whole
 * queue at each change and tells the main thread each time, so a library handed over at once stands the app
 * still: it is given [most] at a time, and more once no more than [low] are left. Main thread.
 */
internal class Feed<K>(
    private val needs: NetworkNeed,
    val most: Int = 100,
    private val low: Int = 50,
    private val active: () -> Sequence<String>,
) {
    private val waiting = LinkedHashSet<K>()
    private val making = HashSet<K>()

    operator fun contains(id: K) = id in waiting || id in making

    fun add(ids: Collection<K>) {
        for (id in ids) if (id !in making) waiting += id
    }

    /** Takes [ids] out; those that waited. */
    fun drop(ids: Collection<K>): List<K> = ids.filter(waiting::remove)

    fun clear() = waiting.clear()

    /** On a profile change, the old builders' results will be discarded. */
    fun reset() {
        clear()
        making.clear()
    }

    /** Releases the whole reservation, including any requests that could not be made. */
    fun made(ids: List<K>) {
        for (id in ids) making.remove(id)
    }

    /** Stops and completions can free space even when the song belongs to the previous profile. */
    inline fun changed(name: String, terminal: Boolean, stopReason: Int, refill: () -> Unit) {
        needs.said(name)
        if (terminal) needs.finished(name)
        if (terminal || stopReason != Download.STOP_REASON_NONE) refill()
    }

    fun next(): List<K> {
        // A later batch built on another worker could reach media3 first.
        if (waiting.isEmpty() || making.isNotEmpty()) return emptyList()
        // A refill can run again before the first callback. A retry already in media3 still takes just one slot.
        val held = needs.held(active())
        if (held > low) return emptyList()
        val next = waiting.take(most - held)
        for (id in next) {
            waiting.remove(id)
            making.add(id)
        }
        return next
    }
}
