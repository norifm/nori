package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download
import org.junit.Assert.assertEquals
import org.junit.Test

@androidx.media3.common.util.UnstableApi
class StopReasonTest {
    private val away = Downloads.STOP_PROFILE_AWAY

    @Test fun downloadsRunOnlyWhileTheirProfileIsOpen() {
        val ids = listOf("mine", "theirs")
        for ((held, want) in listOf(
            setOf("mine") to listOf("mine" to Download.STOP_REASON_NONE, "theirs" to away),
            null to listOf("mine" to away, "theirs" to away),
        )) {
            assertEquals("downloads held by the open profile: $held", want, stopReasons(ids, held?.let { it::contains }))
        }
    }
}
