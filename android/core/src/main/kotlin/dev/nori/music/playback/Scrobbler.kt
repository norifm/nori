package dev.nori.music.playback

import android.os.SystemClock
import dev.nori.music.Nori
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

/**
 * Counting plays is the core's (crates/queue/src/scrobble.rs): it sums listening time from play and
 * pause edges, judges a song when it is left, and records it in the local history. This hands it the
 * edges and passes what it says on to the core's `Client::scrobble`, which tells the server and the
 * profile's scrobbling accounts.
 */
class Scrobbler(private val nori: Nori, private val scope: CoroutineScope) {
    fun onPlaying(playing: Boolean, creditMs: Long = 0L) {
        val credit = if (playing) creditMs.coerceAtLeast(0L) else 0L
        nori.session.scrobblePlaying(playing, SystemClock.elapsedRealtime() - credit, System.currentTimeMillis() - credit)?.let(::dispatch)
    }

    /** The player's song changed to [id] ([why]). */
    fun onTrack(id: dev.nori.music.ffi.model.ItemKey?, why: dev.nori.music.ffi.queue.TrackChange, playing: Boolean) {
        val wall = System.currentTimeMillis()
        dispatch(nori.session.scrobbleTrack(id, why, playing, SystemClock.elapsedRealtime(), wall, java.util.TimeZone.getDefault().getOffset(wall)))
    }

    private fun dispatch(send: dev.nori.music.ffi.queue.ScrobbleSend) {
        if (send.counted == null && send.playing == null && send.skipped == null) return
        scope.launch(Dispatchers.IO) { dev.nori.music.logged("scrobble") { nori.client.scrobble(send) } }
    }
}
