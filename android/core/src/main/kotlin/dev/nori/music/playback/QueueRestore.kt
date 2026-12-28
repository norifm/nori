package dev.nori.music.playback

/** Mirror the core's insertions and return the new index of the playing entry. */
internal fun <T> restoreQueueEntries(
    items: ArrayList<T>,
    uids: ArrayList<Long>,
    current: Int,
    nextUid: Long,
    back: List<Pair<Int, T>>,
): Int {
    var playing = current
    var uid = nextUid
    // A clear comes back in increasing list order. Other removals can have
    // positions relative to earlier insertions, so replay those as given.
    if (back.size < 2 || back.first().first !in items.indices ||
        (1 until back.size).any { back[it].first <= back[it - 1].first }
    ) {
        for ((index, item) in back) {
            val at = index.coerceIn(0, items.size)
            if (items.isNotEmpty() && at <= playing) playing++
            items.add(at, item)
            uids.add(at, uid++)
        }
        return playing
    }

    // Only the suffix starting at the first insertion moves. Merge it once
    // instead of shifting it again for every song in a shuffled queue.
    val start = back.first().first
    val kept = items.subList(start, items.size).toList()
    val keptUids = uids.subList(start, uids.size).toList()
    items.subList(start, items.size).clear()
    uids.subList(start, uids.size).clear()
    var i = 0
    for ((index, item) in back) {
        while (items.size < index && i < kept.size) {
            items.add(kept[i])
            uids.add(keptUids[i++])
        }
        if (items.size <= playing) playing++
        items.add(item)
        uids.add(uid++)
    }
    while (i < kept.size) {
        items.add(kept[i])
        uids.add(keptUids[i++])
    }
    return playing
}
