package dev.nori.music.playback

import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import dev.nori.music.ffi.model.ButtonAct
import java.lang.reflect.Proxy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TransportTest {
    @Test fun mirroredLyricsStopPollingDuringBufferingAndResumeWithThePlayhead() {
        val playing = PlayerState(playingOn = "Desk", playing = true)
        val stalled = playing.copy(buffering = true, advancing = false)
        val fading = playing.copy(playing = false, advancing = true)
        val paused = fading.copy(advancing = false)
        val states = listOf(playing, stalled, playing, fading, paused)
        assertEquals(listOf(true, false, true, true, false), states.map {
            it.placeRuns { error("The phone's engine does not time the mirrored song") }
        })

        // Back on the phone, a pause can still be audible after the play button changes.
        val local = paused.copy(playingOn = null)
        assertEquals(true, local.placeRuns { true })
        assertEquals(false, local.placeRuns { false })
    }

    @Test fun aSeekWhileBufferingRefreshesMirroredLyricsOnce() {
        val stalled = PlayerState(playingOn = "Desk", playing = true, buffering = true, advancing = false)
        val sought = stalled.copy(mirrorSeek = stalled.nextMirrorSeek(2_000, 30_000, advancing = false))
        assertEquals(stalled.mirrorSeek + 1, sought.mirrorSeek)
        assertEquals(false, sought.placeRuns { error("Mirrored lyrics must stay asleep") })
        assertEquals(sought.mirrorSeek, sought.nextMirrorSeek(30_000, 30_000, advancing = false))
        assertEquals(sought.mirrorSeek, sought.nextMirrorSeek(30_000, 31_000, advancing = true))
    }

    @UnstableApi
    @Test fun decidedSkipsReachTheSessionControls() {
        val engine = Proxy.newProxyInstance(Player::class.java.classLoader, arrayOf(Player::class.java)) { _, method, _ ->
            error("${method.name} bypassed the session controls")
        } as Player
        val presses = mutableListOf<String>()
        val controls = object : ForwardingPlayer(engine) {
            override fun seekToNext() { presses += "next" }
            override fun seekToPrevious() { presses += "previous" }
        }
        controls.applyDecidedButton(ButtonAct.NEXT)
        controls.applyDecidedButton(ButtonAct.NOTHING)
        controls.applyDecidedButton(null)
        controls.applyDecidedButton(ButtonAct.PREVIOUS)
        assertEquals(listOf("next", "previous"), presses)
    }

    @Test fun onlyConfirmedPlaybackAfterAnEndRestoresIntent() {
        val ended = Want.STOPPED.afterState(EngineState.PLAYING, EngineState.ENDED)
        assertEquals(false, ended.playWhenReady)
        assertEquals(Want.PLAYING, ended.afterState(EngineState.ENDED, EngineState.PLAYING))
        assertEquals(Want.PAUSED, Want.PAUSED.afterState(EngineState.ENDED, EngineState.PLAYING))
        // A bare seek keeps the stopped intent. Explicit Play sets PLAYING before asking for focus.
        for (requested in listOf(ended, Want.PLAYING)) {
            val refused = requested.held(2, ended = true)
            assertEquals(false, refused.playWhenReady)
            assertEquals(false, refused.held(0).playWhenReady)
            assertEquals(Want.PLAYING, refused.held(0).afterState(EngineState.ENDED, EngineState.PLAYING))
        }
        assertEquals(Want.PAUSED, Want.PAUSED.held(2, ended = true).afterState(EngineState.ENDED, EngineState.PLAYING))
        assertEquals(Want.HELD_BY_CALL, Want.HELD_BY_CALL.afterState(EngineState.ENDED, EngineState.PLAYING))
        assertEquals(Want.STOPPED, ended.held(1).held(0))
    }

    @Test fun aJumpAfterAPauseCanReplayOnlyFromTheEnd() {
        // Headphones pulled out before a fresh seek, with the timer's end already seen or still queued.
        val paused = Want.PAUSED
        val ended = paused.afterState(EngineState.PLAYING, EngineState.ENDED)
        val jumped = paused.afterJump(2)
        for (replay in listOf(ended.afterJump(2), jumped.afterState(EngineState.PLAYING, EngineState.ENDED))) {
            assertEquals(false, replay.playWhenReady)
            assertEquals(Want.PLAYING, replay.afterLanding(2).afterState(EngineState.ENDED, EngineState.PLAYING))
            assertEquals(Want.PLAYING, replay.afterState(EngineState.ENDED, EngineState.PLAYING).afterLanding(2))
            val refused = replay.held(2, ended = true).held(0)
            assertEquals(false, refused.playWhenReady)
            assertEquals(Want.PLAYING, refused.afterJump(3).afterLanding(3).afterState(EngineState.ENDED, EngineState.PLAYING))
        }
        // A paused mid-song seek stays parked. A call still holds playback.
        assertEquals(false, jumped.afterState(EngineState.PAUSED, EngineState.PLAYING).playWhenReady)
        assertEquals(Want.HELD_BY_CALL, Want.HELD_BY_CALL.afterJump(2))
        assertEquals(Want.PLAYING, Want.PLAYING.afterJump(2))
    }

    @Test fun aReplayBeforePauseCannotStartTheSeekThatFollowedIt() {
        // Play, pause and seek were sent before the replay's Playing and the pause's Paused arrived.
        val seeking = Want.PAUSED.afterJump(2)
        val oldPlay = seeking.afterState(EngineState.ENDED, EngineState.PLAYING)
        assertEquals(false, oldPlay.playWhenReady)
        assertEquals(false, oldPlay.afterLanding(1).playWhenReady)
        val parked = oldPlay.afterState(EngineState.PLAYING, EngineState.PAUSED).afterLanding(2)
        assertEquals(false, parked.playWhenReady)
    }

    @Test fun aCallDuringAnOffloadedReplayCanEndBeforeOrAfterLanding() {
        val replay = Want.PAUSED.afterJump(2).afterState(EngineState.ENDED, EngineState.PLAYING)
        val interrupted = replay.afterState(EngineState.PLAYING, EngineState.PAUSED).held(1)
        val resumed = interrupted.afterState(EngineState.PAUSED, EngineState.PLAYING).held(0)
        assertEquals(false, resumed.afterLanding(1).playWhenReady)
        assertEquals(Want.PLAYING, resumed.afterLanding(2))
        assertEquals(Want.HELD_BY_CALL, interrupted.afterLanding(2))
        assertEquals(Want.PLAYING, interrupted.afterLanding(2).afterState(EngineState.PAUSED, EngineState.PLAYING).held(0))
        assertEquals(Want.PAUSED, interrupted.held(2).afterLanding(2).held(0))
        // A replay and a call can both predate the pause that led to this seek.
        assertEquals(false, resumed.afterState(EngineState.PLAYING, EngineState.PAUSED).afterLanding(2).playWhenReady)
    }

    @Test fun aParkedReplacementIgnoresTheOldQueuesReplay() {
        for (old in listOf(Want.STOPPED, Want.PAUSED.afterJump(1))) {
            val parked = old.withoutReplay().afterState(EngineState.ENDED, EngineState.PLAYING).afterLanding(1)
            assertEquals(Want.PAUSED, parked.afterState(EngineState.PLAYING, EngineState.PAUSED).afterLanding(2))
        }
        // Stop keeps an explicit play request for the next prepare.
        for (want in listOf(Want.PLAYING, Want.HELD_BY_CALL)) assertEquals(want, want.withoutReplay())
    }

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

    @Test fun followingCodesDecodeBothBits() {
        assertNull(Followed.of(-1))
        assertEquals(listOf(Followed.HOST_PAUSED, Followed.PLAYING, Followed.HELD_HOST_PAUSED, Followed.HELD_HOST_PLAYING), (0..3).map(Followed::of))
        assertEquals(listOf(true, false), listOf(Followed.of(3)!!.playing, Followed.of(2)!!.playing))
        assertEquals(listOf(true, false), listOf(Followed.of(2)!!.held, Followed.of(1)!!.held))
    }

    @Test fun aMoveSaysThePlaceToo() {
        assertEquals(Discontinuity.MOVED, Discontinuity.MOVED.and(Discontinuity.PLACED))
        assertEquals(Discontinuity.MOVED, Discontinuity.PLACED.and(Discontinuity.MOVED))
        assertEquals(Discontinuity.PLACED, Discontinuity.NONE.and(Discontinuity.PLACED))
    }

    @Test fun engineStatesFollowTheEngineCodes() {
        assertEquals(listOf(EngineState.IDLE, EngineState.PLAYING, EngineState.PAUSED, EngineState.ENDED), (0..3).map(EngineState::of))
    }

    @Test fun unplugDuringALongCallStillReachesAPausedGuest() {
        val watch = OutputWatch()
        watch.wanted()
        watch.focus(1)
        watch.released()
        assertEquals(true, watch.listen)
        watch.focus(2) // unplug or explicit pause cancels automatic resume
        assertEquals(false, watch.listen)
        watch.focus(1)
        watch.focus(0)
        assertEquals(false, watch.listen)
    }
}
