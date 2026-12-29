package dev.nori.music.playback

import android.content.Context
import android.net.ConnectivityManager
import dalvik.annotation.optimization.CriticalNative
import dev.nori.music.Nori
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.settings.server

/** The socket uses native networking, so apply the profile's network restrictions before opening it. */
internal fun Nori.receiverProfile(context: Context): SavedServer? {
    val prefs = settings.effective.value
    val profile = prefs.server ?: return null
    if (profile.kind !is ServerKind.Plugin || prefs.offlineMode || remotes.isGuest()) return null
    val network = context.getSystemService(ConnectivityManager::class.java)
    return profile.takeIf { network.activeNetwork != null && (!it.wifiOnly || !network.isActiveNetworkMetered) }
}

/** Before Media3 has a player, avoid offering an old offline queue for a running receiver. */
internal fun Nori.receiverExpected(context: Context): Boolean {
    val kind = receiverProfile(context)?.kind as? ServerKind.Plugin ?: return false
    return plugins.providers.value.any { it.kind == kind } &&
        plugins.cards.value.any { it.id == kind.id && it.enabled && it.stopped == null && "receiver" in it.points }
}

/** The active provider's controls. The engine still owns the transport and audio output. */
internal object ReceiverJni {
    init { System.loadLibrary("norimusic") }

    @JvmStatic external fun open(h: Long, core: Long, key: String, name: String, target: Boolean): Boolean
    @JvmStatic external fun close(h: Long)
    @JvmStatic external fun reconfigure(h: Long)
    @JvmStatic @CriticalNative external fun casting(h: Long, target: Boolean)
    @JvmStatic external fun play(h: Long, items: Array<String>, start: Int, shuffle: Boolean)
    @JvmStatic external fun enqueue(h: Long, items: Array<String>, next: Boolean)
    @JvmStatic @CriticalNative external fun shuffle(h: Long, on: Boolean)
    @JvmStatic @CriticalNative external fun repeat(h: Long, mode: Int)
    @JvmStatic @CriticalNative external fun clear(h: Long)
    @JvmStatic @CriticalNative external fun remove(h: Long, index: Int)
    @JvmStatic @CriticalNative external fun move(h: Long, from: Int, to: Int)
    @JvmStatic @CriticalNative external fun skip(h: Long, next: Boolean): Long
    @JvmStatic @CriticalNative external fun seek(h: Long, ms: Long)
    @JvmStatic external fun sequences(h: Long): LongArray?
}
