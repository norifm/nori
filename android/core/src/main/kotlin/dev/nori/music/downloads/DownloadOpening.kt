package dev.nori.music.downloads

/** A profile can reopen with the same song IDs. Its core and download handle change together. */
internal class DownloadOpening<C : Any>(val core: C, val handle: Long) {
    /** Check when the main thread runs the removal. A switch can land after it was posted. */
    fun removal(current: () -> C?, remove: (Long) -> Unit) = Runnable {
        if (current() === core) remove(handle)
    }
}
