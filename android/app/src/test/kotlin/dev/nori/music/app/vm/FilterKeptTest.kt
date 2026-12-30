package dev.nori.music.app.vm

import dev.nori.music.ffi.library.LibraryFilter
import org.junit.Assert.assertEquals
import org.junit.Test

class FilterKeptTest {
    @Test fun `a list's filter comes back as it was`() {
        val filter = LibraryFilter("Jazz", 1960u, 1969u, null, "Calm", false, "EP", "")
        assertEquals(filter, filterFrom(filterKept(filter)))
    }
}
