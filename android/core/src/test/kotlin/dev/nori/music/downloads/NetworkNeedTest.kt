package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download
import org.junit.Assert.assertEquals
import org.junit.Test

class NetworkNeedTest {
    @Test fun aDownloadNeedsTheNetworkFromTheMomentItIsAdded() {
        val needs = NetworkNeed()
        assertEquals(false, needs.busy(listOf(Download.STATE_COMPLETED, Download.STATE_STOPPED)))
        needs.added("song")
        assertEquals("before media3 says it", true, needs.busy(listOf(Download.STATE_COMPLETED)))
        needs.said("song")
        assertEquals(true, needs.busy(listOf(Download.STATE_COMPLETED, Download.STATE_QUEUED)))
        assertEquals(false, needs.busy(listOf(Download.STATE_COMPLETED, Download.STATE_FAILED)))
    }
}
