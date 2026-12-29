package dev.nori.music.downloads

import androidx.media3.exoplayer.offline.Download
import org.junit.Assert.assertEquals
import org.junit.Test

@androidx.media3.common.util.UnstableApi
class FeedTest {
    @Test fun aLibraryIsHandedOverALittleAtATimeInOrder() {
        var held = 0
        val feed = Feed<Int>(NetworkNeed(), most = 4, low = 2) { (1..held).asSequence().map { it.toString() } }
        fun next(count: Int): List<Int> {
            held = count
            return feed.next().also(feed::made)
        }
        feed.add((1..9).toList())
        assertEquals(listOf(1, 2, 3, 4), next(0))
        assertEquals("enough are with media3", emptyList<Int>(), next(3))
        assertEquals("topped up before it runs dry", listOf(5, 6), next(2))
        assertEquals("only those that still waited", listOf(8), feed.drop(listOf(5, 8, 42)))
        feed.add(listOf(7, 10))
        assertEquals("asked for twice, handed over once", listOf(7, 9, 10), next(1))
        assertEquals(emptyList<Int>(), next(0))
    }

    @Test fun aRefillCountsUntilMedia3ReportsIt() {
        val needs = NetworkNeed()
        val active = mutableListOf("old1", "old2")
        val feed = Feed<String>(needs, most = 4, low = 2) { active.asSequence() }
        feed.add(listOf("a", "b", "c", "d", "e"))
        val refill = feed.next()
        assertEquals(listOf("a", "b"), refill)
        feed.made(refill)
        refill.forEach(needs::added)
        assertEquals("same turn, no callbacks yet", emptyList<String>(), feed.next())
        assertEquals("still waiting and cancellable", listOf("c"), feed.drop(listOf("c")))

        active.remove("old1")
        assertEquals("one earlier song removed before the callbacks", emptyList<String>(), feed.next())
        active.addAll(refill)
        refill.forEach(needs::said)
        assertEquals("both additions now reported", emptyList<String>(), feed.next())
        active.remove("old2")
        assertEquals("last earlier song removed, refill again", listOf("d", "e"), feed.next())
    }

    @Test fun restoredSongsReserveSpaceBeforeMedia3ReportsTheirResume() {
        val needs = NetworkNeed()
        val active = mutableSetOf<String>()
        val feed = Feed<Int>(needs) { active.asSequence() }
        val restored = (1..100).map { "saved-$it" }
        needs.claim(stopReasons(restored) { true })
        feed.add((1..100).toList())
        assertEquals(true, needs.busy(listOf(Download.STATE_STOPPED)))
        assertEquals("all resumes pending", emptyList<Int>(), feed.next())

        active.addAll(restored)
        for (name in restored) feed.changed(name, false, Download.STOP_REASON_NONE) {}
        val started = mutableListOf<Int>()
        fun refill() { started += feed.next() }
        for (name in restored) {
            active.remove(name)
            feed.changed(name, false, Downloads.STOP_PROFILE_AWAY, ::refill)
        }
        assertEquals("late stops from the previous opening", emptyList<Int>(), started)
        active.addAll(restored)
        for (name in restored.take(50)) {
            active.remove(name)
            feed.changed(name, true, Download.STOP_REASON_NONE, ::refill)
        }
        assertEquals("each active resume counts once", (1..50).toList(), started)
    }

    @Test fun aSwitchDropsClaimsButKeepsUnacknowledgedAdditions() {
        val needs = NetworkNeed()
        needs.claim(stopReasons(listOf("old", "shared")) { true })
        needs.added("shared")
        assertEquals(2, needs.held(sequenceOf("shared")))
        needs.claim(stopReasons(listOf("old", "shared")) { false })
        assertEquals(1, needs.held(emptySequence()))
        needs.said("shared")
        assertEquals(false, needs.busy(listOf(Download.STATE_STOPPED)))
    }

    @Test fun aRetryAlreadyInMedia3TakesOneSlot() {
        val needs = NetworkNeed()
        val feed = Feed<Int>(needs, most = 4, low = 2) { sequenceOf("active") }
        needs.added("active")
        needs.added("new")
        feed.add(listOf(1, 2, 3))
        assertEquals(listOf(1, 2), feed.next())
        assertEquals("the builders still hold their slots", emptyList<Int>(), feed.next())
    }

    @Test fun theNewProfileStartsWhenThePreviousDownloadsStopOrFinish() {
        for (terminal in listOf(false, true)) {
            val needs = NetworkNeed()
            val active = mutableSetOf<String>()
            val feed = Feed<String>(needs, most = 4, low = 2) { active.asSequence() }
            feed.add(listOf("a", "b", "c", "d", "old waiting"))
            val old = feed.next()
            feed.made(old)
            old.forEach(needs::added)
            feed.reset()
            feed.add(listOf("new"))
            assertEquals(emptyList<String>(), feed.next())

            val started = mutableListOf<String>()
            fun refill() { started += feed.next() }
            for (name in old) {
                active += name
                feed.changed(name, false, Download.STOP_REASON_NONE, ::refill)
            }
            assertEquals("still held by media3", emptyList<String>(), started)
            for (name in old) {
                active -= name
                feed.changed(name, terminal, if (terminal) Download.STOP_REASON_NONE else Downloads.STOP_PROFILE_AWAY, ::refill)
            }
            assertEquals("no further event on the new profile", listOf("new"), started)
        }
    }

    @Test fun aLaterSubmissionCannotPassAnUnfinishedBuilder() {
        val feed = Feed<Int>(NetworkNeed(), most = 4, low = 2) { emptySequence() }
        feed.add(listOf(1))
        val first = feed.next()
        feed.add(listOf(2, 3))
        assertEquals(emptyList<Int>(), feed.next())
        assertEquals(listOf(2), feed.drop(listOf(2)))
        feed.made(first)
        assertEquals(listOf(3), feed.next())
    }

    @Test fun changingProfilesReleasesUnfinishedBuilders() {
        val feed = Feed<Int>(NetworkNeed(), most = 4, low = 2) { emptySequence() }
        feed.add((1..5).toList())
        assertEquals(listOf(1, 2, 3, 4), feed.next())
        feed.add(listOf(1))
        assertEquals("already being made", emptyList<Int>(), feed.drop(listOf(1)))
        feed.reset()
        feed.add(listOf(1))
        assertEquals("same key, different profile", listOf(1), feed.next())
    }

    @Test fun nothingIsLeftOnceCleared() {
        val feed = Feed<Int>(NetworkNeed()) { emptySequence() }
        feed.add((1..500).toList())
        feed.clear()
        assertEquals(emptyList<Int>(), feed.next())
    }
}
