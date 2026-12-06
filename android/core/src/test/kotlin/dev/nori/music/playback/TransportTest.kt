package dev.nori.music.playback

import org.junit.Assert.assertEquals
import org.junit.Test

class TransportTest {
    @Test fun theEnginesFocusHoldMovesWhatIsWanted() {
        // was, the engine's hold -> now.
        val table = listOf(
            (Want.PLAYING to 1) to Want.HELD_BY_CALL,
            (Want.PLAYING to 2) to Want.PAUSED,
            (Want.HELD_BY_CALL to 2) to Want.PAUSED,
            (Want.HELD_BY_CALL to 0) to Want.PLAYING,
            (Want.PAUSED to 0) to Want.PAUSED,
            (Want.PAUSED to 1) to Want.PAUSED,
            (Want.PLAYING to 0) to Want.PLAYING,
        )
        for ((given, now) in table) assertEquals("$given", now, given.first.held(given.second))
    }

    @Test fun aMoveSaysThePlaceToo() {
        assertEquals(Discontinuity.MOVED, Discontinuity.MOVED.and(Discontinuity.PLACED))
        assertEquals(Discontinuity.MOVED, Discontinuity.PLACED.and(Discontinuity.MOVED))
        assertEquals(Discontinuity.PLACED, Discontinuity.NONE.and(Discontinuity.PLACED))
    }

    @Test fun engineStatesFollowTheEngineCodes() {
        assertEquals(listOf(EngineState.IDLE, EngineState.PLAYING, EngineState.PAUSED, EngineState.ENDED), (0..3).map(EngineState::of))
    }
}
