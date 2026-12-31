package dev.nori.music.playback

import android.os.SystemClock
import dev.nori.music.Nori
import dev.nori.music.ffi.PlaybackPosition
import dev.nori.music.ffi.queue.ScrobbleSend
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The queue counts listening time. Capture the player position on its application thread. */
class Scrobbler(
    private val nori: Nori,
    private val scope: CoroutineScope,
    private val position: (ULong, Boolean) -> PlaybackPosition,
) {
    private var playing = false
    private var pending: Job? = null
    private var dueMs = 0L

    fun onPlaying(playing: Boolean, creditMs: Long = 0L) {
        val credit = if (playing) creditMs.coerceAtLeast(0L) else 0L
        val send = nori.session.scrobblePlaying(playing, SystemClock.elapsedRealtime() - credit, System.currentTimeMillis() - credit)
        if (send != null) dispatch(send, playing) else if (playing != this.playing) schedule(playing)
    }

    fun onTrack(id: dev.nori.music.ffi.model.ItemKey?, why: dev.nori.music.ffi.queue.TrackChange, playing: Boolean) {
        val wall = System.currentTimeMillis()
        dispatch(nori.session.scrobbleTrack(id, why, playing, SystemClock.elapsedRealtime(), wall, java.util.TimeZone.getDefault().getOffset(wall)), playing)
    }

    fun onSeek(playing: Boolean) {
        val wall = System.currentTimeMillis()
        val send = nori.session.scrobbleSeek(position(0uL, playing).ms, playing, SystemClock.elapsedRealtime(), wall, java.util.TimeZone.getDefault().getOffset(wall))
        if (send != null) dispatch(send, playing) else schedule(playing)
    }

    private fun schedule(playing: Boolean) {
        this.playing = playing
        dueMs = SystemClock.elapsedRealtime() + 150
        if (pending != null) return
        pending = scope.launch {
            do {
                delay(dueMs - SystemClock.elapsedRealtime())
            } while (SystemClock.elapsedRealtime() < dueMs)
            pending = null
            dispatch(null, this@Scrobbler.playing)
        }
    }

    private fun dispatch(send: ScrobbleSend?, playing: Boolean) {
        this.playing = playing
        pending?.cancel()
        pending = null
        val client = nori.clientNow ?: return
        val at = position(++order, playing)
        if (send != null) {
            if (send.counted == null && send.playing == null && send.skipped == null) return
            scope.launch(Dispatchers.IO) { dev.nori.music.logged("scrobble") { client.scrobbleAt(send, at) } }
        } else {
            val listen = nori.session.announcedListen() ?: return
            scope.launch(Dispatchers.IO) { dev.nori.music.logged("position") { client.playbackPosition(listen.key, listen.sequence, at) } }
        }
    }

    // A client can outlive a service recreation. Player callbacks run on the main thread.
    private companion object {
        var order = 0uL
    }
}
