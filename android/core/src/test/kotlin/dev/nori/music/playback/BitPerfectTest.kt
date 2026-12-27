package dev.nori.music.playback

import android.media.AudioFormat
import dev.nori.music.ffi.devices.DacDecision
import dev.nori.music.ffi.devices.DacStep
import dev.nori.music.ffi.model.DacMode
import org.junit.Assert.assertEquals
import org.junit.Test

class BitPerfectTest {
    private val mono = AudioFormat.CHANNEL_OUT_MONO
    private val stereo = AudioFormat.CHANNEL_OUT_STEREO
    private val pcm = DacMode(48_000u, 16u, false)

    @Test fun `a stereo-only DAC cannot start or keep a preference for mono`() {
        val offered = DacDecision(DacStep.Prefer(0u), "K3", true, listOf(pcm), pcm, 16u, null)
        assertEquals(DacStep.Release, offered.forChannels(mono, null) { stereo })
        val held = offered.copy(step = DacStep.Keep)
        assertEquals(DacStep.Release, held.forChannels(mono, stereo) { stereo })
        assertEquals(DacStep.Release, held.forChannels(mono, mono) { stereo })
    }

    @Test fun `a matching mask cannot override the PCM mode or a release`() {
        val float = DacMode(48_000u, 32u, true)
        val modes = listOf(DacMode(48_000u, 32u, false), float)
        val offered = DacDecision(DacStep.Prefer(1u), "K3", true, modes, float, 32u, null)
        assertEquals(DacStep.Release, offered.forChannels(mono, null) { if (it == 0) mono else stereo })
        assertEquals(DacStep.Release, offered.copy(step = DacStep.Release).forChannels(stereo, null) { stereo })
    }

    @Test fun `the mask selects between identical PCM modes in either order`() {
        val offered = DacDecision(DacStep.Prefer(0u), "K3", true, listOf(pcm, pcm), pcm, 16u, null)
        val held = offered.copy(step = DacStep.Keep)
        for (masks in listOf(listOf(mono, stereo), listOf(stereo, mono))) {
            for ((index, mask) in masks.withIndex()) {
                val prefer = DacStep.Prefer(index.toUInt())
                assertEquals(prefer, offered.forChannels(mask, null) { masks[it] })
                assertEquals(prefer, held.forChannels(mask, masks[1 - index]) { masks[it] })
                assertEquals(DacStep.Keep, held.forChannels(mask, mask) { masks[it] })
            }
        }
    }
}
