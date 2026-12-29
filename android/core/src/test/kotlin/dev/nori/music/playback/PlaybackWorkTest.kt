package dev.nori.music.playback

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PlaybackWorkTest {
    @Test fun anEmptyTimelineCanHaveRealAudioButNotAnIdlePlayRequest() {
        assertFalse(EngineState.IDLE.hasWork(hasItems = false, following = false))
        assertFalse(EngineState.PAUSED.hasWork(hasItems = false, following = false))
        assertTrue(EngineState.PLAYING.hasWork(hasItems = false, following = false))
        assertTrue(EngineState.IDLE.hasWork(hasItems = false, following = true))
        assertTrue(EngineState.IDLE.hasWork(hasItems = true, following = false))
        assertFalse(EngineState.ENDED.hasWork(hasItems = true, following = true))
    }
}
