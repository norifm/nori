package dev.nori.music.app

import android.app.Application
import dev.nori.music.Nori

class NoriApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // On, a list's animateScrollToItem skips its item animator for the whole scroll, and unless the scroll
        // ends with a jump, the animator keeps the rows where they were before it: the next drag slid every
        // row back across the distance scrolled (the queue following the song playing, then scrolled up).
        @OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
        androidx.compose.foundation.ComposeFoundationFlags.isSkipItemPlacementAnimationFixEnabled = false
        dev.nori.music.app.ui.Say.use(resources)
        dev.nori.music.net.Failures.use(resources)
        // The car's tree names the mixes as the app does.
        dev.nori.music.playback.CarWords.mix = { dev.nori.music.app.ui.Say.current.mixName(it) }
        // Loading the native core and opening SQLite overlaps with the activity being created instead of preceding it.
        val nori = Nori.get(this)
        val localized = dev.nori.music.AppLanguage.localized(this, resources.configuration, nori.settings.value.language)
        dev.nori.music.app.ui.Say.use(localized.resources)
        dev.nori.music.net.Failures.use(localized.resources)
        // Only a release build installs a release over itself: a debug build is the same app signed and
        // built differently, and the perf build another app, so both only say a newer version is out.
        nori.updates.configure(BuildConfig.VERSION_NAME, installs = BuildConfig.BUILD_TYPE in setOf("release", "nightly"))
        // Then the AutoEQ list, if the core says it is due (one request on Wi-Fi, once a month at most), and
        // whether there is a newer release (once a day at most, unless switched off).
        // The app's log is kept on the disk for a report of a problem (Settings > About), from here on.
        Thread { dev.nori.music.Report.start(this); nori.warmUp(); forgetCoil(); if (!BuildConfig.STORE) nori.updates.checkIfDue(); kotlinx.coroutines.runBlocking { nori.keepAutoEqList() } }.start()
    }

    /** A new locale changes the words, read again from the resources (fractions follow it by themselves: "12,4 MB"). */
    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        val lang = runCatching { Nori.get(this).settings.value.language }.getOrDefault(dev.nori.music.ffi.settings.Language.SYSTEM)
        val localized = dev.nori.music.AppLanguage.localized(this, newConfig, lang)
        dev.nori.music.app.ui.Say.use(localized.resources)
        dev.nori.music.net.Failures.use(localized.resources)
    }

    /**
     * Covers were kept by Coil, in its own format, before the core fetched and kept them
     * (dev.nori.music.data.CoverLoader, in a directory of its own): nothing reads that directory now, so
     * it goes, once.
     */
    private fun forgetCoil() {
        val old = cacheDir.resolve("covers")
        if (old.exists()) old.deleteRecursively()
    }
}
