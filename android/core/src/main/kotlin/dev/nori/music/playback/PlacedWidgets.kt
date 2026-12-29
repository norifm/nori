package dev.nori.music.playback

import android.appwidget.AppWidgetManager
import android.content.Context

/**
 * The providers with home-screen widgets placed. Each handles all its instances in one announcement.
 * Asked of the system the first time it matters in a process, then kept by the widgets' own enabling
 * and disabling. Main thread.
 */
class PlacedWidgets internal constructor(private val read: () -> Set<String>) {
    constructor(context: Context) : this({ placedProviders(context) })

    private var known: Set<String>? = null

    /** The service's announcement while it runs, so a widget just placed is told the song at once. */
    var onPlaced: (() -> Unit)? = null

    internal val providers: Set<String> get() = known ?: read().also { known = it }

    /** A kind of widget was placed for the first time. */
    fun enabled(provider: String) {
        known = providers + provider
        onPlaced?.invoke()
    }

    /** A kind of widget lost its last one; one of another kind may still be placed. */
    fun disabled(provider: String) { known = known?.minus(provider) }
}

private fun placedProviders(context: Context): Set<String> {
    // Null where the device has no home-screen widgets (a car's own screen).
    val manager = AppWidgetManager.getInstance(context) ?: return emptySet()
    return manager.getInstalledProvidersForPackage(context.packageName, null).mapNotNullTo(mutableSetOf()) { info ->
        if (manager.getAppWidgetIds(info.provider).isEmpty()) null else info.provider.className
    }
}
