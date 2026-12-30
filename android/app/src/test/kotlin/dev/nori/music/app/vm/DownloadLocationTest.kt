package dev.nori.music.app.vm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DownloadLocationTest {
    private val tree = "content://com.android.externalstorage.documents/tree/primary%3AMusic%2Fnori"
    private val card = "/storage/1234-5678/Android/data/dev.nori.music/files"

    @Test
    fun folderPickerNeedsNoCardFromAndroid11() {
        assertFalse(canChooseDownloadLocation(30, null, ""))
        assertTrue(canChooseDownloadLocation(30, emptyMap(), ""))
        assertFalse(canChooseDownloadLocation(29, emptyMap(), ""))
        assertTrue(canChooseDownloadLocation(29, mapOf(card to "SD"), ""))
    }

    @Test
    fun previouslyChosenFoldersNeverBecomeExtraStorageModes() {
        val volumes = mapOf(tree to "Music › nori", card to "SD card", "content://previous" to "Download › Offline")
        assertEquals(listOf(SettingOption("This device", ""), SettingOption("SD card", card)), appStorageOptions(volumes, "This device"))
        assertEquals(listOf(SettingOption("This device", "")), appStorageOptions(mapOf(tree to "Music › nori"), "This device"))
        assertEquals("Music › nori", downloadLocationLabel(volumes, tree, "Internal", "Unavailable"))
    }

    @Test
    fun savedTreeShowsItsLabelOnceStorageIsKnown() {
        assertNull(downloadLocationLabel(null, tree, "Internal", "Unavailable"))
        assertEquals("Music/nori", downloadLocationLabel(mapOf(tree to "Music/nori"), tree, "Internal", "Unavailable"))
        assertEquals("Unavailable", downloadLocationLabel(emptyMap(), tree, "Internal", "Unavailable"))
        assertEquals("Internal", downloadLocationLabel(emptyMap(), "", "Internal", "Unavailable"))
    }

    @Test
    fun missingVolumeStillAllowsReturningToInternalStorage() {
        assertTrue(canChooseDownloadLocation(29, emptyMap(), card))
        assertTrue(canChooseDownloadLocation(30, emptyMap(), tree))
    }
}
