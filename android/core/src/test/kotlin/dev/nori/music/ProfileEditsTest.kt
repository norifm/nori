package dev.nori.music

import dev.nori.music.ffi.settings.ServerList
import dev.nori.music.settings.editedProfile
import dev.nori.music.settings.newServer
import org.junit.Assert.assertEquals
import org.junit.Test

class ProfileEditsTest {
    @Test fun aRenameChangesOnlyTheNameEvenWhenTheDialogWasAlreadyOpen() {
        val row = newServer("a").copy(name = "Home")
        val current = row.copy(syncOff = true, musicFolderIds = listOf("classical"))
        val other = newServer("b")
        val list = ServerList(listOf(current, other), other.id)
        val edited = list.editedProfile(row.id) { it.copy(name = "Studio") }
        assertEquals(current.copy(name = "Studio"), edited.servers.first())
        assertEquals(other, edited.servers.last())
        assertEquals(other.id, edited.activeServerId)

        val deleted = ServerList(listOf(other), other.id)
        assertEquals(deleted, deleted.editedProfile(row.id) { error("the profile was removed") })
    }
}
