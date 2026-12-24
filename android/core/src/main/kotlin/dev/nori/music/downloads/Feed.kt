package dev.nori.music.downloads

/**
 * The songs waiting to be handed to media3, in the order they were asked for. media3 sorts and copies its whole
 * queue at each change and tells the main thread each time, so a library handed over at once stands the app
 * still: it is given [most] at a time, and more once no more than [low] are left. Main thread.
 */
internal class Feed<K>(val most: Int = 100, private val low: Int = 50) {
    private val waiting = LinkedHashSet<K>()

    operator fun contains(id: K) = id in waiting

    fun add(ids: Collection<K>) {
        waiting += ids
    }

    /** Takes [ids] out; those that waited. */
    fun drop(ids: Collection<K>): List<K> = ids.filter(waiting::remove)

    fun clear() = waiting.clear()

    /** Takes out the next to hand over while media3 has [held]; none while it has enough. */
    fun next(held: Int): List<K> {
        if (held > low || waiting.isEmpty()) return emptyList()
        return waiting.take(most - held).also { waiting -= it.toSet() }
    }
}
