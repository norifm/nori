package dev.nori.music.data

import org.junit.Assert.assertEquals
import org.junit.Test

class CoverMemoryTest {
    // A 128 MiB memory class and a widget drawing 512 px square JPEGs in RGB_565.
    private val memory = object : CoverMemory<Int>((128 * 1024 * 1024 * 0.15).toInt(), 0.25) {
        override fun sizeOf(key: Long, value: Int): Int = value
    }
    private val coverBytes = 512 * 512 * 2

    @Test fun widgetCoversStayWithinTheHiddenBudgetUntilReopening() {
        for (id in 1L..12L) memory.put(id, coverBytes)
        memory.show(false)
        memory.runningLow()
        assertEquals(9 * coverBytes, memory.size())

        for (id in 13L..24L) memory.put(id, coverBytes)
        assertEquals((16L..24L).toList(), memory.snapshot().keys.toList())

        memory.show(true)
        memory.put(25L, coverBytes)
        assertEquals(10 * coverBytes, memory.size())
    }

    @Test fun aLoaderStartedHiddenGetsItsFullBudgetBack() {
        memory.show(false)
        for (id in 1L..5L) memory.put(id, 2 * coverBytes)
        assertEquals(8 * coverBytes, memory.size())

        memory.show(true)
        for (id in 6L..45L) memory.put(id, coverBytes)
        assertEquals(38 * coverBytes, memory.size())
        memory.runningLow()
        assertEquals(19 * coverBytes, memory.size())
        memory.show(false)
        assertEquals(9 * coverBytes, memory.size())
    }
}
