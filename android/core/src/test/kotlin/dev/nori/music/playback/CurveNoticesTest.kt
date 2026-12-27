package dev.nori.music.playback

import dev.nori.music.ffi.devices.CurveNotice
import dev.nori.music.ffi.model.AutoEqEntry
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.fail
import org.junit.Test

class CurveNoticesTest {
    private val lock = Mutex()
    private val notices = CurveNotices(lock)
    private val offer = CurveNotice.Offer("Bluetooth: A", AutoEqEntry("A", "", "", "", ""))

    private suspend fun show() = lock.withLock {
        notices.publish(offer)
        checkNotNull(notices.pending.value)
    }

    @Test fun anAnswerWaitingBehindAnotherArrivalCannotChangeItsSound() = runBlocking {
        val old = show()
        val answer = lock.withLock {
            // The snackbar finishes while the new output owns the lock, before Compose cancels it.
            notices.consume(old)
            val waiting = launch(start = CoroutineStart.UNDISPATCHED) {
                notices.answer(old) { fail("Applied the old device's curve") }
            }
            notices.publish(null) // This output has no offer of its own.
            waiting
        }
        answer.join()
        assertNull(notices.current)
    }

    @Test fun reconnectingWithTheSameOfferKeepsTheNewSnackbarAndItsAction() = runBlocking {
        val old = show()
        lock.withLock { notices.publish(null) }
        val fresh = show()
        assertNotEquals(old, fresh)
        notices.consume(old)
        notices.answer(old) { fail("Answered the new offer with the old snackbar") }
        assertSame(fresh, notices.pending.value)

        notices.consume(fresh)
        assertNull(notices.pending.value)
        assertSame(fresh, notices.current)
        var accepted: CurveNotice? = null
        notices.answer(fresh) { accepted = it }
        assertSame(offer, accepted)
        notices.answer(fresh) { fail("Answered the same notice twice") }
    }
}
