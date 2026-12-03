package dev.nori.music.playback

/**
 * Which of the engine's song events is a jump arriving and which a song ending into the next, told by the
 * engine's jump numbers, never by queue index: an edit moves entries, and a jump onto the song already heard
 * says no song at all, only its landing. Main thread.
 */
internal class Arrivals {
    enum class Song {
        /** Said before the engine made the last jump sent: from the place already left. */
        STALE,
        /** The last jump sent, arriving. */
        JUMPED,
        /** A song ending into the next, or a change no jump of this player's asked for. */
        ENDED,
    }

    /**
     * The number of the last jump the engine was sent. A song event said before the engine made it is
     * from the place already left: pressed quickly, next went 1, 2 and the engine's word that 1 was heard
     * (said as it got there, taken here after the second press) put the page back on 1, and then on 2
     * again as a song ending by itself - two changes more than were asked for.
     */
    var sent = 0L
        private set
    /** The number of the last jump the engine said it landed (its position event). */
    var landed = 0L
        private set
    /** The last jump whose arrival was heard: its song event, or its landing, which follows the song event. */
    private var arrived = 0L

    /** The engine was sent jump [n] (0: nothing was sent). */
    fun sent(n: Long) {
        if (n > 0) sent = n
    }

    /** The engine said a song, having made [jumps] jumps. */
    fun song(jumps: Long): Song {
        if (jumps < sent) return Song.STALE
        val jumped = jumps == sent && sent > arrived
        arrived = maxOf(arrived, jumps)
        return if (jumped) Song.JUMPED else Song.ENDED
    }

    /** The engine landed jump [n]. */
    fun landed(n: Long) {
        landed = n
        arrived = maxOf(arrived, n)
    }
}
