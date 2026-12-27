package dev.nori.music.app.vm

import dev.nori.music.ffi.lyrics.LyricsNow
import dev.nori.music.ffi.lyrics.LyricsPick
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** The bound edit action changes when a profile reopens, even if StateFlow would conflate the same words. */
internal data class LyricsDisplay(val now: LyricsNow, private val edit: (LyricsNow.Shown, Int) -> Unit) {
    fun nudge(dir: Int) {
        if (now is LyricsNow.Shown) edit(now, dir)
    }
}

/** Lookup and edit notifications can arrive in either order. Only this collector publishes the follower's answer. */
internal class LyricsUpdates(private val now: () -> LyricsNow?) {
    // A lookup cannot change the follower between reading it and saving a synchronous edit.
    private val io = Dispatchers.IO.limitedParallelism(1)
    private val edited = MutableSharedFlow<Unit>(replay = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    private val edits = Mutex()

    fun follow(lookup: Flow<Unit>): Flow<LyricsNow> =
        merge(lookup, edited).conflate().mapNotNull { now() }.flowOn(io)

    /** Queue on the calling thread, before dispatching. Only the timing may have moved since the tap. */
    suspend fun nudge(shown: LyricsNow.Shown, apply: (LyricsPick) -> Boolean) = edits.withLock {
        withContext(io) {
            val current = now() as? LyricsNow.Shown ?: return@withContext
            val pick = current.pick
            if (current.song != shown.song || pick.origin != shown.pick.origin ||
                pick.lyrics.copy(timing = shown.pick.lyrics.timing) != shown.pick.lyrics) return@withContext
            if (apply(pick)) edited.tryEmit(Unit)
        }
    }
}
