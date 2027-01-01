package dev.nori.music.app

import android.app.Application
import dev.nori.music.Nori
import dev.nori.music.logged

class NoriApp : Application() {
    override fun onCreate() {
        super.onCreate()
        dev.nori.music.ffi.model.setAppVersion(BuildConfig.VERSION_NAME)
        dev.nori.music.data.CoverLoader.trackActivities(this)
        dev.nori.music.app.ui.Say.use(resources)
        dev.nori.music.net.Failures.use(resources)
        // The car's tree names the mixes as the app does.
        dev.nori.music.playback.CarWords.mix = { dev.nori.music.app.ui.Say.current.mixName(it) }
        dev.nori.music.playback.PlaybackService.onTaskRemoved = KeptUi::drop
        dev.nori.music.plugins.PluginHost.usb = ::pluginUsb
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
        // Each step on its own: one that throws is logged, instead of ending the app at every start.
        Thread {
            logged("report log") { dev.nori.music.Report.start(this) }
            logged("warm up") { nori.warmUp() }
            logged("old covers") { forgetCoil() }
            logged("update check") { if (!BuildConfig.STORE) nori.updates.checkIfDue() }
            logged("autoeq list") { kotlinx.coroutines.runBlocking { nori.keepAutoEqList() } }
        }.start()
    }

    /** A new locale changes the words, read again from the resources (fractions follow it by themselves: "12,4 MB"). */
    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        logged("language") { Nori.get(this).configurationChanged(newConfig) }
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
