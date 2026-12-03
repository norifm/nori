package dev.nori.music

import dev.nori.music.ffi.settings.Language
import org.junit.Assert.assertEquals
import org.junit.Test

class AppLanguageTest {
    @Test fun theSettingIsResolvedAgainstThePhonesFirstLanguage() {
        val asked = mutableListOf<Pair<Language, String>>()
        val resolve = { language: Language, phone: String -> asked += language to phone; "es" }
        assertEquals("es", AppLanguage.tagOf(Language.SPANISH, "pl-PL", "en-US", resolve))
        assertEquals("es", AppLanguage.tagOf(Language.SYSTEM, null, "en-US", resolve))
        assertEquals(listOf(Language.SPANISH to "pl-PL", Language.SYSTEM to "en-US"), asked)
    }
}
