package dev.nori.music.app.ui

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Compose throws, and the app goes down, when two items of one lazy list share a key (#264: a server that
 * listed one album twice on an artist's page). The lists key their items through [uniqueKeys]; the app has
 * no Compose UI tests on the JVM, so the rest reads the sources: no file of the package reaches androidx's
 * own `items` with a key.
 */
class UniqueKeysTest {
    private val ui = listOf(File("src/main/kotlin/dev/nori/music/app/ui"), File("android/app/src/main/kotlin/dev/nori/music/app/ui")).first { it.isDirectory }

    @Test
    fun aRepeatedKeyIsMadeUnique() {
        val keys = uniqueKeys(listOf("a", "b", "a", 7, "a", 7))
        assertEquals(keys.size, keys.toSet().size)
        assertEquals(listOf("a", "b", "a\u001e2", 7, "a\u001e3", "7\u001e2"), keys)
    }

    @Test
    fun noListImportsTheUnkeyedItems() {
        val imports = Regex("""^import androidx\.compose\.foundation\.lazy\.(grid\.)?items(Indexed)?\b""", RegexOption.MULTILINE)
        val found = ui.walkTopDown().filter { it.isFile && it.extension == "kt" }.filter { imports.containsMatchIn(it.readText()) }.map { it.name }.toList()
        assertTrue("these import androidx's items, whose repeated keys crash the app; use the package's: $found", found.isEmpty())
    }

    /** The scopes' own `items(count, key = ...)` are members, which the package's can't stand in for: [keyedItems]. */
    @Test
    fun noCountedListKeysThroughTheScopesOwnItems() {
        val counted = Regex("""(?<![\w.])items\(\s*[\w.]+\.(size|count)\b[^)]*key\s*=""")
        val found = ui.walkTopDown().filter { it.isFile && it.extension == "kt" && it.name != "UniqueKeys.kt" }.flatMap { f ->
            f.readLines().withIndex().filter { counted.containsMatchIn(it.value) }.map { "${f.name}:${it.index + 1}" }
        }.toList()
        assertTrue("use keyedItems: $found", found.isEmpty())
    }
}
