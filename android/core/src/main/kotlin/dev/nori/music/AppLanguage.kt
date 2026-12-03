package dev.nori.music

import android.content.Context
import android.content.res.Configuration
import android.content.res.Resources
import dev.nori.music.ffi.settings.Language

/**
 * The app's language for words said outside a screen: notifications, the car's tree and errors, widgets, a jam's
 * words. The setting ([language]) resolved against the phone's language by the core (`resolve_language`), made
 * anew only when either changes.
 */
class AppLanguage(private val app: Context, private val language: () -> Language) {
    private class Made(val language: Language, val phone: String?, val context: Context)

    @Volatile private var made: Made? = null

    /** [app] with resources in the app's language. */
    val context: Context get() {
        val lang = language()
        val phone = phoneTag(app.resources.configuration)
        made?.takeIf { it.language == lang && it.phone == phone }?.let { return it.context }
        return localized(app, app.resources.configuration, lang).also { made = Made(lang, phone, it) }
    }

    /** The words in the app's language. */
    val words: Resources get() = context.resources

    /** [base] (a service's own) with resources in the app's language: what media3 says for it (its buttons, its channel's name). */
    fun around(base: Context): Context = localized(base, base.resources.configuration, language())

    companion object {
        private fun phoneTag(config: Configuration): String? = config.locales.takeIf { !it.isEmpty }?.get(0)?.toLanguageTag()

        /**
         * The language tag the app speaks: [language] resolved by [resolve] (the core's `resolve_language`) against
         * the phone's first language, or the JVM's default when the phone lists none.
         */
        fun tagOf(language: Language, phone: String?, fallback: String, resolve: (Language, String) -> String): String =
            resolve(language, phone ?: fallback)

        /**
         * Context wrapping [base] with resources for [config] in the app's language, so Activity lookups stay
         * intact. A copy of [config]: as current as that one is.
         */
        fun localized(base: Context, config: Configuration, language: Language): Context {
            val tag = tagOf(language, phoneTag(config), java.util.Locale.getDefault().toLanguageTag()) { l, phone -> dev.nori.music.ffi.settings.resolveLanguage(l, phone) }
            val cfg = Configuration(config)
            cfg.setLocale(java.util.Locale.forLanguageTag(tag))
            val localized = base.createConfigurationContext(cfg)
            return object : android.content.ContextWrapper(base) {
                override fun getResources(): Resources = localized.resources
            }
        }
    }
}
