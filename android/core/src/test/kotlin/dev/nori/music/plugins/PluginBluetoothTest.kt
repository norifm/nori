package dev.nori.music.plugins

import org.junit.Assert.assertEquals
import org.junit.Test

class PluginBluetoothTest {
    @Test fun servicesReadDuringDiscoveryAreNoneRatherThanAThrow() {
        val discovering = mutableListOf("180f", "180a")
        val read = { discovering.map { s -> s.also { if (discovering.size < 3) discovering += "1812" } } }
        assertEquals(emptyList<String>(), PluginBluetooth.servicesOf(read))
        assertEquals(listOf("180f"), PluginBluetooth.servicesOf { listOf("180f") })
        assertEquals(emptyList<String>(), PluginBluetooth.servicesOf { null })
    }
}
