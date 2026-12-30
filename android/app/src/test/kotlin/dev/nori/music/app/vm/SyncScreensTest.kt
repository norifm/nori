package dev.nori.music.app.vm

import dev.nori.music.app.ui.atMost
import dev.nori.music.ffi.sync.Confirmation
import dev.nori.music.ffi.sync.PairSide
import dev.nori.music.ffi.sync.PairingRefused
import dev.nori.music.ffi.sync.PairingView
import dev.nori.music.ffi.sync.Refusal
import dev.nori.music.ffi.sync.SyncEvent
import dev.nori.music.ffi.sync.SyncState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the pairing and Your devices screens make of where the core's sync stands. */
class SyncScreensTest {
    private val code = PairingView.Code("nori://pair#v=1", "K7M-2QX-9HD")

    @Test fun `the new device keeps its code after a key it waits on`() {
        for (reason in listOf(PairingRefused.Tampered, PairingRefused.Spent)) {
            assertEquals(PairStep.Code(code.link, code.short, reason), pairStep(PairingView.Refused(reason), PairRole.SHOWS, code))
        }
    }

    @Test fun `a code that ran out offers a new one only on the device that showed it`() {
        assertEquals(PairStep.RanOut, pairStep(PairingView.Refused(PairingRefused.Expired), PairRole.SHOWS, code))
        assertEquals(PairStep.Refused(PairingRefused.Expired), pairStep(PairingView.Refused(PairingRefused.Expired), PairRole.TAKES, null))
    }

    @Test fun `every other step is the core's`() {
        val c = Confirmation("MacBook", 3u, 1u, listOf("a", "b", "c"), true)
        val table = listOf(
            PairingView.Idle to PairStep.Idle,
            PairingView.Starting to PairStep.Starting,
            code to PairStep.Code(code.link, "K7M-2QX-9HD"),
            PairingView.Code("nori://pair#v=1", null) to PairStep.Code("nori://pair#v=1"),
            PairingView.Merging(PairSide.TAKE) to PairStep.Merging,
            PairingView.Merge("MacBook", listOf("a", "b", "c"), PairSide.TAKE) to PairStep.Join("MacBook", listOf("a", "b", "c"), mergeGroups = true),
            PairingView.Join("MacBook", listOf("a", "b", "c")) to PairStep.Join("MacBook", listOf("a", "b", "c")),
            PairingView.Waiting("MacBook", PairSide.SHOW) to PairStep.Waiting("MacBook"),
            PairingView.Confirm(c) to PairStep.Confirm(c),
            PairingView.Paired to PairStep.Paired,
            PairingView.Sent to PairStep.Sent,
            PairingView.Refused(PairingRefused.Gone) to PairStep.Refused(PairingRefused.Gone),
            PairingView.Refused(PairingRefused.NoDevice("https://sync.example")) to PairStep.Refused(PairingRefused.NoDevice("https://sync.example")),
            PairingView.Refused(PairingRefused.Server(Refusal.DAILY_WALL)) to PairStep.Refused(PairingRefused.Server(Refusal.DAILY_WALL)),
        )
        for ((view, step) in table) assertEquals(step, pairStep(view, PairRole.TAKES, code))
        // A refusal the shown code cannot outlive stays a refusal on the new device too.
        assertEquals(PairStep.Refused(PairingRefused.SyncOff), pairStep(PairingView.Refused(PairingRefused.SyncOff), PairRole.SHOWS, code))
    }

    @Test fun `a screen opened later takes up the pairing under way`() {
        val c = Confirmation("MacBook", 3u, null, listOf("a", "b", "c"), false)
        assertEquals(PairRole.SHOWS, pairRole(code))
        assertEquals(PairRole.TAKES, pairRole(PairingView.Confirm(c)))
        assertEquals(PairRole.SHOWS, pairRole(PairingView.Join("MacBook", c.words)))
        assertEquals(PairRole.SHOWS, pairRole(PairingView.Waiting("MacBook", PairSide.SHOW)))
        assertEquals(PairRole.TAKES, pairRole(PairingView.Waiting("Pixel", PairSide.TAKE)))
        for (view in listOf(PairingView.Idle, PairingView.Starting, PairingView.Sent, PairingView.Paired, PairingView.Refused(PairingRefused.Gone))) {
            assertEquals(null, pairRole(view))
        }
    }

    @Test fun `a device in no group or without profiles shows its code at once`() {
        val alone = SyncView(read = true, on = true, state = SyncState.Idle)
        assertTrue(showsCodeAtOnce(alone, 1))
        assertFalse("paired", showsCodeAtOnce(alone.copy(inGroup = true), 1))
        assertTrue("paired without profiles", showsCodeAtOnce(alone.copy(inGroup = true), 0))
        assertTrue("finding its group by an auth key", showsCodeAtOnce(alone.copy(state = SyncState.Offline(0)), 1))
        // Off, the core cannot tell whether this device is paired, and pairing is refused anyway.
        assertFalse("sync off", showsCodeAtOnce(alone.copy(on = false), 1))
    }

    @Test fun `only a profile that syncs asks about the other devices`() {
        val paired = SyncView(state = SyncState.Connected, inGroup = true, synced = setOf("a"))
        assertTrue(syncOffAsks("a", paired))
        assertFalse(syncOffAsks("b", paired))
        assertFalse("not paired", syncOffAsks("a", paired.copy(inGroup = false)))
        // Offline is still paired: the profile syncs once the connection is back.
        assertTrue(syncOffAsks("a", paired.copy(state = SyncState.Offline(0))))
    }

    @Test fun `a device name is cut between characters, never inside an emoji`() {
        assertEquals("Kitchen", "Kitchen".atMost(64))
        assertEquals("a".repeat(63) + "🎧", ("a".repeat(63) + "🎧🎧").atMost(64))
    }

    @Test fun `install is offered for a plugin with a repo to fetch it from`() {
        val fromRepo = dev.nori.music.ffi.sync.NeededPlugin("yt", "https://repo.example", "k")
        val fromFile = dev.nori.music.ffi.sync.NeededPlugin("mine", null, null)
        assertTrue(installOffered(listOf(fromFile, fromRepo)))
        assertFalse("nothing to fetch", installOffered(listOf(fromFile)))
        assertFalse(installOffered(emptyList()))
    }

    @Test fun `a refusal shows where sync stands, being unpaired stands until closed, the rest as the app's notice`() {
        assertTrue(told(SyncEvent.NewDevice("MacBook")))
        assertTrue(told(SyncEvent.UpdateOther("MacBook")))
        assertTrue(told(SyncEvent.UpdateThis))
        assertTrue(told(SyncEvent.DeviceLeft("MacBook")))
        assertFalse(told(SyncEvent.Refused(Refusal.LIMIT)))
        assertFalse(told(SyncEvent.Unpaired("MacBook")))
    }
}
