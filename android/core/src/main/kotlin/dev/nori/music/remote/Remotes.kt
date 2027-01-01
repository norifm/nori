package dev.nori.music.remote

import android.content.Context
import android.database.ContentObserver
import android.media.AudioManager
import android.os.Build
import com.google.common.util.concurrent.ListenableFuture
import com.google.common.util.concurrent.SettableFuture
import dev.nori.music.Nori
import dev.nori.music.SafeHandler
import dev.nori.music.ffi.model.Starrable
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.JamCall
import dev.nori.music.ffi.JamControls
import dev.nori.music.ffi.JamView
import dev.nori.music.ffi.Mirror
import dev.nori.music.ffi.Remote
import dev.nori.music.ffi.RemoteMe
import dev.nori.music.ffi.RemotePlayer
import dev.nori.music.ffi.RemoteShown
import dev.nori.music.ffi.jamCall
import dev.nori.music.ffi.Sight
import dev.nori.music.ffi.plugins.Cast
import dev.nori.music.ffi.plugins.CastTarget
import dev.nori.music.ffi.remote.DeviceKind
import dev.nori.music.ffi.remote.Op
import dev.nori.music.ffi.remote.Reach
import dev.nori.music.ffi.remote.isGuestKey
import dev.nori.music.playback.PlaylistJni
import dev.nori.music.settings.server
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong

/** On the main thread, the service can register before its starting controller answers.
 * Keep presses arriving in that interval with the one that started it. */
internal class ForwardedFavorites(private val ready: () -> Boolean, private val start: (() -> Unit) -> Unit) {
    private var waiting: MutableList<() -> Unit>? = null

    fun deliver(press: () -> Unit) {
        waiting?.let { it += press; return }
        if (ready()) return press()
        val presses = mutableListOf(press)
        waiting = presses
        start {
            waiting = null
            if (ready()) presses.forEach { it() }
        }
    }
}

/** This without its queue's rows, for a question to the core they do not matter to: they would all cross over. */
internal fun Mirror.bare(): Mirror = copy(rows = emptyList())

/** Seed both values before serving. Cast position updates change neither the outputs nor the volume. */
internal fun CoroutineScope.followCast(
    targets: StateFlow<List<CastTarget>>,
    cast: StateFlow<Cast?>,
    outputs: (List<CastTarget>) -> Unit,
    localChanges: StateFlow<Long>,
    volume: (UByte?) -> Unit,
): Job = launch(start = CoroutineStart.UNDISPATCHED) {
    launch(start = CoroutineStart.UNDISPATCHED) {
        targets.collect { dev.nori.music.logged("remote outputs") { outputs(it) } }
    }
    // Only the cast collector chooses the source. A key or output change could otherwise
    // sample a transient cast level that StateFlow conflates away before we see it.
    var localWatch: Job? = null
    cast.map { it?.volume }.distinctUntilChanged().collect { level ->
        localWatch?.cancel()
        localWatch = if (level == null) launch(start = CoroutineStart.UNDISPATCHED) {
            localChanges.collect { dev.nori.music.logged("remote volume") { volume(null) } }
        } else {
            dev.nori.music.logged("remote volume") { volume(level) }
            null
        }
    }
}

/**
 * The core's remote control and jams (nori-core remote.rs) for the profile in use. A [Remote] exists only
 * while remote control or jams are switched on, or the profile is a jam guest's; otherwise every call here
 * is a null check. The core decides everything; this hands it the player, the system's mDNS and a thread.
 */
class Remotes(private val context: Context, private val nori: Nori) {
    private val _changes = MutableStateFlow(0L)

    /** Bumped whenever the devices, their states or the jam changed; screens read them again. */
    val changes: StateFlow<Long> = _changes.asStateFlow()

    private val _mirror = MutableStateFlow<Mirror?>(null)

    /**
     * The account's active device while it is another one (the core's `Remote::active`): the player, the
     * session and the notification show and control it instead of this phone. Null while this phone plays.
     */
    val mirror: StateFlow<Mirror?> = _mirror.asStateFlow()

    private val _jam = MutableStateFlow<JamView?>(null)

    /** The jam this phone hosts or is a guest in, as of the core's last change; null without one. */
    val jam: StateFlow<JamView?> = _jam.asStateFlow()

    private val _jamAdded = MutableStateFlow<Map<UInt, String>>(emptyMap())

    /** Who asked for each song of the hosted jam's queue, by displayed list index (the core's `jam_added`). */
    val jamAdded: StateFlow<Map<UInt, String>> = _jamAdded.asStateFlow()

    private val _jamPlaying = MutableStateFlow<Mirror?>(null)

    /**
     * The jam this phone is a guest in, as the player shows it (the core's `jam_playing`): the host's song,
     * queue and playhead. Null while hosting or in no jam.
     */
    val jamPlaying: StateFlow<Mirror?> = _jamPlaying.asStateFlow()

    private val _jamRoute = MutableStateFlow(dev.nori.music.ffi.JamRoute.UNKNOWN)
    val jamRoute = _jamRoute.asStateFlow()
    private val _jamStart = MutableStateFlow(dev.nori.music.ffi.JamStart.UNAVAILABLE)

    /** Where starting a jam here stands (the core's `jam_start`): every screen that offers it reads this. */
    val jamStart: StateFlow<dev.nori.music.ffi.JamStart> = _jamStart.asStateFlow()

    private val _jamRemoteSongs = MutableStateFlow(false)

    /** Whether a jam here offers "Allow remote songs": the profile's server is octo-fiesta (the core's `jam_remote_songs_offered`). */
    val jamRemoteSongsOffered: StateFlow<Boolean> = _jamRemoteSongs.asStateFlow()

    /** The playback service's player while it runs; ops go to it, starting the service when it is not. */
    @Volatile var service: RemotePlayer? = null

    private val _jamControls = MutableStateFlow<JamControls?>(null)

    /**
     * What this jam guest's player controls reach by its role, and what its play button shows (the core's
     * `jam_controls`); null while hosting or in no jam.
     */
    val jamControls: StateFlow<JamControls?> = _jamControls.asStateFlow()

    /**
     * The playback service's: the queue the core set for a jam guest listening along (its host's songs)
     * becomes the player's.
     */
    @Volatile var onGuestQueue: (() -> Unit)? = null
        set(f) {
            field = f
            // A service come up after the listening began takes the queue now.
            if (f != null) work { guestQueue = null; jamNow() }
        }
    /** The queue's songs the player was last given for listening along. */
    private var guestQueue: List<String>? = null
    /** The queue's revision [guestQueue] was read at. */
    private var guestRev = 0L

    /** The playback service's engine while it runs: a jam guest listening along plays there. */
    @Volatile var engine: dev.nori.music.playback.EnginePlayer? = null
        set(e) {
            field = e
            if (e != null) work { remote?.takeIf { isGuest() }?.let(e::follow) }
        }

    private val main = SafeHandler()
    /** Calls into the core leave the main thread here, one at a time. */
    private val worker by lazy { Executors.newSingleThreadExecutor { Thread(it, "nori-remote-calls") } }
    internal val calls by lazy { worker.asCoroutineDispatcher() }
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

    // Applying a queue and reading the mirror come from different threads. A mirror read
    // before the handoff must never make the service release the new stream afterward.
    private val replacements = AtomicLong()
    private fun playerFor(owner: Client) = object : RemotePlayer {
        private val favorites = ForwardedFavorites({ service != null }) { done -> nori.player.startForFavorites(done) }

        override fun stopCast() {
            main.post { service?.stopCast() }
        }

        override fun apply(op: Op) {
            if (op is Op.Replace) replacements.incrementAndGet()
            main.post {
                if (op is Op.Star) {
                    favorites.deliver {
                        if (nori.clientNow === owner) service?.apply(op)
                    }
                } else {
                    service?.apply(op) ?: nori.player.connected { service?.apply(op) }
                }
            }
        }
    }

    private val shown = object : RemoteShown {
        override fun marksChanged() {
            main.post { nori.library.marksMoved() }
        }

        override fun changed() {
            _changes.update { it + 1 }
            work { mirrorNow(); jamNow() }
        }

        override fun jamEnded(host: String?) {
            dev.nori.music.NoriLog.i("jam: ended (host ${host ?: "unseen"}); back to the profile before")
            main.post { nori.jamEnded(); _ended.trySend(host) }
        }

        override fun jamCalled(call: JamCall) {
            // On screen, the app asks by itself (JamView.asked).
            work { if (!appShown) notice.show(call) }
        }
    }

    private val _ended = kotlinx.coroutines.channels.Channel<String?>(kotlinx.coroutines.channels.Channel.CONFLATED)

    /** The jam this phone was a guest in ended, by its host's name if seen; the guest profile is gone by then. */
    val ended = _ended.receiveAsFlow()

    private val notice = JamNotice(context) { nori.language.words }

    /** Reads the mirrored device again (on the worker) and shows it; [then] once it is shown. */
    private fun mirrorNow(then: () -> Unit = {}) {
        val before = replacements.get()
        val shown = rowsShown
        val r = remote
        val read = r?.activeSince(shown?.rowsRev ?: 0u)
        // The queue's rows cross over only when they changed.
        val m = if (read != null && shown != null && read.rowsRev == shown.rowsRev) read.copy(rows = shown.rows) else read
        rowsShown = m
        // The core keeps the old screen until the player reports taking the queue.
        val show = m == null || r?.outputElsewhere() == true
        main.post {
            if (show && before == replacements.get()) _mirror.value = m
            then()
        }
    }

    /** The mirror read last, for its rows (on the worker). */
    @Volatile private var rowsShown: Mirror? = null

    /** Reads the jam again (on the worker) and shows it. */
    private fun jamNow() {
        val r = remote
        val j = r?.jamView()
        val added = if (j != null) r.jamAdded() else emptyMap()
        if (notice.called && j?.let(::jamCall) == null) notice.cancel()
        val playing = if (j?.hosting == false) r.jamPlaying() else null
        val controls = if (j?.hosting == false) r.jamControls() else null
        val route = r?.jamRoute() ?: dev.nori.music.ffi.JamRoute.UNKNOWN
        val start = r?.jamStart() ?: dev.nori.music.ffi.JamStart.UNAVAILABLE
        val remoteSongs = start != dev.nori.music.ffi.JamStart.UNAVAILABLE && r?.jamRemoteSongsOffered() == true
        main.post { _jam.value = j; _jamAdded.value = added; _jamPlaying.value = playing; _jamControls.value = controls; _jamStart.value = start; _jamRoute.value = route; _jamRemoteSongs.value = remoteSongs }
        if (j?.listening == dev.nori.music.ffi.Listening.PLAYING) {
            // The queue as the follower set it in the session, not as last saved.
            val rev = PlaylistJni.rev(nori.sessionHandle)
            if (guestQueue == null || rev != guestRev) {
                guestRev = rev
                val ids = nori.session.playlistNow().songs.map { it.id }
                val take = onGuestQueue
                if (ids.isNotEmpty() && ids != guestQueue && take != null) { guestQueue = ids; main.post(take) }
            }
        } else {
            guestQueue = null
        }
    }

    /**
     * This jam guest's player control [op], by its role (the core's `jam_press`): sent to the host when it
     * reaches the jam; [here] runs (on the main thread) when it acts on this phone's own listening.
     */
    fun jamPress(op: Op, here: () -> Unit) = work {
        if (remote?.jamPress(op) == Reach.HERE) main.post(here)
    }

    /**
     * The volume keys while this phone is controllable: another device sees them move. Listened to only
     * while serving, through the system settings the volume steps are kept in.
     */
    private val volumeKeys = object : ContentObserver(main) {
        override fun onChange(selfChange: Boolean, uri: android.net.Uri?) {
            if (uri != null && uri.lastPathSegment?.startsWith("volume_") != true) return
            volumeChanged()
        }
    }
    private var keysWatched = false

    private val localVolumeChanges = MutableStateFlow(0L)

    /** A new output can have a different volume. Read it on the worker since it takes two Binder calls. */
    fun volumeChanged() {
        if (remote != null) localVolumeChanges.update { it + 1 }
    }

    private fun localVolume() = audio(context)?.let { a ->
        val max = a.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        if (max <= 0) null else (a.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / max).toUByte()
    }

    /** Whether the screen is on, while this device serves: with it off nothing shows anything here. */
    private val screen = object : android.content.BroadcastReceiver() {
        override fun onReceive(c: Context, intent: android.content.Intent) {
            screenOn = intent.action == android.content.Intent.ACTION_SCREEN_ON
            tellSight()
        }
    }
    private var screenWatched = false

    private var pluginChanges: Job? = null

    private fun outputOf(t: CastTarget) = dev.nori.music.ffi.remote.CastOutput(t.plugin, t.id, t.name, dev.nori.music.ffi.remote.OutputLook.valueOf(t.look.name))

    private fun work(f: () -> Unit) = worker.execute { runCatching(f).onFailure { dev.nori.music.NoriLog.w("remote: ${it.message}") } }

    /** Where the music plays (the core's `destination_of`), from [mirror] and [jam] as last shown and this phone's plugin cast [cast]. */
    fun destination(cast: Cast?): dev.nori.music.ffi.Destination = dev.nori.music.ffi.destinationOf(
        isGuest(), mirror.value?.name, cast?.let { dev.nori.music.ffi.Casting(it.device, it.kind == dev.nori.music.ffi.plugins.CastKind.SINK) }, jam.value?.hosting == true,
    )

    /** The remote for the profile in use, built on demand off the main thread. */
    private fun current(): Remote? = synchronized(this) {
        if (!wanted()) {
            drop()
            return null
        }
        val c = nori.client
        if (remote == null || client !== c) {
            drop()
            val p = nori.settings.effective.value
            val kind = if (isGuest()) DeviceKind.GUEST else deviceKind(context)
            val r = Remote(c, RemoteMe(deviceName(context), kind), playerFor(c), shown, discovery, nori.sync.syncing)
            remote = r
            client = c
            if (isGuest()) engine?.follow(r)
            pluginChanges = CoroutineScope(calls + dev.nori.music.caught).followCast(
                nori.plugins.castTargets, nori.plugins.cast,
                outputs = { r.outputsChanged(it.map(::outputOf)) },
                localChanges = localVolumeChanges,
                volume = { r.volumeChanged(it ?: localVolume()) },
            )
            engine?.remotePlayed(r)
            if (serving) r.serve(p.remoteControl)
            if (watching) r.watch(true)
            if (sight() != Sight.SCREEN) r.sight(sight())
            if (appShown && p.remoteControl && !isGuest()) r.discoverActive(true)
        }
        remote
    }

    /** Whether the profile in use is a jam guest's: songs picked are asked of the host, and nothing plays here. */
    fun isGuest() = nori.settings.value.server?.apiKey?.let { isGuestKey(it) } == true

    /** Whether the settings ask for a remote: read on the main thread, which never waits for the rules ([wanted]). */
    private fun asked(): Boolean {
        val p = nori.settings.effective.value
        return p.server != null && (p.remoteControl || isGuest())
    }

    /** Whether the profile in use asks for a remote at all (`ProfileRules.remote`). Off the main thread: the rules may wait for the plugins to open. */
    private fun wanted(): Boolean = asked() && nori.rules.remote

    private fun drop() {
        val hadRemote = remote != null
        pluginChanges?.cancel()
        pluginChanges = null
        remote?.stop()
        remote = null
        client = null
        notice.cancel()
        if (hadRemote) _changes.update { it + 1 }
        // Nothing of the old one's stays shown: a guest's controls would hold back this phone's own player.
        mirrorNow()
        jamNow()
    }

    /** Whether the playback service is up: the device is controllable then, while remote control is on. */
    fun serve(on: Boolean) {
        serving = on
        // Nothing built and nothing asked for: the worker thread is not started.
        if (remote == null && !asked()) return
        work {
            // As it stands when the worker gets to it: a later word said meanwhile is the one kept.
            // A guest's phone is no device of the host's account to control.
            val serves = serving && nori.settings.effective.value.remoteControl && !isGuest()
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
        if (on) {
            context.contentResolver.registerContentObserver(android.provider.Settings.System.CONTENT_URI, true, volumeKeys)
            // Catch changes while the playback service was stopped.
            volumeChanged()
        } else context.contentResolver.unregisterContentObserver(volumeKeys)
    }

    /** Whether the app is on screen; see [sight]. Main thread. */
    fun appShown(on: Boolean) {
        appShown = on
        if (remote == null && (!on || !asked())) return
        work {
            val r = if (on) current() else remote
            r?.sight(sight())
            r?.discoverActive(on && nori.settings.effective.value.remoteControl && !isGuest())
            // The app asks in the notification's place, if someone still waits.
            if (on) notice.cancel()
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

    /** A device picker or jam screen is open: other devices are followed while it is. */
    fun watch(on: Boolean) = work {
        watching = on
        current()?.watch(on)
    }

    private val telling = java.util.concurrent.atomic.AtomicBoolean()

    /** The player's state changed. The remote already knows the volume. */
    fun played(tell: (Remote) -> Unit) {
        if (remote == null) return
        // Read as the worker gets to it: one waiting covers what changed since it was asked.
        if (!telling.compareAndSet(false, true)) return
        work {
            telling.set(false)
            remote?.let(tell)
        }
    }

    /**
     * Plays the jam this guest is in here, in step with its host, or only shows it ([on] false). The
     * playback service starts for it.
     */
    fun listen(on: Boolean) {
        // The service up: it takes the host's songs as its player's and plays (onGuestQueue).
        if (on) main.post { nori.player.connected {} }
        work { current()?.listen(on) }
    }

    /** Lets this jam's guests listen along, or not. */
    fun jamAlong(on: Boolean) = work { current()?.jamAlong(on) }
    fun jamPeerAnswer(allow: Boolean) = work { current()?.jamPeerAnswer(allow) }

    /** Shows the hosted jam to people nearby, or stops. */
    fun jamNearby(on: Boolean) = work { current()?.jamNearby(on) }

    fun jamRemoteSongs(on: Boolean) = work { current()?.jamRemoteSongs(on) }
    fun jamAutoAccept(on: Boolean) = work { current()?.jamAutoAccept(on) }

    /** Who joins this jam waits until this phone or an admin lets them in ("Ask me first"), or not. */
    fun jamAskFirst(on: Boolean) = work { current()?.jamAskFirst(on) }

    /** Moves the playback to [device], or to this phone (null). */
    /** The music goes to [output], through the device reaching it. */
    fun castOn(output: dev.nori.music.ffi.ReachedOutput) = work { current()?.castOn(output) }

    fun pick(device: String?) = work { current()?.pick(device) }

    /** Leaves [device], mirrored here, playing; this phone has its own player and queue back, paused. */
    fun disconnect(device: String) = work { current()?.disconnect(device) }

    /** Controls [device], which goes on with what it plays; music here pauses. */
    fun connect(device: String) = work { current()?.connect(device) }

    /**
     * [op] for the device this phone mirrors. The answer is shown at once, as it is expected to come out
     * (the core's foresight), and the future completes once it is; the device's next state corrects it.
     */
    fun command(op: Op, owner: Client? = null): ListenableFuture<*> {
        val done = SettableFuture.create<Unit>()
        worker.execute {
            runCatching {
                val r = remote
                val id = _mirror.value?.id
                if (r != null && id != null && (owner == null || nori.clientNow === owner)) r.send(id, op)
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

    private fun remoteFor(owner: Client) = synchronized(this) { remote.takeIf { client === owner } }

    /** Resolve the notification's media ID on the worker too. Forward a mirrored song or reserve it here. */
    suspend fun starWherePlaying(on: Boolean, song: () -> dev.nori.music.ffi.model.ItemKey) =
        nori.library.star(Starrable.SONG, on) { owner ->
            val key = song()
            if (remoteFor(owner)?.starWherePlaying(key, on) == true) {
                mirrorNow()
                null
            } else key
        }

    /** Older devices omit the source. Resolve it from this profile's queue before reserving. */
    suspend fun starFromAfar(op: Op.Star) = nori.library.star(Starrable.SONG, op.on) { owner ->
        val playing = remoteFor(owner) ?: return@star null
        playing.starAsked(op.id, op.source).also {
            if (it == null) dev.nori.music.NoriLog.w("star from another device: songs of two sources in the queue have its id")
        }
    }

    /** Everything else a screen asks, on the worker; [then] gets the answer back on the main thread. */
    fun <T> ask(f: (Remote) -> T, then: (T) -> Unit = {}) = work {
        val r = current() ?: return@work
        val v = f(r)
        main.post { dev.nori.music.logged("remote answer") { then(v) } }
    }

    /** What the screens read: the remote if there is one, without building it. */
    fun peek(): Remote? = remote

    /** Opens a jam; its invite link, or null when one is open or being opened already, or it was ended first. */
    suspend fun jamOpen(along: Boolean = true, askFirst: Boolean = false): String? = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
        val r = current() ?: error("jams are off")
        dev.nori.music.net.lifted { r.jamOpenWith(along, askFirst) }
    }

    /** Leaves the jam this guest profile is in; its music stops here at once (the core's `jam_leave`). */
    fun leave() = work { remote?.jamLeave() }

    /** The phone is on a network again: a poll that failed asks again now (the core's `network_back`). */
    fun networkBack() = work { remote?.networkBack() }

    /**
     * The remote for the profile in use as it asks now: one of a profile no longer in use goes (a jam
     * guest's with its jam, so the player is this phone's own again), and one is built if asked for. Called
     * when the profile changes, and by the screens that offer jams, so what the core offers is known.
     */
    fun refresh() = work { current() }

    companion object {
        fun deviceName(context: Context): String =
            android.provider.Settings.Global.getString(context.contentResolver, android.provider.Settings.Global.DEVICE_NAME)
                ?.takeIf { it.isNotBlank() } ?: Build.MODEL

        /** What this device is to the others. */
        fun deviceKind(context: Context): DeviceKind = if (dev.nori.music.isTv(context)) DeviceKind.TV else DeviceKind.PHONE

        private fun audio(context: Context) = context.getSystemService(AudioManager::class.java)

        fun setVolume(context: Context, percent: Int) {
            if (Nori.get(context).plugins.cast.value?.volume != null && Nori.get(context).plugins.castVolumeTook(percent)) return
            val a = audio(context) ?: return
            val max = a.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            a.setStreamVolume(AudioManager.STREAM_MUSIC, (percent.coerceIn(0, 100) * max + 50) / 100, 0)
        }
    }
}
