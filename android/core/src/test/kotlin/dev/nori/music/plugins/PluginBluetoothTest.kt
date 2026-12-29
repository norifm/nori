package dev.nori.music.plugins

import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothProfile
import dev.nori.music.ffi.plugins.BtDevice
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class PluginBluetoothTest {
    private class Profile : BluetoothProfile {
        val reads = LinkedBlockingQueue<Thread>()
        override fun getConnectedDevices(): List<BluetoothDevice> {
            reads.add(Thread.currentThread())
            return emptyList()
        }
        override fun getConnectionState(device: BluetoothDevice): Int = error("not queried")
        override fun getDevicesMatchingConnectionStates(states: IntArray): List<BluetoothDevice> = error("not queried")

        fun reader(): Thread = checkNotNull(reads.poll(2, TimeUnit.SECONDS))
    }

    private val released = mutableListOf<Pair<Int, BluetoothProfile>>()
    private val deliveryLock = Any()
    private val callbacks = LinkedBlockingQueue<String>()
    private fun watch() = PluginBluetooth.Watch(
        deliveryLock, { error("unexpected profile device") },
        { callbacks.add("connected ${it.id}") },
        { callbacks.add("disconnected $it") },
    ) { profile, proxy -> released.add(profile to proxy) }

    @Test fun metadataFromAStoppedWatchCannotUndoANewDisconnect() {
        val reading = LinkedBlockingQueue<Thread>()
        val resume = CountDownLatch(1)
        val readFinished = CountDownLatch(1)
        val stopped = watch()
        try {
            stopped.postConnected(BluetoothDevice.ACTION_UUID) {
                reading.add(Thread.currentThread())
                check(resume.await(5, TimeUnit.SECONDS))
                BtDevice("headset", "", emptyList(), null, null).also { readFinished.countDown() }
            }
            val worker = checkNotNull(reading.poll(2, TimeUnit.SECONDS))
            stopped.close()
            watch().use { active ->
                active.postDisconnected { "headset" }
                assertEquals("disconnected headset", callbacks.poll(2, TimeUnit.SECONDS))
                resume.countDown()
                worker.join(2000)
                assertFalse(worker.isAlive)
                assertEquals(0L, readFinished.count)
                assertTrue(callbacks.isEmpty())
            }
        } finally {
            resume.countDown()
            stopped.close()
        }
    }

    @Test fun stoppingTheWatchReleasesDisconnectedProfilesAndItsWorker() {
        val proxy = Profile()
        val worker = watch().use { watch ->
            watch.onServiceConnected(BluetoothProfile.HEADSET, proxy)
            val thread = proxy.reader()
            watch.onServiceDisconnected(BluetoothProfile.HEADSET)
            assertTrue(watch.available().isEmpty())
            watch.onServiceConnected(BluetoothProfile.HEADSET, proxy)
            assertSame(thread, proxy.reader())
            assertEquals(listOf(proxy), watch.available())
            watch.onServiceDisconnected(BluetoothProfile.HEADSET)
            thread
        }
        worker.join(2000)
        assertFalse("the Bluetooth worker outlived its watch", worker.isAlive)
        assertEquals(listOf(BluetoothProfile.HEADSET to proxy), released)
    }

    @Test fun lateProfileCallbacksCannotReplaceANewWatch() {
        val stopped = watch()
        stopped.close()
        val late = Profile()
        val current = Profile()
        watch().use { active ->
            active.onServiceConnected(BluetoothProfile.A2DP, current)
            current.reader()
            stopped.onServiceConnected(BluetoothProfile.A2DP, late)
            assertEquals(listOf(BluetoothProfile.A2DP to late), released)
            assertTrue(stopped.available().isEmpty())
            stopped.onServiceDisconnected(BluetoothProfile.A2DP)
            assertEquals(listOf(current), active.available())
        }
        assertEquals(listOf(BluetoothProfile.A2DP to late, BluetoothProfile.A2DP to current), released)
        assertTrue(late.reads.isEmpty())
    }

    @Test fun servicesReadDuringDiscoveryAreNoneRatherThanAThrow() {
        val discovering = mutableListOf("180f", "180a")
        val read = { discovering.map { s -> s.also { if (discovering.size < 3) discovering += "1812" } } }
        assertEquals(emptyList<String>(), PluginBluetooth.servicesOf(read))
        assertEquals(listOf("180f"), PluginBluetooth.servicesOf { listOf("180f") })
        assertEquals(emptyList<String>(), PluginBluetooth.servicesOf { null })
    }
}
