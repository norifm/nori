package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download
import org.junit.Assert.assertEquals
import org.junit.Test

@androidx.media3.common.util.UnstableApi
class StopReasonTest {
    private val away = Downloads.STOP_PROFILE_AWAY

    @Test fun aDownloadRunsOnlyWhileItsProfileIsOpen() {
        val held = setOf("mine")
        assertEquals(listOf("mine" to Download.STOP_REASON_NONE, "theirs" to away), stopReasons(listOf("mine", "theirs"), held::contains))
    }

    @Test fun everyDownloadWaitsWhileNoProfileIsOpen() {
        assertEquals(listOf("mine" to away, "theirs" to away), stopReasons(listOf("mine", "theirs"), null))
    }
}
