package dev.nori.music.plugins

import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothProfile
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
    private fun watch() = PluginBluetooth.Watch({}, {}) { profile, proxy -> released.add(profile to proxy) }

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
