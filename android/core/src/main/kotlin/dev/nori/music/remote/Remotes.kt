package dev.nori.music.remote

import android.content.Context
import android.database.ContentObserver
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import com.google.common.util.concurrent.ListenableFuture
import com.google.common.util.concurrent.SettableFuture
import dev.nori.music.Nori
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.Mirror
import dev.nori.music.ffi.RelaySupport
import dev.nori.music.ffi.Remote
import dev.nori.music.ffi.RemoteMe
import dev.nori.music.ffi.RemotePlayer
import dev.nori.music.ffi.RemoteShown
import dev.nori.music.ffi.Sight
import dev.nori.music.ffi.remote.DeviceKind
import dev.nori.music.ffi.remote.Op
import dev.nori.music.settings.server
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.util.concurrent.Executors

/**
 * The core's remote control (nori-core remote.rs) for the profile in use. A [Remote] exists only while
 * remote control is switched on; otherwise every call here is a null check. The core decides everything;
 * this hands it the player, the system's mDNS and a thread.
 */
class Remotes(private val context: Context, private val nori: Nori) {
    private val _changes = MutableStateFlow(0L)

    /** Bumped whenever the devices or their states changed; screens read them again. */
    val changes: StateFlow<Long> = _changes.asStateFlow()

    private val _mirror = MutableStateFlow<Mirror?>(null)

    /**
     * The account's active device while it is another one (the core's `Remote::active`): the player, the
     * session and the notification show and control it instead of this phone. Null while this phone plays.
     */
    val mirror: StateFlow<Mirror?> = _mirror.asStateFlow()

    private val _relay = MutableStateFlow(RelaySupport.UNKNOWN)

    /** Whether the server relays: devices elsewhere only then. */
    val relay: StateFlow<RelaySupport> = _relay.asStateFlow()

    /** The playback service's player while it runs; ops go to it, starting the service when it is not. */
    @Volatile var service: RemotePlayer? = null

    /** The playback service's engine while it runs: its place is told to the remote. */
    @Volatile var engine: dev.nori.music.playback.EnginePlayer? = null

    private val main = Handler(Looper.getMainLooper())
    /** Calls into the core leave the main thread here, one at a time. */
    private val worker by lazy { Executors.newSingleThreadExecutor { Thread(it, "nori-remote-calls") } }
    private val discovery by lazy { NsdDiscovery(context) { remote } }
    @Volatile private var remote: Remote? = null
    private var client: Client? = null
    /** The playback service is up; set where it is said, read by the worker as it applies it. */
    @Volatile private var serving = false
    private var watching = false
    /** The app on screen, and the playback notification up with the screen on: either shows the mirrored device. */
    @Volatile private var appShown = false
    @Volatile private var notified = false
    @Volatile private var screenOn = true

    private val player = object : RemotePlayer {
        override fun apply(op: Op) {
            main.post { service?.apply(op) ?: nori.player.connected { service?.apply(op) } }
        }
    }

    private val shown = object : RemoteShown {
        override fun marksChanged() {
            main.post { nori.library.marksMoved() }
        }

        override fun changed() {
            _changes.update { it + 1 }
            work { mirrorNow(); relayNow() }
        }
    }

    /** Reads the mirrored device again (on the worker) and shows it; [then] once it is shown. */
    private fun mirrorNow(then: () -> Unit = {}) {
        val m = remote?.active()
        main.post { _mirror.value = m; then() }
    }

    /** Reads the relay again (on the worker) and shows it. */
    private fun relayNow() {
        val relay = remote?.relay() ?: RelaySupport.UNKNOWN
        main.post { _relay.value = relay }
    }

    /**
     * The volume keys while this phone is controllable: another device sees them move. Listened to only
     * while serving, through the system settings the volume steps are kept in.
     */
    private val volumeKeys = object : ContentObserver(main) {
        override fun onChange(selfChange: Boolean, uri: android.net.Uri?) {
            if (uri != null && uri.lastPathSegment?.startsWith("volume_") != true) return
            val r = remote ?: return
            val now = volumePercent(context)?.toUByte()
            // The core passes on only a volume that moved.
            work { r.volumeChanged(now) }
        }
    }
    private var keysWatched = false

    /** Whether the screen is on, while this device serves: with it off nothing shows anything here. */
    private val screen = object : android.content.BroadcastReceiver() {
        override fun onReceive(c: Context, intent: android.content.Intent) {
            screenOn = intent.action == android.content.Intent.ACTION_SCREEN_ON
            tellSight()
        }
    }
    private var screenWatched = false

    /** Other devices see what plugins here can cast to and the cast's volume; follows them from the first remote on. */
    private val followsPlugins by lazy {
        kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.Default).launch {
            // What reaches the remote is caught in [work].
            nori.plugins.castTargets.combine(nori.plugins.cast) { targets, _ -> targets }.collect { targets ->
                val r = remote ?: return@collect
                work {
                    r.outputsChanged(targets.map(::outputOf))
                    r.volumeChanged(volumePercent(context)?.toUByte())
                }
            }
        }
    }

    private fun outputOf(t: dev.nori.music.ffi.plugins.CastTarget) = dev.nori.music.ffi.remote.CastOutput(t.plugin, t.id, t.name, dev.nori.music.ffi.remote.OutputLook.valueOf(t.look.name))

    private fun work(f: () -> Unit) = worker.execute { runCatching(f).onFailure { dev.nori.music.NoriLog.w("remote: ${it.message}") } }

    /** The remote for the profile in use, built when asked for and switched on; null otherwise. Off the main thread. */
    /** Where the music plays (the core's `destination_of`), from [mirror] as last shown and this phone's plugin cast [cast]. */
    fun destination(cast: dev.nori.music.ffi.plugins.Cast?): dev.nori.music.ffi.Destination = dev.nori.music.ffi.destinationOf(
        mirror.value?.name, cast?.let { dev.nori.music.ffi.Casting(it.device, it.kind == dev.nori.music.ffi.plugins.CastKind.SINK) },
    )

    private fun current(): Remote? = synchronized(this) {
        if (!wanted()) {
            drop()
            return null
        }
        val c = nori.client
        if (remote == null || client !== c) {
            drop()
            val p = nori.settings.effective.value
            remote = Remote(c, RemoteMe(deviceName(context), DeviceKind.PHONE), player, shown, discovery)
            client = c
            if (serving) remote?.serve(p.remoteControl)
            if (watching) remote?.watch(true)
            if (sight() != Sight.SCREEN) remote?.sight(sight())
            if (appShown && p.remoteControl) remote?.discoverActive(true)
            // Built while music plays, it hears where the player is now, not at its next change.
            remote?.let { r -> engine?.remotePlayed(r, volumePercent(context)) }
            remote?.outputsChanged(nori.plugins.castTargets.value.map(::outputOf))
            followsPlugins
        }
        remote
    }

    /** Whether the settings ask for a remote: read on the main thread, which never waits for the rules ([wanted]). */
    private fun asked(): Boolean {
        val p = nori.settings.effective.value
        return p.server != null && p.remoteControl
    }

    /** Whether the profile in use asks for a remote at all (`ProfileRules.remote`). Off the main thread: the rules may wait for the plugins to open. */
    private fun wanted(): Boolean = asked() && nori.rules.remote

    private fun drop() {
        remote?.stop()
        remote = null
        client = null
        main.post { _mirror.value = null; _relay.value = RelaySupport.UNKNOWN }
    }

    /** Whether the playback service is up: the device is controllable then, while remote control is on. */
    fun serve(on: Boolean) {
        serving = on
        // Nothing built and nothing asked for: the worker thread is not started.
        if (remote == null && !asked()) return
        work {
            // As it stands when the worker gets to it: a later word said meanwhile is the one kept.
            val serves = serving && nori.settings.effective.value.remoteControl
            current()?.serve(serves)
            main.post { watchKeys(serves); watchScreen(serves) }
        }
    }

    private fun watchScreen(on: Boolean) {
        if (on == screenWatched) return
        screenWatched = on
        if (on) {
            screenOn = context.getSystemService(android.os.PowerManager::class.java).isInteractive
            val filter = android.content.IntentFilter(android.content.Intent.ACTION_SCREEN_ON).apply { addAction(android.content.Intent.ACTION_SCREEN_OFF) }
            androidx.core.content.ContextCompat.registerReceiver(context, screen, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
        } else {
            context.unregisterReceiver(screen)
            screenOn = true
        }
        tellSight()
    }

    private fun watchKeys(on: Boolean) {
        if (on == keysWatched) return
        keysWatched = on
        if (on) context.contentResolver.registerContentObserver(android.provider.Settings.System.CONTENT_URI, true, volumeKeys)
        else context.contentResolver.unregisterContentObserver(volumeKeys)
    }

    /** Whether the app is on screen; see [sight]. Main thread. */
    fun appShown(on: Boolean) {
        appShown = on
        if (remote == null && (!on || !asked())) return
        work {
            val r = if (on) current() else remote
            r?.sight(sight())
            r?.discoverActive(on && nori.settings.effective.value.remoteControl)
        }
    }

    /** Whether the playback notification is up; see [sight]. Main thread. */
    fun notified(on: Boolean) {
        notified = on
        tellSight()
    }

    /**
     * What shows the mirrored device (the core's `Remote::sight`): its clock is learned only while the app
     * is on screen, and a paused one is not followed while nothing shows it.
     */
    private fun sight() = when {
        appShown -> Sight.SCREEN
        notified && screenOn -> Sight.NOTIFICATION
        else -> Sight.NOTHING
    }

    private fun tellSight() {
        val r = remote ?: return
        val now = sight()
        work { r.sight(now) }
    }

    /** A device picker is open: other devices are followed while it is. */
    fun watch(on: Boolean) = work {
        watching = on
        current()?.watch(on)
    }

    /** The player's state changed: [tell] tells the remote where it is, at the media volume; nothing happens unless a remote exists. */
    fun played(tell: (Remote, Int?) -> Unit) {
        val r = remote ?: return
        work { tell(r, volumePercent(context)) }
    }

    /** The music goes to [output], through the device reaching it. */
    fun castOn(output: dev.nori.music.ffi.ReachedOutput) = work { current()?.castOn(output) }

    /** Moves the playback to [device], or to this phone (null). */
    fun pick(device: String?) = work { current()?.pick(device) }

    /**
     * [op] for the device this phone mirrors. The answer is shown at once, as it is expected to come out
     * (the core's foresight), and the future completes once it is; the device's next state corrects it.
     */
    fun command(op: Op): ListenableFuture<*> {
        val done = SettableFuture.create<Unit>()
        worker.execute {
            runCatching {
                val r = remote
                val id = _mirror.value?.id
                if (r != null && id != null) r.send(id, op)
                mirrorNow { done.set(Unit) }
            }.onFailure { done.set(Unit) }
        }
        return done
    }

    /** Undoes the removal of song [key] from the mirrored device's queue: it goes back where it was there. */
    fun putBack(key: dev.nori.music.ffi.model.ItemKey) = work {
        val r = remote
        val device = _mirror.value?.id
        if (r != null && device != null) r.putBack(device, key)
        mirrorNow()
    }

    /** Undoes this phone's clear of the mirrored device's queue: the songs it took out go back where they were there. */
    fun putBackCleared() = work {
        val r = remote
        val device = _mirror.value?.id
        if (r != null && device != null) r.putBackCleared(device)
        mirrorNow()
    }

    /**
     * A heart pressed for song [id]: sent to the mirrored device when its queue has the song (the core's
     * `star_where_playing`), so the server hears it once. False when this phone stars it itself.
     */
    suspend fun starWherePlaying(key: dev.nori.music.ffi.model.ItemKey, on: Boolean): Boolean = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
        val starred = remote?.starWherePlaying(key, on) == true
        if (starred) mirrorNow()
        starred
    }

    /** The song an `Op.Star` from another device for [id] of [source] asks this phone to star (the core's `star_asked`). */
    fun starAsked(id: String, source: String?): dev.nori.music.ffi.model.ItemKey? = remote?.starAsked(id, source)

    /** Everything else a screen asks, on the worker; [then] gets the answer back on the main thread. */
    fun <T> ask(f: (Remote) -> T, then: (T) -> Unit = {}) = work {
        val r = current() ?: return@work
        val v = f(r)
        main.post { dev.nori.music.logged("remote answer") { then(v) } }
    }

    /** Pairs with the device whose code [link] is (the core's `pair`); throws [dev.nori.music.ffi.remote.PairException] saying why not. */
    suspend fun pair(link: String): dev.nori.music.ffi.PairedDevice = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
        val r = current() ?: throw dev.nori.music.ffi.remote.PairException.Unavailable()
        r.pair(link)
    }

    /** Forgets paired device [id]: neither controls the other any more. */
    fun forget(id: String) = ask({ it.forget(id) })

    /** What the screens read: the remote if there is one, without building it. */
    fun peek(): Remote? = remote

    /** The phone is on a network again: a poll that failed asks again now (the core's `network_back`). */
    fun networkBack() = work { remote?.networkBack() }

    /**
     * The remote for the profile in use as it asks now: one of a profile no longer in use goes, and one is
     * built if asked for. Called when the profile changes, and by the devices screens, so what the core
     * offers is known.
     */
    fun refresh() = work { current() }

    companion object {
        fun deviceName(context: Context): String =
            android.provider.Settings.Global.getString(context.contentResolver, android.provider.Settings.Global.DEVICE_NAME)
                ?.takeIf { it.isNotBlank() } ?: Build.MODEL

        private fun audio(context: Context) = context.getSystemService(AudioManager::class.java)

        /** What other devices show and set: a plugin's cast's volume while it has one, else the media stream's. */
        fun volumePercent(context: Context): Int? = Nori.get(context).plugins.cast.value?.volume?.toInt() ?: audio(context)?.let { a ->
            val max = a.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            if (max <= 0) null else a.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / max
        }

        fun setVolume(context: Context, percent: Int) {
            if (Nori.get(context).plugins.cast.value?.volume != null && Nori.get(context).plugins.castVolumeTook(percent)) return
            val a = audio(context) ?: return
            val max = a.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            a.setStreamVolume(AudioManager.STREAM_MUSIC, (percent.coerceIn(0, 100) * max + 50) / 100, 0)
        }
    }
}
