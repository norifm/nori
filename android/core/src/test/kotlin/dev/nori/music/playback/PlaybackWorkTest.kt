package dev.nori.music.playback

import androidx.media3.common.PlaybackParameters
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class PlaybackWorkTest {
    @Test fun controllersUseDefaultSpeedWhileAJumpIsPendingAndFollowTheMixOncePlaying() {
        assertSame(PlaybackParameters.DEFAULT, controllerPlaybackParameters(0f))
        assertSame(PlaybackParameters.DEFAULT, controllerPlaybackParameters(1f))
        assertEquals(1.05f, controllerPlaybackParameters(1.05f).speed, 0f)
    }

    @Test fun anEmptyTimelineCanHaveRealAudioButNotAnIdlePlayRequest() {
        assertFalse(EngineState.IDLE.hasWork(hasItems = false, following = false))
        assertFalse(EngineState.PAUSED.hasWork(hasItems = false, following = false))
        assertTrue(EngineState.PLAYING.hasWork(hasItems = false, following = false))
        assertTrue(EngineState.IDLE.hasWork(hasItems = false, following = true))
        assertTrue(EngineState.IDLE.hasWork(hasItems = true, following = false))
        assertFalse(EngineState.ENDED.hasWork(hasItems = true, following = true))
    }
}
