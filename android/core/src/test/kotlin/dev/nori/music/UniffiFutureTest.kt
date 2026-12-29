package dev.nori.music

import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.Continuation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.UNIFFI_RUST_FUTURE_COMPLETE
import uniffi.UNIFFI_RUST_FUTURE_PENDING
import uniffi.uniffiAwaitFuture
import uniffi.uniffiContinuationResume

/**
 * Lifetime guarantees of [uniffiAwaitFuture]: a Rust future's handle must never be passed to `cancel`
 * after `free` has released it, nor freed more than once.
 */
class UniffiFutureTest {
    /**
     * When `poll` throws synchronously (a UniFFI error like `BackupException`), `suspendCancellableCoroutine`
     * must detach its continuation rather than leaving `invokeOnCancellation` armed on the enclosing job to
     * call `cancel` after `finally` already freed the handle.
     */
    @Test
    fun syncPollErrorNeverCancelsAfterFree() = runBlocking {
        val freed = AtomicBoolean(false)
        val freedCount = AtomicInteger(0)
        val cancelAfterFree = AtomicBoolean(false)

        val thrown = runCatching {
            withContext(Dispatchers.Default) {
                uniffiAwaitFuture(
                    rustFuture = 1L,
                    poll = { _, _ -> throw IllegalStateException("not a backup") },
                    cancel = { if (freed.get()) cancelAfterFree.set(true) },
                    free = {
                        freed.set(true)
                        freedCount.incrementAndGet()
                    },
                )
            }
        }.exceptionOrNull()

        assertTrue("the error from poll must reach the caller", thrown is IllegalStateException)
        assertEquals("not a backup", thrown?.message)
        assertFalse("cancel must never run after free", cancelAfterFree.get())
        assertEquals("free must run once", 1, freedCount.get())
    }

    /**
     * Cancelling an awaiting coroutine from another thread while a waker may also resume it must serialize
     * `cancel` before `free` and run `free` once.
     */
    @Test(timeout = 60_000)
    fun concurrentCancelAndWakeNeverTouchFreedHandle() = runBlocking {
        repeat(400) { iter ->
            val freed = AtomicBoolean(false)
            val freedCount = AtomicInteger(0)
            val cancelCount = AtomicInteger(0)
            val cancelAfterFree = AtomicBoolean(false)
            val inCancel = AtomicBoolean(false)
            val freeDuringCancel = AtomicBoolean(false)
            val stored = AtomicReference<Continuation<Boolean>?>(null)

            // Return to the test only when the first poll has actually stored its waker.
            val job = launch(Dispatchers.Default, start = CoroutineStart.UNDISPATCHED) {
                uniffiAwaitFuture(
                    rustFuture = iter.toLong() + 1L,
                    poll = { _, cont ->
                        check(stored.compareAndSet(null, cont)) { "polled again without a wake" }
                        UNIFFI_RUST_FUTURE_PENDING
                    },
                    cancel = {
                        inCancel.set(true)
                        if (freed.get()) cancelAfterFree.set(true)
                        cancelCount.incrementAndGet()
                        // Simulate Rust's scheduler.cancel() resuming a stored continuation.
                        stored.getAndSet(null)?.let { uniffiContinuationResume(it) }
                        inCancel.set(false)
                    },
                    free = {
                        if (inCancel.get()) freeDuringCancel.set(true)
                        freed.set(true)
                        freedCount.incrementAndGet()
                    },
                )
            }

            // In half the cases the waker has already taken the continuation when cancel starts.
            // In the others cancel itself wakes the suspended call.
            val waker = if (iter % 2 == 0) {
                val cont = checkNotNull(stored.getAndSet(null))
                launch(Dispatchers.Default) { uniffiContinuationResume(cont) }
            } else {
                null
            }
            job.cancel(CancellationException("cancelled"))
            job.join()
            waker?.join()

            assertFalse("iter $iter: cancel ran after free", cancelAfterFree.get())
            assertFalse("iter $iter: free ran while cancel was in flight", freeDuringCancel.get())
            assertEquals("iter $iter: cancel the pending call exactly once", 1, cancelCount.get())
            assertEquals("iter $iter: free must run once", 1, freedCount.get())
        }
    }

    /** A future that suspends, wakes and completes runs `free` once and never `cancel`. */
    @Test(timeout = 60_000)
    fun pendingThenReadyFreesOnceWithoutCancel() = runBlocking {
        val events = mutableListOf<String>()
        var stored: Continuation<Boolean>? = null

        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            uniffiAwaitFuture(
                rustFuture = 42L,
                poll = { handle, c ->
                    events += "poll $handle"
                    if (stored == null) {
                        stored = c
                        UNIFFI_RUST_FUTURE_PENDING
                    } else {
                        UNIFFI_RUST_FUTURE_COMPLETE
                    }
                },
                cancel = { events += "cancel $it" },
                free = { events += "free $it" },
            )
            events += "returned"
        }
        assertEquals(listOf("poll 42"), events)
        uniffiContinuationResume(checkNotNull(stored))
        job.join()

        assertEquals(listOf("poll 42", "poll 42", "free 42", "returned"), events)
    }
}
