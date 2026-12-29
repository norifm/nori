package dev.nori.music.playback

import androidx.media3.common.Player

/** What the listener wants of [EnginePlayer]'s music: media3's playWhenReady with its suppression. */
internal sealed class Want {
    data object PAUSED : Want()
    /** Paused unless the engine confirms a replay from the end of the queue. */
    data object STOPPED : Want()
    data object PLAYING : Want()
    /** Wanted, held paused while another app has the focus for a while (a call). */
    data object HELD_BY_CALL : Want()

    /** The first jump after a pause. Its landing and the start of playback can arrive in either order. */
    private data class Jump(val first: Long, val onLanding: Want = STOPPED) : Want()

    val playWhenReady: Boolean get() = this == PLAYING || this == HELD_BY_CALL
    val suppression: Int get() =
        if (this == HELD_BY_CALL) Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS else Player.PLAYBACK_SUPPRESSION_REASON_NONE

    fun afterJump(number: Long): Want = if (this == PAUSED) Jump(number) else this

    /** A stop or parked replacement supersedes any replay still in the callback queue. */
    fun withoutReplay(): Want = if (playWhenReady) this else PAUSED

    /** Play, pause, seek can all precede the first play's callback. Wait for a jump after the pause. */
    fun afterLanding(number: Long): Want = when {
        this !is Jump || number < first -> this
        else -> onLanding
    }

    fun afterState(previous: EngineState, now: EngineState): Want {
        val replay = previous == EngineState.ENDED && now == EngineState.PLAYING
        return when {
            this is Jump && onLanding != HELD_BY_CALL -> copy(onLanding = if (replay) PLAYING else STOPPED)
            this == STOPPED && replay -> PLAYING
            else -> this
        }
    }

    /**
     * What is wanted once the engine says where the audio focus holds the music (nori-engine's
     * `Event::Focus`; [hold] 0 nothing, 1 a call for a while, 2 for good, a refused play too).
     */
    fun held(hold: Int, ended: Boolean = false): Want = when {
        // Offload can still be opening when a call pauses a replay. The engine reports
        // Paused before the hold and Playing before it releases the hold.
        this is Jump && hold == 1 -> copy(onLanding = HELD_BY_CALL)
        this is Jump && hold == 0 && onLanding == HELD_BY_CALL -> copy(onLanding = PLAYING)
        hold == 1 && playWhenReady -> HELD_BY_CALL
        // A refused replay is still stopped. Only a later successful jump can start it.
        hold == 2 && ended -> if (playWhenReady) STOPPED else this
        hold == 2 -> PAUSED
        hold == 0 && this == HELD_BY_CALL -> PLAYING
        else -> this
    }
}

/** nori-engine's state (crates/android/src/player.rs `state_code`). */
internal enum class EngineState {
    IDLE, PLAYING, PAUSED, ENDED;

    // A receiver or jam can start before Media3 has its queue. A Play request
    // by itself on an empty local queue will never produce a wake or a stop.
    fun hasWork(hasItems: Boolean, following: Boolean): Boolean =
        this != ENDED && (hasItems || following || this == PLAYING)

    companion object {
        private val all = entries.toTypedArray()
        fun of(code: Int): EngineState = all.getOrElse(code) { IDLE }
    }
}

/**
 * How the engine follows a jam's host (nori-engine's `Followed`): the music [playing] there, and this
 * phone's own pause [held] holding it here.
 */
internal enum class Followed(val playing: Boolean, val held: Boolean) {
    HOST_PAUSED(false, false),
    PLAYING(true, false),
    HELD_HOST_PAUSED(false, true),
    HELD_HOST_PLAYING(true, true);

    companion object {
        private val all = entries.toTypedArray()
        /** The engine's `EVENT_FOLLOWING` code: -1 not following, else bit 0 [playing] and bit 1 [held]. */
        fun of(code: Int): Followed? = if (code < 0) null else all[code and 3]
    }
}

/** A jump the next state says once, so the session and its controllers anchor their clocks there. */
internal enum class Discontinuity {
    NONE,
    /** The engine moved the music to another path (the audio chip to the CPU or back), or landed a jump. */
    PLACED,
    /** The engine moved on by itself: a song ended into the next, or looped. Says the place too. */
    MOVED;

    /** This and [other] said by the same state: a move says the place as well. */
    fun and(other: Discontinuity): Discontinuity = if (other.ordinal > ordinal) other else this
}

/** A jam guest can show Paused during a call and still resume with the host.
 * Keep listening for unplug events even after a long pause releases the output. */
internal class OutputWatch {
    private var output = false
    private var call = false
    val listen: Boolean get() = output || call

    fun wanted() { output = true }
    fun released() { output = false }
    fun focus(hold: Int) { call = hold == 1 }
}
