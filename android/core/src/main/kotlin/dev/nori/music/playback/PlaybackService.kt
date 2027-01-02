package dev.nori.music.playback

import dev.nori.music.SafeHandler
import dev.nori.music.text.isolatedName
import dev.nori.music.data.key
import dev.nori.music.core.R
import dev.nori.music.ffi.queue.FillNext
import dev.nori.music.ffi.model.ButtonAct
import dev.nori.music.ffi.model.Press
import dev.nori.music.ffi.queue.Hand
import dev.nori.music.ffi.queue.SleepAlarm
import android.app.AlarmManager
import android.app.PendingIntent
import android.media.AudioTrack
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.SystemClock
import android.util.LruCache
import androidx.media3.common.C
import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSourceBitmapLoader
import androidx.media3.session.CacheBitmapLoader
import androidx.media3.session.CommandButton
import android.net.wifi.WifiManager
import androidx.media3.session.LibraryResult
import androidx.media3.session.MediaLibraryService
import androidx.media3.session.MediaSession
import androidx.media3.session.SessionCommand
import androidx.media3.session.SessionResult
import com.google.common.collect.ImmutableList
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import dev.nori.music.Nori
import dev.nori.music.settings.loggedIn
import dev.nori.music.settings.server
import dev.nori.music.ffi.Core
import dev.nori.music.ffi.plugins.CastKind
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.ffi.model.Starrable
import dev.nori.music.ffi.model.NoriButton
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.itemKeysOf
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.plugins.ButtonPress
import dev.nori.music.ffi.plugins.Glyph
import dev.nori.music.ffi.plugins.NotificationButton
import dev.nori.music.ffi.settings.StoredPrefs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.guava.future
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The one place audio is played: nori-engine (RustPlayer.kt's [EnginePlayer]) under the media session,
 * so the notification, media buttons and Android Auto follow it. Built for the screen-off case: decoding
 * is offloaded to the audio DSP when the device can, buffers are large so the radio works in bursts,
 * and nothing here polls or ticks while music plays.
 */
@UnstableApi
class PlaybackService : MediaLibraryService() {
    override fun attachBaseContext(base: android.content.Context) = super.attachBaseContext(Nori.get(base).language.around(base))

    companion object {
        /** On a press [MediaButtons] decided on: the service it starts takes it ([onStartCommand]). */
        private const val HANDED_OVER = "nori.handedOver"
        const val CMD_SLEEP = "nori.sleep"
        /** A song handed over at most this far from where it already plays here goes on, rather than jump. */
        private const val GOES_ON_MS = 1_500L
        const val CMD_TUNING = "nori.tuning"
        /** The notification's and lock screen's cover, pixels a side. */
        private const val SESSION_ART = 512
        /**
         * The notification's and lock screen's heart: favourite the current song, or unfavourite it. Two commands,
         * not one toggle: a tap does what the button it was on showed, and the system's media controls, which
         * kept the icon of an action they already had, take each state as a new action and draw it.
         */
        const val CMD_FAVOURITE = "nori.favourite"
        const val CMD_UNFAVOURITE = "nori.unfavourite"
        /** The notification's and lock screen's shuffle toggle. */
        const val CMD_SHUFFLE = "nori.shuffle"
        /**
         * Next was pressed with nothing after the current song. Autofill may still be fetching similar
         * songs: remember the skip and take it when they land, instead of the press dying as a no-op.
         */
        const val CMD_FILL_NEXT = "nori.fillNext"
        /** The car's own now-playing buttons: repeat, turned on round (off, all, one), and a radio from the song playing. */
        const val CMD_REPEAT = "nori.repeat"
        const val CMD_RADIO = "nori.radio"
        /** A plugin's own notification button: its lifecycle action [ARG_ACTION] of plugin [ARG_PLUGIN] runs. */
        const val CMD_PLUGIN_BUTTON = "nori.pluginButton"
        const val ARG_PLUGIN = "plugin"
        const val ARG_ACTION = "action"
        /** The card's Close while this phone's music is paused or ended ([closable]): the session stops, its card goes. */
        const val CMD_CLOSE = "nori.close"
        /** The queue's Clear, and its undo: the songs after the one playing go, or come back where they were. */
        const val CMD_CLEAR = "nori.clear"
        const val CMD_PUT_BACK_CLEARED = "nori.putBackCleared"
        const val CMD_RESTORE_QUEUE = "nori.restoreQueue"
        const val CMD_DISMISS_QUEUE = "nori.dismissQueue"
        const val ARG_QUEUE = "queue"
        const val ARG_BACK = "back"
        /** Broadcast inside the package on every track or play-state change while a home-screen widget is placed (PlacedWidgets). */
        const val ACTION_STATE = "dev.nori.music.STATE"
        const val EXTRA_TITLE = "title"
        const val EXTRA_ARTIST = "artist"
        const val EXTRA_PLAYING = "playing"
        /** The song's source (none for the profile's own) and id. */
        const val EXTRA_SOURCE = "source"
        const val EXTRA_ID = "id"
        const val EXTRA_COVER = "cover"
        /** Where the song was when this was sent, ms, at [EXTRA_AT] (elapsedRealtime), moving at [EXTRA_SPEED]. */
        const val EXTRA_POSITION = "position"
        const val EXTRA_AT = "at"
        const val EXTRA_SPEED = "speed"
        const val ARG_ON = "on"
        const val ARG_MINUTES = "minutes"
        const val ARG_END_OF_TRACK = "endOfTrack"
        const val ARG_SONGS = "songs"
        /** Whether the chain is currently asking for offload; read by the test bridge and the perf recorder, which cannot see in here. */
        val offloadWanted: Boolean get() = rustPlayer?.offloadWanted ?: false
        /**
         * The session's own player, for the app's screen to read once, on the main thread, as it comes
         * back before its controller is connected again (PlayerConnection.catchUp). Null with no service.
         */
        @Volatile var sessionPlayer: Player? = null
            private set
        private val _held = kotlinx.coroutines.flow.MutableStateFlow(false)
        /** The service is in the foreground with its card: it keeps the process, and whatever screen is still in it. */
        val held: kotlinx.coroutines.flow.StateFlow<Boolean> = _held
        /** The app was swiped away in Recents (its screen may already be gone). Main thread. */
        var onTaskRemoved: () -> Unit = {}
        /**
         * The player the session shows, in this process: what a controller asks of it is copied there and back,
         * song by song, on the main thread, which a long queue is spared. Null with no service. Main thread.
         */
        internal var near: (() -> Player)? = null
        /** Snapshot the library while it still owns the queue, before pairing writes the new group. */
        internal var keepBeforePairing: (suspend (String) -> Unit)? = null
            private set
        /** Takes a skip button's press as the session does; null with no service. Main thread. */
        internal var skips: ((android.content.Intent, android.view.KeyEvent) -> Unit)? = null
            private set
        /** The player while the service runs; read by the test bridge and the perf build. */
        @Volatile var rustPlayer: EnginePlayer? = null
            private set
        /** The AudioTrack the player last opened and still has, and what was asked of it; null with no service. For the perf recorder. */
        @Volatile var track: OpenedTrack? = null
            get() = field?.live
            internal set(value) {
                field = value
                observer?.track(value)
            }
        /** The perf build's recorder, told what happens as it happens; null in every other build. */
        @Volatile var observer: PlaybackObserver? = null
        /**
         * A mix began or ended being heard (the player's word, on the main thread): the app's page is told,
         * as for a change of song, since the player itself fires no event for it. Set by PlayerConnection.
         */
        @Volatile var onMixingChanged: (() -> Unit)? = null
        /**
         * A new queue was set in the core, and with it perhaps the page it came from (nori-queue
         * `playlist_origin_gen`). The app's controller shows a new queue before the service has made it
         * (media3 masks the change), so the state it published then still carried the last queue's origin;
         * when the player then reports nothing the controller has not already shown (the song sounding on
         * without a buffering state between), no further event came to correct it, and the page the queue
         * now came from kept Play instead of Pause until the next pause or skip. Also told once a restored
         * queue's records were corrected (`queue_favourites`). Set by PlayerConnection.
         */
        @Volatile var onQueueSet: (() -> Unit)? = null
        /**
         * The engine said it landed a jump (its position event, on the main thread). A seek held until then
         * is let go at once rather than at media3's next event: the landing changes nothing the controller
         * has not already shown, so none may come until the song changes. Set by PlayerConnection.
         */
        @Volatile var onLanded: (() -> Unit)? = null
    }

    private lateinit var nori: Nori
    private lateinit var player: EnginePlayer
    private lateinit var session: MediaLibrarySession
    /** The player as the session sees it; every change to the queue goes through here, to the core first. */
    private lateinit var controls: Controls
    /** The session's player while another device plays (Remotes.mirror): this phone controls that one. */
    private lateinit var elsewhere: dev.nori.music.remote.RemoteDevicePlayer
    /** The session's player while a plugin casts (PluginHost.cast): the cast's device controlled through [controls]. Made at the first cast; between casts it follows nothing. */
    private var casting: CastPlayer? = null
    /** What the session shows: [controls], [elsewhere] while another device plays, or [casting] while a plugin casts. */
    private val shown: Player get() = session.player
    private lateinit var scrobbler: Scrobbler
    @Suppress("DEPRECATION")
    private val wifiLock by lazy { applicationContext.getSystemService(WifiManager::class.java).createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "nori:loading").apply { setReferenceCounted(false) } }
    private lateinit var analyser: AutoMixPrefetch
    private val measure = Runnable { analyseAhead() }
    /** How long each chore waits (crates/queue/src/rules.rs playback_timings), read once. */
    private val timings by lazy { dev.nori.music.ffi.queue.playbackTimings() }
    private var offlineBridge: OfflineBridge? = null
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate + dev.nori.music.caught)
    private val main = SafeHandler()
    private val served = LruCache<String, MediaItem>(500)
    /** The car's tree as media3 items. */
    private val car by lazy { CarTree(this, nori.language) }
    /** How many tabs the car shows at its root, as it last said (Android Auto: four). */
    @Volatile private var rootLimit = 4
    private val saveQueue = Runnable { persistQueue(push = false) }

    /**
     * Whose queue the player and the queue session hold: profile [key]'s, saved on [core] (null until that
     * profile has opened; nothing is saved meanwhile).
     */
    private class Holder(val key: String, var core: dev.nori.music.ffi.Core?)

    /**
     * The profile whose queue the player and the queue session hold; null while they hold no profile's
     * (let go on a switch, or before a queue was installed). Changed only on the main thread, in the same
     * step that changes what they hold ([letGo], [claim], [takeUp]'s restore).
     */
    private var holder: Holder? = null
    /** A provider's queue is never saved here, even while a target cast takes its place. */
    private var receiverCore: Core? = null
    private var checkedCore: Core? = null
    private var targetCast = false
    /**
     * The profile in use as the queue last followed it ([letGo]): a change of it is a switch, after which the
     * player holds nothing it held before (a jam's queue followed as a guest included, which no profile owns).
     */
    private var followed: String? = null
    /** Where the queue's saves and the reads of saved queues run, one after another: a profile's queue is read after its last save landed. */
    private val saves = Dispatchers.IO.limitedParallelism(1)
    private val sleepAlarm = AlarmManager.OnAlarmListener {
        // An alarm already posted to the main thread can outlive its service.
        if (rustPlayer !== player || !nori.session.sleepDue(SystemClock.elapsedRealtime())) return@OnAlarmListener
        nori.player.sleepEnded()
        // Whatever plays: the device this one controls, wherever the music went since the timer was set.
        if (nori.remotes.mirror.value != null && !nori.remotes.isGuest()) nori.remotes.command(dev.nori.music.ffi.remote.Op.Pause) else player.pause()
    }

    // Offloaded playback can let the CPU sleep, when a Handler's uptime stops counting.
    private fun armSleep(alarm: SleepAlarm) {
        getSystemService(AlarmManager::class.java).setWindow(AlarmManager.ELAPSED_REALTIME_WAKEUP, alarm.atMs, alarm.windowMs, "nori.sleep", sleepAlarm, main)
    }

    /**
     * The network turning unmetered, for the AutoEQ list, and coming back, for a jam's relay poll and a
     * refill that failed meanwhile. The service follows the process's watch for its life; a change that
     * leaves the answer as it was is not passed on.
     */
    private var metered: Boolean? = null
    private val network = object : dev.nori.music.net.NetworkWatch.Follower<android.net.Network, android.net.NetworkCapabilities> {
        override fun capabilities(network: android.net.Network, caps: android.net.NetworkCapabilities) {
            val now = !caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
            main.post { meteredNow(now) }
        }

        override fun available(network: android.net.Network) {
            main.post(::networkBack)
        }

        override fun lost(network: android.net.Network) {
            main.post { checkReceiverNetwork() }
        }

        // A process started in the background (a fresh install, a headset's play) is kept off the network
        // until Android lets it on: its requests fail meanwhile.
        override fun unblocked(network: android.net.Network) {
            main.post(::networkBack)
        }
    }
    private fun networkBack() {
        nori.remotes.networkBack()
        rustPlayer?.networkBack()
        checkReceiverNetwork()
        if (player.receiving) return
        if (nori.session.networkBack()) fetchFill()
        // A restored queue's seals a source could not be asked for while the network was away.
        scope.launch {
            dev.nori.music.logged("queue favourites") { nori.library.queueFavouritesMissed() }
            onQueueSet?.invoke()
        }
    }
    private fun meteredNow(now: Boolean) {
        if (now == metered) return
        metered = now
        if (::session.isInitialized) checkReceiverNetwork()
        // Onto Wi-Fi: the AutoEQ list is fetched if the core says it is due, and nothing happens otherwise.
        if (!now) scope.launch { dev.nori.music.logged("AutoEQ list") { nori.keepAutoEqList() } }
    }

    override fun onCreate() {
        super.onCreate()
        nori = Nori.get(this)
        scrobbler = Scrobbler(nori, scope) { order, playing ->
            dev.nori.music.ffi.PlaybackPosition(order, player.currentPosition, player.playbackParameters.speed, playing)
        }
        meteredNow(nori.http.metered)
        nori.http.watch.follow(network)
        player = EnginePlayer(this, nori).also { rustPlayer = it; it.onRemoteStateChanged = ::remoteState; nori.sync.engine(it) }
        // The session lives for the process. The alarm listener and the engine live for this service.
        val alarm = nori.session.sleepResume(SystemClock.elapsedRealtime())
        if (alarm != null) armSleep(alarm) else nori.player.sleepEnded()
        observer?.service(true)
        // A song that has become whole on the device is measured then, whoever fetched it (see AutoMixPrefetch).
        analyser = AutoMixPrefetch(nori.sources, nori.analyses) { player.measured() }
        // Nothing is watched until a bridge starts (see OfflineBridge). The player says itself when the
        // core handed a failure to the bridge.
        offlineBridge = OfflineBridge(this, player, { nori.coreNow }, { nori.client }, nori.session, scope, ::applyEdit, ::skipAfterError)
        player.onBridge = ::bridge
        player.onSeekLanded = { if (!player.receiving) scrobbler.onSeek(player.isPlaying && player.outputPlaying) }
        player.onOutputPlayingChanged = { on, creditMs -> if (!player.receiving) scrobbler.onPlaying(on && player.isPlaying, creditMs) }
        // Paused a long while: the engine let its output go and opens it again on play. The session stays
        // paused, its notification with it (onUpdateNotificationAsync); the place is saved in case the process
        // goes meanwhile.
        player.onLongPause = { persistQueue(push = false) }
        // Whether a paused guest's card keeps the foreground changes with no media3 state change of its own. The
        // sound it heard was the host's: watching now, nothing played here keeps the service ([closable]).
        player.onFollowingChanged = {
            if (!player.following) sounded = false
            triggerNotificationUpdate()
        }
        player.addListener(listener)
        nori.widgets.onPlaced = ::announce

        // Fired from the audio device callback (main) and from the player's track opening (its own thread);
        // the player may only be touched on the main looper.
        nori.dac.onChanged = { main.post { applyAudio(nori.settings.effective.value); player.gainChanged() } }
        nori.dac.start()
        nori.outputs.start()
        // Plugging in headphones or a DAC swaps the whole sound chain, if a profile is bound to it.
        scope.launch {
            // A device arriving or leaving changes what the audio chain may do (see applyAudio), whether or
            // not the user binds sound profiles to outputs.
            nori.outputs.usb.collect { dev.nori.music.logged("usb output") { applyAudio(nori.settings.effective.value) } }
        }
        scope.launch {
            // The device's own sound (a bound profile or AutoEQ curve), or the sound from before it came back.
            nori.outputs.current.collect { output ->
                dev.nori.music.logged("output $output") {
                    nori.remotes.volumeChanged()
                    nori.deviceSound.onOutput(output)
                    pluginMoment()
                }
            }
        }
        applyAudio(nori.settings.effective.value)
        scope.launch {
            // What a change asks of the player is the core's call (settings_store.rs); the sound chain and
            // the planner's settings follow there by themselves, so a screen's setting costs nothing here.
            nori.settings.effects.collect { e ->
                dev.nori.music.logged("settings effect $e") {
                    if (e and 1 != 0) applyAudio(nori.settings.effective.value)
                    // The sound chain's values alone (8), or the fades and high quality output (16): the player
                    // keeps its own and is handed them.
                    else if (e and (8 or 16) != 0) player.applySettings()
                    // The player puts each song's volume on its own samples; it only needs telling the settings changed.
                    if (e and 2 != 0) player.gainChanged()
                    // The player hands the planner the output's say itself, and asks again.
                    if (e and 4 != 0) player.replan()
                    if (e and 64 != 0) controls.previousOfferChanged()
                }
            }
        }

        val open = packageManager.getLaunchIntentForPackage(packageName)?.let { PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE) }
        controls = Controls(player)
        sessionPlayer = controls
        near = { shown }
        keepBeforePairing = { target ->
            if (holder?.key == target && receiverCore == null) {
                persistQueue(push = false)?.join()
            }
        }
        skips = { intent, key ->
            val s = session
            if (!callback.pressed(s, packageName, android.os.Process.myUid(), intent) && key.action == android.view.KeyEvent.ACTION_DOWN) {
                if (key.keyCode == android.view.KeyEvent.KEYCODE_MEDIA_NEXT) s.player.seekToNext() else s.player.seekToPrevious()
            }
        }
        session = MediaLibrarySession.Builder(this, controls, callback)
            // Notification and lock-screen art: same connection pool as everything else, last bitmap kept, decoded no larger than needed.
            // The queue's covers are the app's own content addresses (CarArt), which a car can open too; here they
            // come from the app's covers without the provider (CoverBitmaps).
            .setBitmapLoader(CacheBitmapLoader(CoverBitmaps(this, scope, SESSION_ART, DataSourceBitmapLoader.Builder(this).setDataSourceFactory(androidx.media3.datasource.DefaultDataSource.Factory(this, nori.sources.network)).setMaximumOutputDimension(SESSION_ART).build())))
            // Controllers extrapolate the playhead themselves; a broadcast every few seconds is a wake-up for nothing.
            .setPeriodicPositionUpdateEnabled(false)
            // What a long press on a row offers in the car (CarTree).
            .setCommandButtonsForMediaItems(car.itemButtons())
            .apply { open?.let(::setSessionActivity) }.build()
        // The notification and the lock screen carry the app's own mark, not media3's stock play circle.
        // Its id stays media3's default (1001): the download notification lives on 2001 so the two never replace each other.
        val drawn = JamNotification(this) {
            jamHost()?.let { nori.language.words.getString(R.string.jam_sub, it.isolatedName()) }
        }.apply { setSmallIcon(dev.nori.music.core.R.drawable.ic_notification) }
        setMediaNotificationProvider(object : androidx.media3.session.MediaNotification.Provider by drawn {
            // A cover that arrives after the notification was drawn: drawn again through onUpdateNotificationAsync,
            // as for any change. media3 would post it itself, and leave the foreground by its own rule.
            override fun createNotification(
                mediaSession: MediaSession, mediaButtonPreferences: ImmutableList<CommandButton>,
                actionFactory: androidx.media3.session.MediaNotification.ActionFactory, onNotificationChangedCallback: androidx.media3.session.MediaNotification.Provider.Callback,
            ) = drawn.createNotification(mediaSession, mediaButtonPreferences, actionFactory) { triggerNotificationUpdate() }
        })
        // An idle player (stopped: its notification swiped away; or failed) shows no notification, so the system's
        // resume card stands for nori alone. With one up, SystemUI's resume browse (at unlock) adds that card beside
        // it: the session's controls under the title of that moment. If Android restarted the service after the
        // process died, it may still hold the dead process's foreground (or detached) notification; clear it.
        setShowNotificationForIdlePlayer(SHOW_NOTIFICATION_FOR_IDLE_PLAYER_NEVER)
        stopForeground(STOP_FOREGROUND_REMOVE)
        getSystemService(android.app.NotificationManager::class.java)
            .cancel(androidx.media3.session.DefaultMediaNotificationProvider.DEFAULT_NOTIFICATION_ID)
        // A heart changed anywhere in the app (or by the notification itself), or the favourites read for a
        // restored queue, redraws the notification's heart. A StateFlow: it emits only on a change, so this is
        // idle while music plays untouched.
        scope.launch { nori.library.starsVersion.collect { dev.nori.music.logged("notification buttons") { refreshButtons() } } }
        // A plugin started or stopped deciding the buttons, or says its answer changed: they are asked again.
        scope.launch { kotlinx.coroutines.flow.merge(nori.plugins.decidesButtons, nori.plugins.buttonsChanged).collect { dev.nori.music.logged("notification buttons") { refreshButtons() } } }
        // Controllable from the account's other devices while this runs and remote control is on (Remotes).
        nori.remotes.service = remotePlayer
        nori.remotes.engine = player
        nori.remotes.onGuestQueue = ::guestQueue
        nori.plugins.currentMoment = { kotlinx.coroutines.withContext(Dispatchers.Main) { currentMoment() } }
        // A jam guest's controls by its role: what the session, the notification and a car offer.
        scope.launch { nori.remotes.jamControls.collect { dev.nori.music.logged("jam controls") { player.offer(it) } } }
        scope.launch { nori.settings.effective.map { it.remoteControl }.distinctUntilChanged().collect { dev.nori.music.logged("remote control") { nori.remotes.serve(true) } } }
        elsewhere = dev.nori.music.remote.RemoteDevicePlayer(this, nori)
        scope.launch { nori.remotes.mirror.collect { dev.nori.music.logged("remote mirror") { mirrored(it) } } }
        scope.launch { nori.plugins.cast.collect { dev.nori.music.logged("plugin cast") { casted(it) } } }
        // The queue follows the profile in use: let go as another is switched to, and taken up as a profile
        // opens (at start, after a switch, after Try again). Each its own job: a slow opening holds no other.
        scope.launch {
            nori.settings.effective.map { prefs ->
                val plugin = prefs.server?.takeIf { it.kind is ServerKind.Plugin }
                Triple(prefs.activeServerId, plugin, plugin != null && prefs.offlineMode)
            }.distinctUntilChanged().collect {
                scope.launch { dev.nori.music.logged("queue take up") { takeUp() } }
            }
        }
        // Disable/removal stops the worker in Rust. Drop its mirror too, so pressing Play
        // cannot open a former receiver song locally. Enabling reopens the core in Nori.
        scope.launch {
            nori.plugins.providers.collect { providers ->
                val kind = nori.settings.value.server?.kind
                if (kind is ServerKind.Plugin && providers.isNotEmpty() && providers.none { it.kind == kind }) {
                    discardReceiver()
                }
            }
        }
        scope.launch { nori.openedCore.collect { scope.launch { dev.nori.music.logged("queue take up") { takeUp() } } } }
        // The player is up, with the plugins' layer: a crash from here on is no startup crash for safe mode.
        scope.launch { dev.nori.music.logged("plugins started") { nori.plugins.started() } }
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo) = session.takeUnless { handingOver }

    /** This instance was started before. */
    private var started = false

    /** A cold press going to [MediaButtons]: media3's start finds no session for it. */
    private var handingOver = false

    /**
     * Below Android 12 a play button pressed while nori is not running starts this service itself, as a
     * foreground service: media3 points the session's button at the service while it runs, and at
     * [MediaButtons] only on release, which a killed process never reaches. Such a first start leaves the
     * foreground as media3 does for a press no session takes, and hands the press to [MediaButtons], which
     * starts the service again only with a queue to play; with none, the system would kill the app.
     */
    override fun onStartCommand(intent: android.content.Intent?, flags: Int, startId: Int): Int {
        val cold = !started && Build.VERSION.SDK_INT < 31 && intent?.action == android.content.Intent.ACTION_MEDIA_BUTTON && !intent.hasExtra(HANDED_OVER)
        started = true
        if (!cold) return super.onStartCommand(intent, flags, startId)
        handingOver = true
        // Without the old session's address media3 asks for a session, and with none stops safely.
        try { super.onStartCommand(android.content.Intent(intent).setData(null), flags, startId) } finally { handingOver = false }
        sendBroadcast(android.content.Intent(intent).setClass(this, MediaButtons::class.java).putExtra(HANDED_OVER, true))
        return START_NOT_STICKY
    }

    /**
     * Closed from Recents while nothing plays here (paused, idle, ended, empty) or another device plays: this phone's
     * card goes and the service leaves the foreground at once (a controller still bound, a car, keeps the
     * service up past stopSelf), then it ends; media3's teardown pauses the session's player, another device
     * it shows included. Music playing here goes on.
     */
    override fun onTaskRemoved(rootIntent: android.content.Intent?) {
        Companion.onTaskRemoved()
        if (shown === controls && player.playingBeforeQueue) return
        // Stop and an output failure can both leave playWhenReady set on an idle player.
        val state = shown.playbackState
        if (shown !== elsewhere && shown.playWhenReady && shown.mediaItemCount > 0 &&
            (state == Player.STATE_READY || state == Player.STATE_BUFFERING)) return
        if (closable()) close()
        stopSelf()
    }

    /**
     * This phone's own music, paused or ended after it played here or while it listens along to a jam (the
     * host's Play must find the player): its card carries Close, and it keeps the service in the foreground.
     * A queue only prepared (a car's, restored) has not played.
     */
    private fun closable(): Boolean =
        shown === controls && (sounded || player.following) && player.mediaItemCount > 0 && player.playbackState != Player.STATE_IDLE && (!player.playWhenReady || player.playbackState == Player.STATE_ENDED)

    /**
     * The place is saved and the session stops: idle, it shows no card (setShowNotificationForIdlePlayer), and media3 takes the service out of the foreground.
     * Then it ends: media3 stops the service it started for the music only from onTaskRemoved, so after the card's Close it stayed up in the background
     * (and remote control's poll with it). A controller still bound (the app on screen, a car) keeps it up until it lets go.
     */
    private fun close() {
        persistQueue(push = false)
        controls.stop()
        stopSelf()
    }

    /**
     * Another device plays (or this phone again, null). While it does, the session shows and controls it
     * and this phone's own player is stopped, its output let go: nothing plays or holds the audio here. The
     * service stays in the foreground while that device plays, as for music here.
     */
    private fun mirrored(m: dev.nori.music.ffi.Mirror?) {
        if (m != null) {
            controls.cancelRestore()
            elsewhere.show()
            if (session.player !== elsewhere) {
                dev.nori.music.NoriLog.i("playing on ${m.name}: this phone's player stops")
                player.letGo()
            }
        } else if (session.player === elsewhere) {
            dev.nori.music.NoriLog.i("playing on this phone again")
        }
        pickPlayer()
        showRoute()
        refreshButtons()
        // A shelf widget's tile of the page that plays opens the player, on another device too.
        val page = m?.let { listOf(it.page) }
        if (page != pageThere) {
            pageThere = page
            announce()
        }
    }

    /** The page the queue on another device is from, as last announced; null while this phone plays. */
    private var pageThere: List<dev.nori.music.ffi.model.PageOrigin?>? = null

    /** A plugin's cast started, its device's state changed, or it ended (null): the session shows its device while it runs. */
    private fun casted(c: dev.nori.music.ffi.plugins.Cast?) {
        val target = c?.kind == CastKind.TARGET
        if (targetCast != target) {
            targetCast = target
            if (receiverCore != null) {
                ReceiverJni.casting(player.handle, target)
                player.receiving(!target)
            }
        }
        if (c != null) (casting ?: CastPlayer(controls, nori.plugins).also { casting = it }).show(c)
        pickPlayer()
        // Once the session shows this phone again: the cast's player follows nothing until the next.
        if (c == null) casting?.hide()
        refreshButtons()
    }

    /** The session's player, by where the music plays (the core's `destination`): another device's, the cast's, or this phone's. */
    private fun pickPlayer() {
        val want = when (nori.remotes.destination(nori.plugins.cast.value)) {
            is dev.nori.music.ffi.Destination.Mirroring -> elsewhere
            is dev.nori.music.ffi.Destination.Cast -> casting ?: controls
            else -> controls
        }
        if (session.player === want) return
        dev.nori.music.NoriLog.i("session: shows ${when (want) { elsewhere -> "another device"; controls -> "this phone"; else -> "the cast" }}")
        session.player = want
    }

    /** Whether media3 counts the session in use: playing, or paused for less than its foreground timeout. */
    private var engaged = false
    /** Whether the notification last drawn was for music wanted playing; for the log. */
    private var notifiedPlaying = false
    /** The player sounded since it last stopped (idle): [closable]. */
    private var sounded = false

    /**
     * The mirrored device named in the system's output switcher (RemoteRoute) while the session is engaged:
     * after media3's idle timeout nothing is bound to hold the process up for it.
     */
    private fun showRoute() {
        val mirror = nori.remotes.mirror.value?.takeIf { engaged }
        if (mirror == null) dev.nori.music.remote.RemoteRoute.show(this, null)
        else nori.remotes.ask({ it.devices() }) { devices ->
            dev.nori.music.remote.RemoteRoute.show(this, nori.remotes.mirror.value?.takeIf { engaged }, devices)
        }
    }

    /**
     * This phone's music paused or ended ([closable]) keeps the service in the foreground with its card,
     * however long it waits: out of it, Android stops the service a minute later (app idle), and the session,
     * its card and the lock screen's controls go with it. The card's Close, or Hide where the system has
     * it, stops the session. Only a service already in the foreground is kept there, or a jam guest's (it joins in sight): a first start from the
     * background, which Android 12+ may refuse, is media3's to decide, as is another device's or a cast's
     * card (SystemUI hides those without telling the session). [startInForegroundRequired] is media3's own
     * word ([engaged]).
     */
    override fun onUpdateNotificationAsync(session: MediaSession, startInForegroundRequired: Boolean): ListenableFuture<Void?> {
        val playing = session.player.playWhenReady
        if (startInForegroundRequired != engaged || playing != notifiedPlaying) {
            val item = session.player.currentMediaItem
            dev.nori.music.NoriLog.i("notification: ${if (playing) "playing" else "paused"}${if (startInForegroundRequired) "" else ", past media3's foreground timeout"}, showing ${session.player.currentMediaItemIndex} (${item?.mediaId}) \"${item?.mediaMetadata?.title}\"")
        }
        notifiedPlaying = playing
        engaged = startInForegroundRequired
        nori.remotes.notified(engaged)
        showRoute()
        val foreground = startInForegroundRequired || (closable() && (player.following || inForeground()))
        _held.value = foreground
        return super.onUpdateNotificationAsync(session, foreground)
    }

    // NONE still reports an inactive service. We never request it as a foreground type.
    @Suppress("DEPRECATION")
    private fun inForeground() = Build.VERSION.SDK_INT < 29 || foregroundServiceType != android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_NONE

    override fun onDestroy() {
        dev.nori.music.NoriLog.i("playback service ends")
        nori.remotes.serve(false)
        nori.remotes.notified(false)
        nori.remotes.service = null
        dev.nori.music.remote.RemoteRoute.show(this, null)
        nori.remotes.engine = null
        nori.sync.engine(null)
        nori.sync.playing(false)
        nori.remotes.onGuestQueue = null
        nori.plugins.currentMoment = null
        nori.widgets.onPlaced = null
        sessionPlayer = null
        _held.value = false
        skips = null
        near = null
        keepBeforePairing = null
        rustPlayer = null
        track = null
        observer?.service(false)
        keepQueue(dev.nori.music.ffi.queue.QueueMoment.CLOSING)
        getSystemService(AlarmManager::class.java).cancel(sleepAlarm)
        main.removeCallbacks(measure)
        nori.http.watch.leave(network)
        analyser.release()
        offlineBridge?.abandon()
        offlineBridge = null
        nori.dac.onChanged = {}
        nori.dac.stop()
        nori.outputs.stop()
        if (wifiLock.isHeld) wifiLock.release()
        session.release()
        player.release()
        scope.cancel()
        super.onDestroy()
    }

    // ---- what changes with the track ----

    private val listener = object : Player.Listener {
        override fun onMediaItemTransition(item: MediaItem?, reason: Int) {
            item?.let { observer?.song(it.mediaId) }
            item?.let { i ->
                if (nori.session.deciding()) scope.launch {
                    dev.nori.music.logged("now playing") { withContext(Dispatchers.IO) { nori.session.nowPlaying(i.key) }?.let { player.showAs(i.mediaId, it) } }
                }
            }
            observer?.arrived(player.currentMediaItemIndex, reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO, player.shuffleModeEnabled)
            val looped = reason == Player.MEDIA_ITEM_TRANSITION_REASON_REPEAT
            // The player walked the core's queue itself (explicit songs skipped, each song's volume set):
            // this is only the song the ear arrived on.
            refreshButtons()
            if (player.receiving) {
                announce()
                return
            }
            scrobbler.onTrack(item?.key, if (looped) dev.nori.music.ffi.queue.TrackChange.LOOPED else dev.nori.music.ffi.queue.TrackChange.MOVED, player.isPlaying && player.outputPlaying)
            if (looped) return
            // What a new song asks for is the core's, in one answer (rules.rs song_arrived): the queue saved
            // a moment later, songs fetched for its end, the offline bridge's turn, fetching ahead, and the
            // sleep timer's count.
            val steps = nori.session.songArrived()
            scheduleSave(steps.saveAfterMs)
            scope.launch(Dispatchers.IO) { runCatching { nori.client.lyricsPrefetch() } }
            if (steps.fill) fetchFill()
            if (steps.arrange) arrange()
            offlineBridge?.onSong(steps.bridge)
            announce()
            // The songs after the next are fetched ahead by the engine as the song starts, in the same wake of
            // the network as the next one (nori-engine's one fetcher, measuring them as they come); a few
            // seconds in, whatever is whole on the device and not measured yet is measured from there.
            main.removeCallbacks(measure)
            main.postDelayed(measure, steps.precacheAfterMs)
            if (steps.pauseAtEnd) player.pauseAtEnd(true)
        }

        // A seek moves the lyrics widget's line; the song's own playing on is worked out from the last announce.
        // The engine landing it, or placing the song again where it is heard, is announced too: other devices
        // run the place on from the last word.
        override fun onPositionDiscontinuity(oldPosition: Player.PositionInfo, newPosition: Player.PositionInfo, reason: Int) {
            if (reason == Player.DISCONTINUITY_REASON_SEEK || reason == Player.DISCONTINUITY_REASON_INTERNAL) announce()
        }

        override fun onPlaybackParametersChanged(playbackParameters: androidx.media3.common.PlaybackParameters) = announce()

        override fun onIsLoadingChanged(isLoading: Boolean) {
            if (isLoading && !wifiLock.isHeld) wifiLock.acquire() else if (!isLoading && wifiLock.isHeld) wifiLock.release()
        }

        override fun onIsPlayingChanged(isPlaying: Boolean) {
            // Sound is coming out: whatever failed before it is no longer a run (rules.rs queue_playing).
            if (isPlaying) {
                sounded = true
                if (!player.receiving) nori.session.queuePlaying()
            }
            if (!player.receiving) scrobbler.onPlaying(isPlaying && player.outputPlaying)
            observer?.playing(isPlaying)
            nori.sync.playing(isPlaying)
            announce()
        }

        /**
         * Paused by the listener (or stopped by the queue's rules): the queue is kept at once. Asked here and
         * not on the music stopping, since a player that never sounded (a song whose bytes never came) is
         * paused without ever having played, and a queue skipped through meanwhile was never saved.
         */
        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            if (!playWhenReady) keepQueue(dev.nori.music.ffi.queue.QueueMoment.PAUSED)
            refreshButtons()
        }

        // Kept with the queue, which comes back shuffled and repeating as it was left.
        override fun onShuffleModeEnabledChanged(on: Boolean) { refreshButtons(); remoteState(); prefetchLyrics(); keepQueue(dev.nori.music.ffi.queue.QueueMoment.EDITED) }

        override fun onRepeatModeChanged(repeatMode: Int) { refreshButtons(); remoteState(); keepQueue(dev.nori.music.ffi.queue.QueueMoment.EDITED) }

        override fun onTimelineChanged(timeline: androidx.media3.common.Timeline, reason: Int) {
            if (reason == Player.TIMELINE_CHANGE_REASON_PLAYLIST_CHANGED) {
                pluginMoment()
                if (player.receiving) {
                    remoteState()
                    return
                }
                keepQueue(dev.nori.music.ffi.queue.QueueMoment.EDITED)
                remoteState()
                prefetchLyrics()
                // The queue was edited: what comes next may not be what it was. A song queued to play next
                // is fetched and measured now, while there is time to plan its mix, not when its turn comes:
                // without it AutoMix had nothing to mix it by. The engine fetches it (and the songs after it)
                // as it hears of the edit; this measures what is on the device, once per burst of edits.
                main.removeCallbacks(measure)
                main.postDelayed(measure, timings.measureAfterEditMs)
            }
        }

        override fun onPlayerError(error: androidx.media3.common.PlaybackException) {
            // The player skips or stops by the core's rules itself; what reaches here is its output or the
            // engine failing to start, which trying again would not change.
            observer?.error(generateSequence<Throwable>(error) { it.cause }.joinToString(" <- "))
            dev.nori.music.NoriLog.w("rust player: $error")
        }

        override fun onPlaybackStateChanged(state: Int) {
            if (state == Player.STATE_IDLE) sounded = false
            refreshButtons()
            if (state == Player.STATE_ENDED && !player.receiving) {
                scrobbler.onTrack(null, dev.nori.music.ffi.queue.TrackChange.ENDED, false)
                if (nori.session.deciding()) queueEnded()
            }
        }
    }

    /**
     * The player stopped at a song the network would not bring, the core having said it is the offline
     * bridge's (rules.rs queue_error): the bridge takes it, or it is skipped like any failure; which, and
     * the run of failures, are the core's (bridge.rs bridge_take). Whether the music goes on.
     */
    private fun bridge(): Boolean =
        offlineBridge?.take() ?: nori.session.queueBridgeFailed().also { if (it) skipAfterError() }

    /** The core said to skip a song that will not play (and counted it). */
    private fun skipAfterError() {
        player.seekToNextMediaItem()
        player.prepare()
        player.play()
    }

    /** nori's own buttons and the repeat mode last drawn, and the buttons drawn, so an unrelated change does not rebuild the notification. */
    private var ownShown: dev.nori.music.ffi.model.SessionButtons? = null
    private var repeatShown = -1
    private var buttonsShown: List<NotificationButton>? = null
    private var closeShown = false
    /** A plugin's buttons being asked for; a newer change replaces it. */
    private var buttonsAsked: kotlinx.coroutines.Job? = null

    /** As the player's seal has it: the core's over the queue's record of the song, or as another device playing shows it. */
    private fun currentStarred(item: MediaItem): Boolean = item.key.let { key ->
        if (shown === elsewhere) elsewhere.currentStarred
        else nori.library.songStarred(key, nori.session.queueStarred(key))
    }

    /**
     * The buttons beside previous / play / next. Called when the track, the shuffle flag, repeat, a star or
     * the plugins deciding them change - never on a timer. Which of nori's show is the core's (shown.rs
     * session_buttons_now); while a plugin decides them (the `notification` point) they are its answer,
     * asked off the main thread; what nori's say, ours. Left as they are while the profile is not open.
     */
    private fun refreshButtons() {
        if (!::session.isInitialized) return
        val item = shown.currentMediaItem
        val core = nori.coreNow ?: return
        val own = dev.nori.music.logged("notification buttons") { core.sessionButtonsNow(item != null && currentStarred(item), shown.shuffleModeEnabled) } ?: return
        val repeat = shown.repeatMode
        buttonsAsked?.cancel()
        if (!nori.plugins.decidesButtons.value) {
            showButtons(own.buttons.map { NotificationButton(ButtonPress.Nori(it), null, null) }, own, repeat)
            return
        }
        val mode = when (repeat) {
            Player.REPEAT_MODE_ALL -> dev.nori.music.ffi.plugins.Repeat.ALL
            Player.REPEAT_MODE_ONE -> dev.nori.music.ffi.plugins.Repeat.ONE
            else -> dev.nori.music.ffi.plugins.Repeat.OFF
        }
        buttonsAsked = scope.launch { dev.nori.music.logged("plugin notification buttons") { showButtons(nori.plugins.notificationButtons(item?.key, own, mode), own, repeat) } }
    }

    private fun showButtons(buttons: List<NotificationButton>, own: dev.nori.music.ffi.model.SessionButtons, repeat: Int) {
        val close = closable()
        if (buttons == buttonsShown && own == ownShown && repeat == repeatShown && close == closeShown) return
        buttonsShown = buttons
        ownShown = own
        repeatShown = repeat
        closeShown = close
        val commands = buttons.mapTo(ArrayList(buttons.size + 1)) { commandButton(it, own, repeat) }
        // Some system cards use the first two custom actions in order, ignoring Media3's slot hints.
        if (close) {
            // Keep the seal next to Close. With no seal, preserve the other actions' order.
            if ((buttons.getOrNull(1)?.press as? ButtonPress.Nori)?.button == NoriButton.FAVORITE) {
                commands.add(0, commands.removeAt(1))
            }
            commands.add(0, closeButton())
        }
        session.setMediaButtonPreferences(commands)
    }

    /**
     * Close takes Shuffle's left slot while paused, keeping Favorite on the right. On Android 13 and older a foreground
     * card can be neither hidden nor swiped away.
     */
    private fun closeButton(): CommandButton = CommandButton.Builder(CommandButton.ICON_UNDEFINED).setCustomIconResId(R.drawable.ic_stat_cancel)
        .setDisplayName(nori.language.words.getString(R.string.session_close)).setSessionCommand(SessionCommand(CMD_CLOSE, Bundle.EMPTY))
        .setSlots(CommandButton.SLOT_BACK_SECONDARY, CommandButton.SLOT_OVERFLOW).build()

    /**
     * One button as media3 is given it. nori's seal and shuffle sit in the secondary slots the way other
     * players put them, the rest in the overflow, which a car's now playing lists after them; a plugin's
     * glyph and label stand in for nori's own.
     */
    private fun commandButton(b: NotificationButton, own: dev.nori.music.ffi.model.SessionButtons, repeat: Int): CommandButton {
        val press = b.press
        // Nori's seal, not the system's heart: no icon a controller would draw its own glyph for.
        val (icon, drawn, said, command) = when (press) {
            is ButtonPress.Plugin -> ButtonLook(CommandButton.ICON_UNDEFINED, null, null,
                SessionCommand(CMD_PLUGIN_BUTTON, Bundle().apply { putString(ARG_PLUGIN, press.plugin); putString(ARG_ACTION, press.action) }))
            is ButtonPress.Nori -> when (press.button) {
                NoriButton.FAVORITE -> ButtonLook(CommandButton.ICON_UNDEFINED, if (own.starred) R.drawable.seal else R.drawable.seal_outline,
                    if (own.starred) R.string.session_remove_favourite else R.string.session_add_favourite, SessionCommand(if (own.starred) CMD_UNFAVOURITE else CMD_FAVOURITE, Bundle.EMPTY))
                NoriButton.SHUFFLE -> ButtonLook(if (own.shuffling) CommandButton.ICON_SHUFFLE_ON else CommandButton.ICON_SHUFFLE_OFF, null,
                    if (own.shuffling) R.string.session_shuffle_off else R.string.session_shuffle_on, SessionCommand(CMD_SHUFFLE, Bundle.EMPTY))
                NoriButton.REPEAT -> when (repeat) {
                    Player.REPEAT_MODE_ALL -> ButtonLook(CommandButton.ICON_REPEAT_ALL, null, R.string.car_repeat_all, SessionCommand(CMD_REPEAT, Bundle.EMPTY))
                    Player.REPEAT_MODE_ONE -> ButtonLook(CommandButton.ICON_REPEAT_ONE, null, R.string.car_repeat_one, SessionCommand(CMD_REPEAT, Bundle.EMPTY))
                    else -> ButtonLook(CommandButton.ICON_REPEAT_OFF, null, R.string.car_repeat_off, SessionCommand(CMD_REPEAT, Bundle.EMPTY))
                }
                NoriButton.RADIO -> ButtonLook(CommandButton.ICON_RADIO, null, R.string.car_start_radio, SessionCommand(CMD_RADIO, Bundle.EMPTY))
            }
        }
        val slots = when ((press as? ButtonPress.Nori)?.button) {
            NoriButton.FAVORITE -> intArrayOf(CommandButton.SLOT_FORWARD_SECONDARY, CommandButton.SLOT_OVERFLOW)
            NoriButton.SHUFFLE -> intArrayOf(CommandButton.SLOT_BACK_SECONDARY, CommandButton.SLOT_OVERFLOW)
            else -> intArrayOf(CommandButton.SLOT_OVERFLOW)
        }
        val glyph = b.glyph?.let(::glyphIcon)
        return CommandButton.Builder(if (glyph != null) CommandButton.ICON_UNDEFINED else icon)
            .apply { (glyph ?: drawn)?.let(::setCustomIconResId) }
            .setDisplayName(b.label ?: said?.let { nori.language.words.getString(it) }.orEmpty())
            .setSessionCommand(command).setSlots(*slots).build()
    }

    /** nori's icon for a button (a media3 constant, else a drawable), its words and its command. */
    private data class ButtonLook(val icon: Int, val drawn: Int?, val said: Int?, val command: SessionCommand)

    /** A plugin's glyph as the notification draws it: the app's Iconoir glyphs, the seal for a heart. */
    private fun glyphIcon(g: Glyph): Int = when (g) {
        Glyph.SPARKLE -> R.drawable.car_new
        Glyph.INFO -> R.drawable.glyph_info
        Glyph.SHARE -> R.drawable.glyph_share
        Glyph.LINK -> R.drawable.glyph_link
        Glyph.SEARCH -> R.drawable.glyph_search
        Glyph.HEART -> R.drawable.seal_outline
        Glyph.DOWNLOAD -> R.drawable.car_download
        Glyph.ADD -> R.drawable.car_add_to_queue
        Glyph.PLAY -> R.drawable.glyph_play
        Glyph.TUNE -> R.drawable.glyph_tune
        Glyph.HEADPHONES -> R.drawable.glyph_headphones
        Glyph.SPEAKER -> R.drawable.glyph_speaker
        Glyph.BATTERY -> R.drawable.glyph_battery
        Glyph.TOUCH -> R.drawable.glyph_touch
        Glyph.TIMER -> R.drawable.glyph_timer
        Glyph.GAUGE -> R.drawable.glyph_gauge
        Glyph.WAVE -> R.drawable.glyph_wave
        Glyph.BLUETOOTH -> R.drawable.glyph_bluetooth
        Glyph.GEAR -> R.drawable.glyph_gear
        Glyph.GLOBE -> R.drawable.glyph_globe
        Glyph.KEY -> R.drawable.glyph_key
        Glyph.PERSON -> R.drawable.car_artists
    }

    /** Tells the remote control (if it is on) the player changed; a null check otherwise. */
    private fun remoteState() {
        nori.remotes.played(player::remotePlayed)
    }

    /** What another device asks of this one through the remote control, done to the player as the session's controllers would. */
    private val remotePlayer = object : dev.nori.music.ffi.RemotePlayer {
        override fun stopCast() {
            nori.plugins.castTook(dev.nori.music.ffi.plugins.CastButton.STOP)
        }

        override fun apply(op: dev.nori.music.ffi.remote.Op) {
            when (op) {
                dev.nori.music.ffi.remote.Op.Play -> { if (controls.playbackState == Player.STATE_IDLE) controls.prepare(); controls.play() }
                dev.nori.music.ffi.remote.Op.Pause -> controls.pause()
                is dev.nori.music.ffi.remote.Op.Seek -> controls.seekTo(op.ms)
                dev.nori.music.ffi.remote.Op.Next -> controls.seekToNext()
                dev.nori.music.ffi.remote.Op.Previous -> controls.seekToPrevious()
                is dev.nori.music.ffi.remote.Op.Jump -> { controls.seekToDefaultPosition(op.index.toInt()); if (controls.playbackState == Player.STATE_IDLE) controls.prepare(); controls.play() }
                is dev.nori.music.ffi.remote.Op.Remove -> controls.removeMediaItem(op.index.toInt())
                dev.nori.music.ffi.remote.Op.Clear -> controls.clearUpcoming()
                dev.nori.music.ffi.remote.Op.RestoreCleared -> controls.restoreAll()
                // Playback handed on meanwhile is another device's: this one's queue stays as it is.
                is dev.nori.music.ffi.remote.Op.RestoreQueue -> if (nori.remotes.mirror.value == null) controls.restoreQueue(op.id)
                is dev.nori.music.ffi.remote.Op.DismissQueue -> controls.dismissQueue(op.id, op.back)
                is dev.nori.music.ffi.remote.Op.Move -> controls.moveMediaItem(op.from.toInt(), op.to.toInt())
                // Where it was, if the core still has it as taken out (MediaItems.restored), else at its index.
                is dev.nori.music.ffi.remote.Op.Restore -> {
                    // The other device's record of it is a short one; the core still has the whole.
                    val whole = nori.session.queueSongs(listOf(op.song.key)).firstOrNull()?.takeIf { it.title.isNotEmpty() }
                    controls.addMediaItem(op.index.toInt().coerceIn(0, controls.mediaItemCount), (whole?.let { held(listOf(it)) } ?: items(listOf(op.song))).single().restored())
                    if (controls.playbackState == Player.STATE_IDLE) controls.prepare()
                }
                is dev.nori.music.ffi.remote.Op.Add -> {
                    controls.addMediaItems(items(op.songs).map { it.queued(if (op.next) dev.nori.music.ffi.queue.Hand.NEXT else dev.nori.music.ffi.queue.Hand.LAST) })
                    if (controls.playbackState == Player.STATE_IDLE) controls.prepare()
                }
                is dev.nori.music.ffi.remote.Op.Replace -> controls.handed(op)
                is dev.nori.music.ffi.remote.Op.Volume -> dev.nori.music.remote.Remotes.setVolume(this@PlaybackService, op.percent.toInt())
                is dev.nori.music.ffi.remote.Op.CastTo -> scope.launch {
                    dev.nori.music.logged("remote cast") { nori.plugins.castTo(dev.nori.music.ffi.plugins.CastTarget(op.output.plugin, op.output.id, op.output.name, dev.nori.music.ffi.plugins.CastLook.SPEAKER)) }
                }
                is dev.nori.music.ffi.remote.Op.Shuffle -> controls.shuffleModeEnabled = op.on
                is dev.nori.music.ffi.remote.Op.Repeat -> controls.repeatMode = op.mode.toInt()
                is dev.nori.music.ffi.remote.Op.QueueMode -> {
                    val before = nori.settings.value.autoMix
                    dev.nori.music.logged("setting from another device") { nori.settings.core.settingSet(op.name, op.value) }?.let {
                        nori.settings.took(it)
                        nori.downloads.offerOnSwitch(before, it.prefs.autoMix)
                    }
                }
                is dev.nori.music.ffi.remote.Op.Star -> scope.launch(start = CoroutineStart.UNDISPATCHED) {
                    runCatching { nori.remotes.starFromAfar(op) }.onFailure { dev.nori.music.NoriLog.w("star from another device failed: $it") }
                }
                // The core keeps transfers, pages, time exchanges, lyrics timing and jam ops to itself.
                is dev.nori.music.ffi.remote.Op.LibraryMarks, is dev.nori.music.ffi.remote.Op.Transfer, is dev.nori.music.ffi.remote.Op.Page, is dev.nori.music.ffi.remote.Op.Clock, is dev.nori.music.ffi.remote.Op.LyricsTiming, is dev.nori.music.ffi.remote.Op.Request,
                is dev.nori.music.ffi.remote.Op.Decide, is dev.nori.music.ffi.remote.Op.Promote, is dev.nori.music.ffi.remote.Op.Kick, is dev.nori.music.ffi.remote.Op.Admit, is dev.nori.music.ffi.remote.Op.JamSet, is dev.nori.music.ffi.remote.Op.JamEnd -> {}
            }
            remoteState()
        }
    }

    private fun announce() {
        pluginMoment()
        remoteState()
        val providers = nori.widgets.providers
        if (providers.isEmpty()) return
        val m = player.currentMediaItem?.mediaMetadata
        val key = player.currentMediaItem?.takeUnless { it.isRadio }?.key
        val state = android.content.Intent(ACTION_STATE)
            .putExtra(EXTRA_TITLE, m?.title?.toString()).putExtra(EXTRA_ARTIST, m?.artist?.toString()).putExtra(EXTRA_PLAYING, player.isPlaying)
            .putExtra(EXTRA_SOURCE, key?.source).putExtra(EXTRA_ID, key?.id ?: player.currentMediaItem?.mediaId).putExtra(EXTRA_COVER, m?.artworkUri?.let { a -> CarArt.coverOf(a)?.let { (id, size) -> nori.library.coverUrl(id, size) } ?: a.toString() })
            .putExtra(EXTRA_POSITION, player.currentPosition).putExtra(EXTRA_AT, android.os.SystemClock.elapsedRealtime())
            .putExtra(EXTRA_SPEED, player.playbackParameters.speed)
        for (provider in providers) sendBroadcast(state.setClassName(this, provider))
    }

    /**
     * DSP, crossfade, speed, offload and bit-perfect constrain each other. The player puts the core's policy
     * over its own chain (nori-engine's `apply`): it is handed the settings and what only the platform sees
     * of the output (something USB, a DAC playing bit-perfect), and takes offload, speed, silence skipping
     * and the transitions from them.
     */
    private fun applyAudio(p: StoredPrefs) {
        nori.dac.setEnabled(p.bitPerfect)
        player.setOutput(nori.outputs.usb.value, nori.dac.state.value.bitPerfect)
        player.applySettings()
        // AutoMix has nothing to plan from until the tracks coming up have been measured, which was only
        // ever started by the queue moving: switched on in the middle of a song, the first mix it could
        // have made was two boundaries away.
        main.removeCallbacks(measure)
        main.postDelayed(measure, timings.measureAfterSettingsMs)
    }

    /**
     * What the session (notification, headset, our UI, Android Auto) actually controls: the player plus the
     * configured manners. How each control sounds (the fades, the dip around a switch) is nori-engine's.
     */
    private inner class Controls(p: Player) : ForwardingPlayer(p) {
        /**
         * A jam guest's control goes by its role (the core's `jam_press`, Spotify's Jam): to the host's
         * playback, which this phone follows, or to this phone's own listening ([here]: a guest's pause
         * holds it, play joins the jam again where it is); else nowhere. Anyone else's acts [here].
         */
        private fun jam(op: dev.nori.music.ffi.remote.Op, here: () -> Unit) = if (nori.remotes.isGuest()) nori.remotes.jamPress(op, here) else here()

        /** The host's list index for this player's item [at] (its items are the host's, in play order). */
        private fun hostIndex(at: Int): UInt? = nori.remotes.jamPlaying.value?.rows?.getOrNull(at)?.index

        /** A jump to item [at]: the host's, for a jam guest. */
        private fun jump(at: Int, here: () -> Unit) {
            restoring?.cancel()
            if (!nori.remotes.isGuest()) return here()
            val m = nori.remotes.jamPlaying.value ?: return
            hostIndex(at)?.let { jam(dev.nori.music.ffi.remote.Op.Jump(it, m.rev), here) }
        }

        override fun play() = jam(dev.nori.music.ffi.remote.Op.Play) {
            // Stopped (the notification swiped away, a controller's stop), restored or failed: prepared again here.
            if (wrappedPlayer.playbackState == Player.STATE_IDLE && wrappedPlayer.mediaItemCount > 0) wrappedPlayer.prepare()
            super.play()
        }
        override fun pause() = jam(dev.nori.music.ffi.remote.Op.Pause) { super.pause() }
        override fun seekTo(positionMs: Long) = jam(dev.nori.music.ffi.remote.Op.Seek(positionMs.coerceAtLeast(0))) { super.seekTo(positionMs) }
        override fun seekTo(mediaItemIndex: Int, positionMs: Long) =
            if (mediaItemIndex == currentMediaItemIndex) seekTo(positionMs) else jump(mediaItemIndex) { super.seekTo(mediaItemIndex, positionMs) }
        override fun seekToDefaultPosition(mediaItemIndex: Int) = jump(mediaItemIndex) { super.seekToDefaultPosition(mediaItemIndex) }

        /**
         * A skip the user asked for while the music is paused starts it (nori_queue's
         * skip_plays). Only the buttons go through here - the service's own skips (an explicit track, a
         * track that will not play) call the player underneath, so a queue that was paused stays paused
         * while it steps over them.
         */
        private fun andPlay(next: Boolean, action: () -> Unit) {
            if (player.receiving) return player.receiverSkip(next)
            action()
            if (dev.nori.music.ffi.queue.skipPlays(playWhenReady)) play()
        }

        // The queue is the core's (crates/queue/src/playlist.rs): each change is made there first, and
        // the player is told the same change; it reads the core's play order itself.
        override fun addMediaItem(mediaItem: MediaItem) = addMediaItems(Int.MAX_VALUE, listOf(mediaItem))
        override fun addMediaItem(index: Int, mediaItem: MediaItem) = addMediaItems(index, listOf(mediaItem))
        override fun addMediaItems(mediaItems: List<MediaItem>) = addMediaItems(Int.MAX_VALUE, mediaItems)
        override fun addMediaItems(index: Int, mediaItems: List<MediaItem>) {
            if (mediaItems.isEmpty()) return
            letGo()
            if (useReceiver()) {
                ReceiverJni.enqueue(player.handle, Array(mediaItems.size) { mediaItems[it].mediaId }, mediaItems.first().queuedAs() == Hand.NEXT)
                return
            }
            claim()
            // An undo puts the song back where it was, if the core still has it as the one taken out.
            val back = mediaItems.singleOrNull()?.takeIf { it.isRestored() }?.let { nori.session.playlistRestore(it.key) }?.takeIf { it.at != null }
            val hands = mediaItems.map { it.queuedAs() ?: Hand.NO }
            // A song added by hand takes the place of autofill's copy of it.
            if (back == null) player.removeAll(nori.session.playlistDropAuto(ids(mediaItems), hands).map { it.toInt() })
            // Where they go (after the playing song when added by hand, else where the controller asked)
            // is the core's; each item says how it came.
            val at = index.coerceIn(0, wrappedPlayer.mediaItemCount).toUInt()
            val c = back ?: nori.session.playlistTake(at, ids(mediaItems), hands)
            super.addMediaItems(c.at?.toInt() ?: at.toInt(), mediaItems)
        }

        // A fresh evening: the parked online queue from a bridge is not part of this request.
        override fun setMediaItem(mediaItem: MediaItem) = setMediaItems(listOf(mediaItem))
        override fun setMediaItem(mediaItem: MediaItem, resetPosition: Boolean) = setMediaItems(listOf(mediaItem), resetPosition)
        override fun setMediaItem(mediaItem: MediaItem, startPositionMs: Long) = setMediaItems(listOf(mediaItem), 0, startPositionMs)
        override fun setMediaItems(mediaItems: List<MediaItem>) = setMediaItems(mediaItems, C.INDEX_UNSET, C.TIME_UNSET)
        override fun setMediaItems(mediaItems: List<MediaItem>, resetPosition: Boolean) =
            if (resetPosition) setMediaItems(mediaItems, C.INDEX_UNSET, C.TIME_UNSET) else setMediaItems(mediaItems, wrappedPlayer.currentMediaItemIndex, wrappedPlayer.currentPosition)
        override fun setMediaItems(mediaItems: List<MediaItem>, startIndex: Int, startPositionMs: Long) {
            letGo()
            if (useReceiver()) {
                // Media3 reapplies an empty resumption result before Play. Only an explicit clear edits the queue.
                if (mediaItems.isNotEmpty()) {
                    val shuffle = mediaItems.first().receiverShuffle() ?: wrappedPlayer.shuffleModeEnabled
                    ReceiverJni.play(player.handle, Array(mediaItems.size) { mediaItems[it].mediaId }, startIndex.coerceIn(0, mediaItems.lastIndex), shuffle)
                }
                return
            }
            claim()
            val hands = mediaItems.map { it.queuedAs() ?: Hand.NO }
            if (wrappedPlayer.mediaItemCount > 0) {
                replacing(mediaItems.getOrNull(startIndex)?.isKept() == true) {
                    val added = mediaItems.filterIndexed { i, _ -> hands[i] == Hand.NEXT || hands[i] == Hand.LAST }
                    if (added.isEmpty()) emptyList() else added.keys()
                }
            }
            install(mediaItems, startIndex, startPositionMs, hands = hands)
        }

        /** The queue held is about to go: one with songs added by hand can be restored, unless they are all among [handed], those of the new one. */
        private inline fun replacing(continues: Boolean, handed: () -> List<ItemKey> = { emptyList() }) {
            // The queue that comes is the newer wish.
            restoring?.cancel()
            if (nori.settings.effective.value.offerPreviousQueue) holder?.core?.queueReplaced(heard(), place(), handed(), continues)
        }

        /** [replacing] for a queue about to be edited into another in place, its shuffle still as it was. */
        fun replacedInPlace() { if (!player.receiving) replacing(continues = true) }

        /** The entry [place] is in: during a mix the player is already on the next one. */
        private fun heard(): ULong? = RustPlayerJni.heardEntry(player.handle).takeIf { it >= 0 }?.toULong()

        /** Where the queue held goes on from: a song played out starts again rather than at its end. */
        private fun place(): ULong = if (playbackState == Player.STATE_ENDED) 0uL else currentPosition.coerceAtLeast(0).toULong()

        /** [mediaItems] as the new queue, shuffled as the player is set now ([shuffle]) or as they say. */
        private fun install(mediaItems: List<MediaItem>, startIndex: Int, startPositionMs: Long, shuffle: Boolean = wrappedPlayer.shuffleModeEnabled, hands: List<Hand> = mediaItems.map { it.queuedAs() ?: Hand.NO }) {
            offlineBridge?.abandon()
            // A list shuffled ahead (a weighted shuffle, a saved queue) plays in its order (MediaItems.shuffled).
            val order = mediaItems.firstOrNull()?.shuffledAs()
            // The page it was started from, if any (MediaItems.origin): a new queue replaces the last one's.
            val origin = mediaItems.firstOrNull()?.origin()
            val c = if (order != null) nori.session.playlistSetShuffled(ids(mediaItems), order.map { it.toUInt() }, startIndex.takeIf { it >= 0 }?.toUInt(), origin)
            else nori.session.playlistSet(ids(mediaItems), startIndex.coerceAtMost(mediaItems.size - 1).takeIf { it >= 0 }?.toUInt(), shuffle, origin)
            // Songs that say how they came in (a saved queue's, MediaItems.queued) keep it.
            if (hands.any { it != Hand.NO }) nori.session.playlistMark(hands)
            if (shuffle != wrappedPlayer.shuffleModeEnabled) super.setShuffleModeEnabled(shuffle)
            super.setMediaItems(mediaItems, c.at?.toInt() ?: 0, if (startIndex == C.INDEX_UNSET) C.TIME_UNSET else startPositionMs)
            onQueueSet?.invoke()
            if (c.follows) follow()
            if (c.shuffled) arrange()
        }
        /**
         * A queue handed over from another device: its songs, place, play order, shuffle and repeat, as
         * they were there (nori-queue `playlist_handed`), playing or paused as it was.
         */
        fun handed(op: dev.nori.music.ffi.remote.Op.Replace) {
            if (op.songs.isEmpty()) return
            letGo()
            if (useReceiver()) {
                player.playReceived(op.songs, op.index.toInt(), op.shuffle)
                if (!op.play) player.pause()
                return
            }
            claim()
            val made = items(op.songs).toMutableList()
            val at = op.index.toInt().coerceIn(0, made.lastIndex)
            // The song playing here with another list around it (a tap on it from afar): it goes on.
            val goesOn = op.play && !op.shuffle && playWhenReady && playbackState == Player.STATE_READY &&
                currentMediaItem?.key == made[at].key && kotlin.math.abs(currentPosition - op.positionMs) < GOES_ON_MS
            replacing(goesOn) {
                op.marks?.let { m -> if (m.started) {
                    val auto = m.auto.toSet()
                    op.songs.mapIndexedNotNull { i, song -> song.key.takeUnless { i.toUInt() in auto } }
                } else m.queued.mapNotNull { op.songs.getOrNull(it.toInt())?.key } }.orEmpty()
            }
            offlineBridge?.abandon()
            if (goesOn) made[at] = made[at].kept()
            val from = if (goesOn) currentPosition else op.positionMs
            val c = nori.session.playlistHanded(ids(made), at.toUInt(), op.order, op.shuffle, op.repeat, op.marks)
            super.setRepeatMode(op.repeat.toInt())
            super.setShuffleModeEnabled(op.shuffle)
            // Apply a pause before Media3 replaces the list. Otherwise a playing
            // receiver starts opening the new song before the pause reaches it.
            if (!op.play) playWhenReady = false
            super.setMediaItems(made, c.at?.toInt() ?: 0, from)
            onQueueSet?.invoke()
            // Saved at once: the device it came from has given it away.
            persistQueue(false)
            prepare()
            playWhenReady = op.play
        }

        /** The user (or a controller) empties the queue: the profile in use's queue is the empty one. */
        override fun clearMediaItems() {
            letGo()
            if (useReceiver()) return ReceiverJni.clear(player.handle)
            claim()
            dropAll()
        }

        /** Empties the queue session and the player at once, owned by no one's decision here. */
        fun dropAll() {
            offlineBridge?.abandon()
            nori.session.playlistSet(emptyList(), null, false, null)
            super.clearMediaItems()
            onQueueSet?.invoke()
        }
        /** Everything after the song playing in play order leaves (the core's `playlist_clear_upcoming`), and the player's same songs. */
        fun clearUpcoming() {
            if (player.receiving) return ReceiverJni.clear(player.handle)
            player.removeAll(nori.session.playlistClearUpcoming().map { it.toInt() })
        }

        /** The undo of the last removal: its songs back where they were (the core's `playlist_restore_all`). */
        fun restoreAll() {
            if (player.receiving) return
            val back = nori.session.playlistRestoreAll()
            if (back.isEmpty()) return
            player.putBack(back.map { it.at.toInt() }.zip(items(back.map { it.song })))
            if (playbackState == Player.STATE_IDLE) prepare()
        }

        /** A restore being read; anything else played or picked meanwhile cancels it. */
        private var restoring: kotlinx.coroutines.Job? = null

        fun cancelRestore() { restoring?.cancel() }

        /**
         * Previous queue [id] back as it was (the core's `previous_load`), and the one held in its place. It
         * plays on while music plays and waits paused otherwise. Read and made off the main thread; a queue
         * installed meanwhile, or another profile's, stays.
         */
        fun restoreQueue(id: Long) {
            val h = holder ?: return
            val core = h.core ?: return
            if (player.receiving || nori.remotes.mirror.value != null || core.previousQueue()?.id != id) return
            restoring?.cancel()
            restoring = scope.launch {
                val q = withContext(saves) { dev.nori.music.logged("previous queue") { core.previousLoad(id) } }
                val items = q?.let { withContext(Dispatchers.Default) { resumed(it).toMutableList() } }
                if (holder !== h || h.core !== core || player.receiving || nori.remotes.mirror.value != null) return@launch
                val playedOut = playbackState == Player.STATE_ENDED
                val entry = heard()
                val continues = core.previousContinues(entry)
                if (q == null || items.isNullOrEmpty() || !core.previousSwap(id, entry, place())) {
                    // No longer on offer: the page stops offering it.
                    onQueueSet?.invoke()
                    return@launch
                }
                // Nothing plays any more, though the player would still play what is set.
                if (playedOut) player.pause()
                val at = q.index.toInt()
                // Both queues are on the same song after a tap on the one playing in a list: it goes on.
                val goesOn = continues && !playedOut && currentMediaItem?.key == items[at].key
                if (goesOn) items[at] = items[at].kept()
                nori.session.playlistRepeat(q.repeat)
                super.setRepeatMode(q.repeat.toInt())
                install(items, at, if (goesOn) currentPosition else q.positionMs.toLong(), q.order != null)
                if (playbackState == Player.STATE_IDLE && playWhenReady) prepare()
                keepQueue(dev.nori.music.ffi.queue.QueueMoment.EDITED)
                restoring = null
                scope.launch {
                    dev.nori.music.logged("queue favourites") { nori.library.queueFavourites() }
                    onQueueSet?.invoke()
                }
            }
        }

        /** Previous queue [id] is offered no more, or ([back]) offered again just after. */
        fun dismissQueue(id: Long, back: Boolean) {
            val core = holder?.core ?: return
            val changed = if (back) core.previousPutBack(id) else core.previousDismiss(id)
            if (changed) previousChanged()
        }

        /** Remove an active offer as soon as restore is disabled. */
        fun previousOfferChanged() {
            // The profile can have read its offer while the current queue is still loading.
            val core = holder?.core ?: nori.coreNow ?: return
            if (core.previousOfferChanged()) {
                restoring?.cancel()
                previousChanged()
            }
        }

        private fun previousChanged() {
            keepQueue(dev.nori.music.ffi.queue.QueueMoment.EDITED)
            onQueueSet?.invoke()
            remoteState()
        }

        override fun removeMediaItem(index: Int) = removeMediaItems(index, index + 1)
        override fun removeMediaItems(fromIndex: Int, toIndex: Int) {
            if (player.receiving) {
                for (i in (fromIndex until toIndex.coerceAtMost(mediaItemCount)).reversed()) ReceiverJni.remove(player.handle, i)
                return
            }
            val change = nori.session.playlistRemove(fromIndex.toUInt(), toIndex.toUInt())
            player.removeFromQueue(fromIndex, toIndex, change.at?.toInt())
        }
        override fun moveMediaItem(currentIndex: Int, newIndex: Int) = moveMediaItems(currentIndex, currentIndex + 1, newIndex)
        override fun moveMediaItems(fromIndex: Int, toIndex: Int, newIndex: Int) {
            // A jam guest's move is the host's queue's, which this phone's follows.
            if (nori.remotes.isGuest()) {
                val m = nori.remotes.jamPlaying.value ?: return
                val (from, to) = hostIndex(fromIndex) to hostIndex(newIndex)
                if (from != null && to != null && toIndex == fromIndex + 1) jam(dev.nori.music.ffi.remote.Op.Move(from, to, m.rev)) {}
                return
            }
            if (player.receiving) {
                val count = toIndex.coerceAtMost(mediaItemCount) - fromIndex
                val at = newIndex.coerceAtMost(mediaItemCount - count)
                // Moving right shifts the entries still to move, so start at the far end.
                val range = 0 until count
                for (i in if (at > fromIndex) range.reversed() else range) ReceiverJni.move(player.handle, fromIndex + i, at + i)
                return
            }
            if (nori.session.playlistMove(fromIndex.toUInt(), toIndex.toUInt(), newIndex.toUInt())) {
                super.moveMediaItems(fromIndex, toIndex, newIndex)
            } else {
                player.playOrderChanged()
            }
        }
        /** Shuffle keeps history, the current song and the hand-added run after it in place. */
        override fun setShuffleModeEnabled(shuffleModeEnabled: Boolean) {
            if (player.receiving) return ReceiverJni.shuffle(player.handle, shuffleModeEnabled)
            val c = nori.session.playlistShuffle(shuffleModeEnabled)
            super.setShuffleModeEnabled(shuffleModeEnabled)
            if (shuffleModeEnabled) arrange()
            if (c.follows) follow()
        }
        override fun setRepeatMode(repeatMode: Int) {
            if (player.receiving) return ReceiverJni.repeat(player.handle, repeatMode)
            nori.session.playlistRepeat(repeatMode.toUByte())
            super.setRepeatMode(repeatMode)
        }

        override fun seekToNext() = jam(dev.nori.music.ffi.remote.Op.Next) { observer?.skipped(currentMediaItemIndex); andPlay(true) { super.seekToNext() } }
        override fun seekToNextMediaItem() = jam(dev.nori.music.ffi.remote.Op.Next) { observer?.skipped(currentMediaItemIndex); andPlay(true) { super.seekToNextMediaItem() } }
        override fun seekToPreviousMediaItem() = jam(dev.nori.music.ffi.remote.Op.Previous) { observer?.skipped(currentMediaItemIndex); andPlay(false) { super.seekToPreviousMediaItem() } }
        // Well into a song this goes back to 0:00 rather than to the song before (media3's own rule,
        // three seconds: nori_player::queue::previous_restarts),
        // which paused means: start this one again, from the top, playing.
        override fun seekToPrevious() = jam(dev.nori.music.ffi.remote.Op.Previous) {
            andPlay(false) {
                observer?.skipped(currentMediaItemIndex)
                if (!nori.session.queuePreviousRestarts(currentPosition, hasPreviousMediaItem()) && hasPreviousMediaItem()) super.seekToPreviousMediaItem()
                else super.seekToPrevious()
            }
        }
    }

    private fun ids(items: List<MediaItem>): List<ItemKey> = items.keys()

    /**
     * A change the core made to its queue on its own (the offline bridge), made to the player the same
     * way: ranges out, songs in, then the jump, and playing.
     */
    private fun applyEdit(e: dev.nori.music.ffi.queue.QueueEdit) {
        if (player.receiving) return
        for (k in e.remove.indices step 2) player.removeMediaItems(e.remove[k].toInt(), e.remove[k + 1].toInt())
        if (e.songs.isNotEmpty()) player.addMediaItems(e.at.toInt(), held(e.songs))
        e.seek?.let { player.seekTo(it.toInt(), C.TIME_UNSET); player.prepare(); player.play() }
    }

    /**
     * Measures the track playing and the two after it, unless they have been measured before. AutoMix
     * plans a transition from both halves' analyses, and until this existed the only way to get one was
     * to have played the track through: the first time two songs met they were faded rather than mixed,
     * and the plan for the boundary the listener was already in the middle of arrived too late to use.
     * Lyrics' timing and volume leveling read of the same measurement: which songs are measured, and how far,
     * is the core's say (crates/queue/src/measuring.rs). It never fetches anything (see AutoMixPrefetch). Asked again with the same songs, it does nothing.
     */
    /** The account's: a jam guest plays its host's transitions. */
    private fun analyseAhead() { if (nori.rules.measures) analyser.update() }

    private fun prefetchLyrics() {
        if (player.receiving) return
        scope.launch(Dispatchers.IO) { runCatching { nori.client.lyricsPrefetch() } }
    }

    /**
     * Keeps the music going past the end of the queue. When to fetch (the end in sight, two songs left
     * at most, one fetch at a time; never for a radio stream or a repeating queue), what it carries on
     * from (the queue's last song) and whether a next pressed meanwhile is still wanted (within two
     * seconds of the last press, once) are the core's
     * (crates/queue/src/autofill.rs over nori_player::queue::Refill, asked as a song arrives), and so is
     * what comes - the user's choice twice over, and every route reads the library, so this never makes
     * octo-fiesta download a provider track.
     */
    private fun fetchFill() = scope.launch {
        if (player.receiving) return@launch
        val asked = holder
        val end = nori.session.queueEnd()
        val reply = dev.nori.music.logged("autofill") { nori.library.autofill() }
        if (player.receiving || holder !== asked) return@launch
        if (reply == null) {
            nori.session.autofillFailed(end)
            return@launch
        }
        dev.nori.music.logged("autofill arrived") {
            // No suspension between the core's queue edit and its mirror in the player.
            letGo()
            if (player.receiving || holder !== asked) return@launch
            val (client, fresh) = reply
            val added = client.autofillArrived(end, fresh) ?: return@launch
            claim()
            player.addMediaItems(added.at.toInt(), held(added.songs).map { it.queued(Hand.AUTO) })
            if (added.skip) player.seekToNextMediaItem()
            else if (nori.remotes.mirror.value == null) player.resumeAfterRefill(end.after)
        }
    }

    /**
     * The queue was started from a page whose songs were still coming (a long playlist of a provider's,
     * page by page): the rest join it once the page is whole, where the core put them (the core's
     * `queue_follow`), and the player takes the same change. A queue that played out meanwhile plays on.
     */
    private fun follow() = scope.launch {
        val asked = holder
        dev.nori.music.logged("queue follow") {
            val followed = nori.library.queueFollow() ?: return@launch
            if (player.receiving || holder !== asked) return@launch
            applyEdit(followed.edit)
            player.resumeAfterRefill(followed.after)
        }
    }

    /** The next songs of a shuffled queue put in an order that mixes, with AutoMix on (the core's `playlist_arrange`). */
    private fun arrange() = scope.launch {
        if (withContext(Dispatchers.Default) { nori.session.playlistArrange() }) player.playOrderChanged()
    }

    /** The queue played out: a plugin may say what plays now (the core's `Client::queue_ended`). */
    private fun queueEnded() = scope.launch {
        if (player.receiving) return@launch
        val asked = holder
        val end = nori.session.queueEnd()
        dev.nori.music.logged("queue ended") {
            val songs = nori.library.queueEnded(end.last)
            if (player.receiving || holder !== asked || songs.isEmpty() || player.playbackState != Player.STATE_ENDED) return@launch
            letGo()
            val at = nori.session.appendAfterEnd(end, songs.map { it.key }) ?: return@launch
            claim()
            player.addMediaItems(at.toInt(), held(songs).map { it.queued(Hand.AUTO) })
            player.resumeAfterRefill(end.after)
        }
    }

    /** Next with nothing after: fetch, and take the skip when the songs land (the core remembers the press). */
    private fun fillThenNext() {
        if (player.receiving) return controls.seekToNext()
        when (nori.session.autofillNext()) {
            FillNext.SKIP -> player.seekToNextMediaItem()
            FillNext.FETCH -> fetchFill()
            FillNext.WAIT -> {}
        }
    }

    // ---- the queue outlives the process ----

    /** When the queue is saved, and handed to the server, is the core's (rules.rs queue_keep). */
    private fun keepQueue(moment: dev.nori.music.ffi.queue.QueueMoment) {
        if (receiverCore != null) return
        val k = dev.nori.music.ffi.queue.queueKeep(moment)
        if (k.saveAfterMs > 0) scheduleSave(k.saveAfterMs) else persistQueue(k.push)
    }

    private fun scheduleSave(afterMs: Long) {
        main.removeCallbacks(saveQueue)
        main.postDelayed(saveQueue, afterMs)
    }

    private fun persistQueue(push: Boolean): kotlinx.coroutines.Job? {
        main.removeCallbacks(saveQueue)
        if (receiverCore != null) return null
        val h = holder ?: return null
        val core = h.core ?: return null
        // The queue is the core's (crates/queue/src/playlist.rs), taken now in one look, in the step that
        // reads whose it is: saved on the disk's lane, it is this profile's queue whatever the session holds
        // by then. Only the place in the song is the player's.
        val now = core.queueNow()
        val current = player.currentMediaItem?.key
        val position = player.currentPosition.coerceAtLeast(0)
        // Not a child of the service's scope: the save made as the service closes runs after the scope is
        // cancelled, and was lost with it, leaving the queue where it was saved before.
        return scope.launch(saves + NonCancellable) {
            dev.nori.music.logged("queue save") { if (saved(h.key)) core.queueKeep(now, position.toULong()) }
            // What the server is handed (only with scrobbling on, radio left out) is the core's too, read there.
            dev.nori.music.logged("queue push") { if (push && nori.rules.subsonic) nori.library.pushQueue(current, position) }
        }
    }

    /** Whether profile [key] is still saved: a removed one's queue is not written back. */
    private fun saved(key: String) = nori.settings.value.servers.any { it.id == key }

    /**
     * Another profile is in use than the queue last followed: the queue held is saved to its own profile,
     * from a look taken in this step (not at all when that profile was removed, or never opened), and the
     * queue session and the player let go of whatever they hold, at once. Called first by every step that installs a queue
     * ([Controls]) and by [takeUp], so a queue is never installed over another profile's, and never saved as
     * the wrong one's. No waiting: it runs on the main thread in one step.
     */
    private fun letGo() {
        val key = nori.settings.value.activeServerId
        if (followed == key) return
        checkedCore = null
        followed = key
        main.removeCallbacks(saveQueue)
        val h = holder
        val core = h?.core
        closeReceiver()
        val now = core?.queueNow()
        val position = player.currentPosition.coerceAtLeast(0)
        holder = null
        // Another profile in use plays nothing until asked: not wanting to play is set here, in this step,
        // not left to the engine's word that it stopped with nothing to play, which comes on its own time
        // and may come after the next queue is installed (which would then play, "as it was").
        player.pause()
        // Idle, so the next profile's restored queue waits for play, as at start: no notification until then.
        player.stop()
        controls.dropAll()
        if (h != null && core != null && now != null) scope.launch(saves + NonCancellable) { dev.nori.music.logged("queue save") { if (saved(h.key)) core.queueKeep(now, position.toULong()) } }
    }

    /**
     * A queue is being installed (by the user, a controller, another device, a restore): it is the profile in
     * use's, decided in the step that installs it, before the player is told: the song the player arrives on
     * asks for autofill at once, and its answer is kept only for the holder it was asked under. Its core is
     * that profile's once it opened; until then nothing is saved, and [takeUp] gives it the core.
     */
    private fun claim() {
        if (receiverCore != null || holder != null) return
        val key = nori.settings.value.activeServerId
        holder = Holder(key, nori.openedCore.value?.takeIf { it.first == key }?.second)
    }

    /** Whether a queue is held already; one of profile [key] installed unsaved takes [core] and is saved. */
    private fun held(key: String, core: dev.nori.music.ffi.Core): Boolean {
        val h = holder ?: return false
        if (h.key == key) {
            val unsaved = h.core == null
            val again = h.core.let { it != null && it !== core }
            // Opened again with its queue playing on: what the last core still had to save goes first, and
            // this one, which loads no queue, reads which it can restore.
            if (again) persistQueue(push = false)
            h.core = core
            if (unsaved) persistQueue(push = false)
            if (again) scope.launch { withContext(saves) { core.previousRead() }; onQueueSet?.invoke() }
        }
        return true
    }

    /** A cold media or voice request can arrive before takeUp has opened the profile. */
    private suspend fun receiverOwnsQueue(): Boolean {
        if (nori.settings.value.server?.kind !is ServerKind.Plugin) return false
        if (nori.coreNow == null) withContext(Dispatchers.IO) { runCatching { nori.coreOnStart() } }
        letGo()
        useReceiver()
        return receiverCore != null
    }

    private fun closeReceiver() {
        if (receiverCore == null) return
        ReceiverJni.close(player.handle)
        receiverCore = null
        player.receiving(false)
    }

    private fun discardReceiver() {
        if (receiverCore == null) return
        closeReceiver()
        player.pause()
        player.stop()
        controls.dropAll()
    }

    private fun checkReceiverNetwork() {
        if (rustPlayer !== player || nori.settings.value.server?.kind !is ServerKind.Plugin) return
        scope.launch { dev.nori.music.logged("receiver network") { takeUp() } }
    }

    /** Only the active profile may own a receiver. The native host checks the manifest and
     * starts the worker. A cast sink still plays the receiver's PCM, a target runs its own queue. */
    private fun useReceiver(): Boolean {
        val profile = nori.receiverProfile(this)
        val core = nori.coreNow
        if (core == null || profile == null) {
            checkedCore = null
            discardReceiver()
            return false
        }
        if (checkedCore !== core) {
            closeReceiver()
            checkedCore = core
            if (ReceiverJni.open(player.handle, core.uniffiCloneHandle(), profile.id, Build.MODEL, targetCast)) {
                receiverCore = core
                holder = null
                main.removeCallbacks(saveQueue)
                main.removeCallbacks(measure)
                offlineBridge?.abandon()
                player.receiving(!targetCast)
            }
        }
        return player.receiving
    }

    /**
     * The queue follows the profile in use, on the main thread, each step re-reading what it decides on
     * after every wait (no lock is held across one):
     * 1. [letGo] of another profile's queue.
     * 2. The profile in use opened (on the disk's thread), its key and core from one opening ([Nori.openedNow]).
     *    Another switched to meanwhile: that one's own [takeUp] follows it.
     * 3. A queue held for this profile already (the same profile opened again: an edit, a member change, Try
     *    again; or one the user or a controller installed while it opened): it goes on, saved on this core.
     * 4. Else its saved queue is read (after its last save landed) and installed, in one step that checks
     *    again that this profile is in use and the player still empty.
     * Nothing slow runs while anything is held: reading the restored songs' favorites is a job of its own.
     */
    private suspend fun takeUp() {
        letGo()
        if (!nori.settings.value.loggedIn) return
        // An already open provider must take the queue before the first controller can replace it.
        val (key, core) = nori.openedCore.value?.takeIf { it.second === nori.coreNow }
            ?: withContext(Dispatchers.IO) { dev.nori.music.logged("opening the profile") { nori.openedNow() } } ?: return
        if (key != nori.settings.value.activeServerId || nori.coreNow !== core) return
        letGo()
        useReceiver()
        if (receiverCore != null) {
            ReceiverJni.reconfigure(player.handle)
            return
        }
        if (held(key, core)) return
        // Marked while it runs: a queue the last run crashed restoring is set aside, and this one starts empty.
        // Not cancellable: a mark made is always handed back, to be ended.
        val restoring = withContext(saves + NonCancellable) {
            dev.nori.music.ffi.model.recoveryStart(filesDir.path)
            dev.nori.music.ffi.model.restoringQueue(key)
        }
        if (restoring == null) {
            withContext(saves) { dev.nori.music.logged("setting the queue aside") { core.setAsideQueue() } }
            return
        }
        try {
            restore(key, core)
        } catch (e: kotlinx.coroutines.CancellationException) {
            restoring.close()
            throw e
        }
        restoring.close()
    }

    /** [takeUp]'s step 4: the profile's saved queue read and installed. */
    private suspend fun restore(key: String, core: dev.nori.music.ffi.Core) {
        val q = withContext(saves) { core.loadQueue() }
        // Making a long one's items takes a while: not on the main thread, as the app opens.
        val items = withContext(Dispatchers.Default) { resumed(q) }
        if (key != nori.settings.value.activeServerId || nori.coreNow !== core || useReceiver() || receiverCore != null) return
        // Installed while it was read: that queue is this profile's.
        if (held(key, core)) return
        if (player.mediaItemCount > 0 || q.songs.isEmpty()) return
        holder = Holder(key, core)
        // Restored, it waits for play: the player is set not to want to play in this step, whatever a queue
        // before (or a play pressed on nothing) left it at. The core keeps the index inside the queue it
        // hands back.
        player.pause()
        takeModes(q)
        controls.setMediaItems(items, q.index.toInt(), q.positionMs.toLong())
        readyForCar()
        scope.launch {
            dev.nori.music.logged("queue favourites") { nori.library.queueFavourites() }
            // The records it corrected are the ones the page's queue copied: read again where the core's revision moved.
            onQueueSet?.invoke()
        }
    }

    /** Cars connected now (Android Auto, Android Automotive): the session's controllers they are, on the main thread. */
    private val cars = mutableSetOf<MediaSession.ControllerInfo>()

    /**
     * With a car connected, a restored queue waits for play prepared, paused at its song: a car
     * opens on its now playing, and keeps it, only while the session says paused; an idle player is
     * nothing playing to it (media3 says STATE_NONE), and it shows its home, now playing gone. Without a car it
     * stays idle, so a start shows no notification until play.
     */
    private fun readyForCar() {
        if (cars.isEmpty() || shown !== controls) return
        if (player.playbackState != Player.STATE_IDLE || player.mediaItemCount == 0 || player.playerError != null || player.playWhenReady) return
        dev.nori.music.NoriLog.i("session: a car is connected: the queue waits prepared at song ${player.currentMediaItemIndex}")
        controls.prepare()
    }

    /**
     * The saved queue [q] as the player's items, with the page it was started from (so that page still
     * answers for it). Its shuffle and repeat are set on the player apart
     * ([takeModes]): the play order rides on the first item (MediaItems.shuffled) and each song's mark on it (MediaItems.queued), so the core takes them as they were.
     */
    private fun resumed(q: dev.nori.music.ffi.model.PlayQueue): List<MediaItem> {
        val hands = dev.nori.music.ffi.queue.queueSavedHands(q.songs.size.toUInt(), q.queued, q.auto)
        val made = held(q.songs).mapIndexed { i, item -> if (hands[i] == Hand.NO) item else item.queued(hands[i]) }.toMutableList()
        val order = q.order
        if (order != null && made.isNotEmpty()) made[0] = made[0].shuffled(order.map { it.toInt() }.toIntArray())
        return startedFrom(made, q.origin)
    }

    /** [resumed], and [q]'s shuffle and repeat set on the player. */
    private fun taken(q: dev.nori.music.ffi.model.PlayQueue): List<MediaItem> {
        nori.session.playlistReplacing()
        takeModes(q)
        return resumed(q)
    }

    private fun takeModes(q: dev.nori.music.ffi.model.PlayQueue) {
        controls.shuffleModeEnabled = q.order != null
        controls.repeatMode = q.repeat.toInt()
    }

    private fun jamHost(): String? = nori.remotes.jam.value?.members?.firstOrNull { it.role == dev.nori.music.ffi.remote.Role.HOST }?.name

    /**
     * A jam guest listening along: the host's songs its follower queued in the core become the player's
     * (straight, not through [controls], whose controls the guest's role routes), each saying whose jam it
     * is under the song. The engine plays along by itself (its following event says so), and the session,
     * the notification and the lock screen show it as any music playing here.
     */
    private fun guestQueue() {
        val q = nori.session.playlistNow()
        if (q.songs.isEmpty()) return
        val jam = jamHost()?.let { nori.language.words.getString(R.string.jam_sub, it) }
        player.showFollowingQueue(held(q.songs).map { it.inJam(jam) }, q.index.toInt())
    }

    /** Songs as the player's items, handed to the core in one call (see MediaItems.toMediaItems). */
    private fun items(songs: List<Song>): List<MediaItem> = songs.toMediaItems(nori.session) { CarArt.cover(this, it.coverArt, NOTIFICATION_ART)?.toString() }
    private fun item(s: Song): MediaItem = items(listOf(s)).first()
    /** Songs the core made for the queue and already keeps (MediaItems.heldMediaItems): nothing handed back. */
    private fun held(songs: List<Song>): List<MediaItem> = songs.heldMediaItems { CarArt.cover(this, it.coverArt, NOTIFICATION_ART)?.toString() }

    // ---- session: custom commands, Android Auto browsing, voice search ----

    /** Controllers whose sound page is being tuned (`rules::sound_tuning`). */
    private val tuning = mutableSetOf<MediaSession.ControllerInfo>()

    /**
     * [controller]'s sound page started tuning ([on]) or stopped; the player hears only when whether
     * any is changes. While one is, the track holds a fraction of a second, so a band moved is heard at
     * once (crates/android/src/track.rs); with none, the deep buffer that lets the phone sleep.
     */
    private fun tuning(controller: MediaSession.ControllerInfo, on: Boolean) {
        val was = tuning.isNotEmpty()
        if (on) tuning += controller else tuning -= controller
        if (tuning.isNotEmpty() == was) return
        player.setShallow(!was)
        observer?.shallow(!was)
    }

    private fun currentMoment(): dev.nori.music.ffi.plugins.Moment {
        val index = player.currentMediaItemIndex.takeIf { it >= 0 && player.mediaItemCount > 0 }?.toUInt()
        return dev.nori.music.ffi.plugins.Moment(player.isPlaying, index, player.currentMediaItem?.key, player.currentPosition.coerceAtLeast(0).toULong(), nori.outputs.current.value)
    }

    /** What plays now, for the plugins, while one follows the player (crates/plugins hooks.rs tells the events apart). */
    private fun pluginMoment() {
        if (!nori.plugins.follows()) return
        val moment = currentMoment()
        scope.launch(Dispatchers.IO) { dev.nori.music.logged("plugins: played") { nori.plugins.played(moment) } }
    }

    private val callback = Callback()

    private inner class Callback : MediaLibrarySession.Callback {
        /**
         * While a plugin decides, what a media button does is the core's (`Session::media_button`): the
         * press is taken here and acted on once it answers. Otherwise media3 handles it. Another device's
         * playback takes its own (RemoteDevicePlayer.mediaButton).
         */
        override fun onMediaButtonEvent(session: MediaSession, controllerInfo: MediaSession.ControllerInfo, intent: android.content.Intent): Boolean =
            pressed(session, controllerInfo.packageName, controllerInfo.uid, intent)

        /** [onMediaButtonEvent] for the press [by] an app of [uid] sent. */
        fun pressed(session: MediaSession, by: String, uid: Int, intent: android.content.Intent): Boolean {
            val key = androidx.core.content.IntentCompat.getParcelableExtra(intent, android.content.Intent.EXTRA_KEY_EVENT, android.view.KeyEvent::class.java) ?: return false
            // Another device plays: a headset's press comes from the Bluetooth stack (AVRCP), as its sender.
            if (session.player === elsewhere) {
                if (key.action == android.view.KeyEvent.ACTION_DOWN && key.repeatCount == 0) {
                    dev.nori.music.NoriLog.i("session: $by presses ${android.view.KeyEvent.keyCodeToString(key.keyCode)} for ${nori.remotes.mirror.value?.name}")
                }
                return elsewhere.mediaButton(key, uid == android.os.Process.BLUETOOTH_UID)
            }
            if (nori.plugins.hears(dev.nori.music.ffi.plugins.Hook.MEDIA_BUTTON) && key.action == android.view.KeyEvent.ACTION_DOWN && key.repeatCount == 0) {
                val heard = when (key.keyCode) {
                    android.view.KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, android.view.KeyEvent.KEYCODE_HEADSETHOOK -> dev.nori.music.ffi.plugins.Press.PLAY_PAUSE
                    android.view.KeyEvent.KEYCODE_MEDIA_PLAY -> dev.nori.music.ffi.plugins.Press.PLAY
                    android.view.KeyEvent.KEYCODE_MEDIA_PAUSE -> dev.nori.music.ffi.plugins.Press.PAUSE
                    android.view.KeyEvent.KEYCODE_MEDIA_NEXT -> dev.nori.music.ffi.plugins.Press.NEXT
                    android.view.KeyEvent.KEYCODE_MEDIA_PREVIOUS -> dev.nori.music.ffi.plugins.Press.PREVIOUS
                    android.view.KeyEvent.KEYCODE_MEDIA_STOP -> dev.nori.music.ffi.plugins.Press.STOP
                    else -> null
                }
                heard?.let { scope.launch(Dispatchers.IO) { dev.nori.music.logged("plugins: heard press $it") { nori.plugins.heardPress(it) } } }
            }
            val press = when (key.keyCode) {
                android.view.KeyEvent.KEYCODE_HEADSETHOOK, android.view.KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> if (key.isLongPress) Press.LONG else Press.PLAY_PAUSE
                android.view.KeyEvent.KEYCODE_MEDIA_NEXT -> Press.NEXT
                android.view.KeyEvent.KEYCODE_MEDIA_PREVIOUS -> Press.PREVIOUS
                else -> return false
            }
            if (!nori.session.deciding()) return false
            // A key's release and its repeats while held are taken with it; a long press once.
            if (key.action != android.view.KeyEvent.ACTION_DOWN || (key.repeatCount > 0 && !key.isLongPress)) return true
            scope.launch {
                val action = dev.nori.music.logged("media button $press") { withContext(Dispatchers.IO) { nori.session.mediaButton(press) } }
                // Another device may have taken over while the plugin answered.
                if (session.player !== elsewhere) controls.applyDecidedButton(action)
            }
            return true
        }

        /** Who played or paused another device's playback shown here: the log names every sender. */
        override fun onPlayerInteractionFinished(session: MediaSession, controller: MediaSession.ControllerInfo, commands: Player.Commands) {
            if (session.player === elsewhere && commands.containsAny(Player.COMMAND_PLAY_PAUSE, Player.COMMAND_STOP)) {
                dev.nori.music.NoriLog.i("session: ${controller.packageName} plays or pauses ${nori.remotes.mirror.value?.name}")
            }
        }

        override fun onConnect(session: MediaSession, controller: MediaSession.ControllerInfo): MediaSession.ConnectionResult {
            val commands = MediaSession.ConnectionResult.DEFAULT_SESSION_AND_LIBRARY_COMMANDS.buildUpon().add(SessionCommand(CMD_SLEEP, Bundle.EMPTY)).add(SessionCommand(CMD_TUNING, Bundle.EMPTY))
                .add(SessionCommand(CMD_FAVOURITE, Bundle.EMPTY)).add(SessionCommand(CMD_UNFAVOURITE, Bundle.EMPTY)).add(SessionCommand(CMD_SHUFFLE, Bundle.EMPTY))
                .add(SessionCommand(CMD_FILL_NEXT, Bundle.EMPTY)).add(SessionCommand(CMD_REPEAT, Bundle.EMPTY)).add(SessionCommand(CMD_RADIO, Bundle.EMPTY))
                .add(SessionCommand(CMD_CLEAR, Bundle.EMPTY)).add(SessionCommand(CMD_PUT_BACK_CLEARED, Bundle.EMPTY)).add(SessionCommand(CMD_RESTORE_QUEUE, Bundle.EMPTY)).add(SessionCommand(CMD_DISMISS_QUEUE, Bundle.EMPTY)).add(SessionCommand(CMD_CLOSE, Bundle.EMPTY))
                .add(SessionCommand(CMD_PLUGIN_BUTTON, Bundle.EMPTY)).add(SessionCommand(CarTree.CMD_ITEM_NEXT, Bundle.EMPTY)).add(SessionCommand(CarTree.CMD_ITEM_QUEUE, Bundle.EMPTY))
                .add(SessionCommand(CarTree.CMD_ITEM_FAVOURITE, Bundle.EMPTY)).add(SessionCommand(CarTree.CMD_ITEM_DOWNLOAD, Bundle.EMPTY)).build()
            if (controller.packageName != packageName) dev.nori.music.NoriLog.i("session: ${controller.packageName} connects")
            return MediaSession.ConnectionResult.accept(commands, MediaSession.ConnectionResult.DEFAULT_PLAYER_COMMANDS)
        }

        override fun onPostConnect(session: MediaSession, controller: MediaSession.ControllerInfo) {
            if (!session.isAutoCompanionController(controller) && !session.isAutomotiveController(controller)) return
            cars.add(controller)
            readyForCar()
        }

        override fun onCustomCommand(session: MediaSession, controller: MediaSession.ControllerInfo, command: SessionCommand, args: Bundle): ListenableFuture<SessionResult> {
            dev.nori.music.logged("session command ${command.customAction}") {
                if (command.customAction == CMD_SLEEP) {
                    getSystemService(AlarmManager::class.java).cancel(sleepAlarm)
                    val choice = dev.nori.music.ffi.library.SleepChoice(args.getInt(ARG_MINUTES).coerceAtLeast(0).toUInt(), args.getBoolean(ARG_END_OF_TRACK), args.getInt(ARG_SONGS).coerceAtLeast(0).toUInt())
                    val plan = nori.session.sleepPick(choice, SystemClock.elapsedRealtime())
                    player.pauseAtEnd(plan.pauseAtEnd)
                    plan.alarm?.let(::armSleep)
                }
                if (command.customAction == CMD_FAVOURITE || command.customAction == CMD_UNFAVOURITE) {
                    // Only while the heart shows (a song of the library is playing; the core's call).
                    val item = shown.currentMediaItem?.takeIf { ownShown?.buttons?.contains(NoriButton.FAVORITE) == true }
                    if (item != null) {
                        val on = command.customAction == CMD_FAVOURITE
                        // The same path as the app's heart: the mark goes up at once (and redraws both hearts),
                        // the request runs on an IO thread inside Library, and a failure puts the mark back.
                        scope.launch(start = CoroutineStart.UNDISPATCHED) {
                            runCatching { nori.remotes.starWherePlaying(on) { item.key } }
                                .onFailure { dev.nori.music.NoriLog.w("star from the notification failed: $it") }
                        }
                    }
                }
                if (command.customAction == CMD_SHUFFLE) shown.shuffleModeEnabled = !shown.shuffleModeEnabled
                if (command.customAction == CMD_FILL_NEXT) fillThenNext()
                if (command.customAction == CMD_CLOSE && closable()) close()
                if (command.customAction == CMD_CLEAR) controls.clearUpcoming()
                if (command.customAction == CMD_PUT_BACK_CLEARED) controls.restoreAll()
                if (command.customAction == CMD_RESTORE_QUEUE) controls.restoreQueue(args.getLong(ARG_QUEUE))
                if (command.customAction == CMD_DISMISS_QUEUE) controls.dismissQueue(args.getLong(ARG_QUEUE), args.getBoolean(ARG_BACK))
                if (command.customAction == CMD_TUNING) tuning(controller, args.getBoolean(ARG_ON))
                if (command.customAction == CMD_REPEAT) shown.repeatMode = when (shown.repeatMode) {
                    Player.REPEAT_MODE_OFF -> Player.REPEAT_MODE_ALL
                    Player.REPEAT_MODE_ALL -> Player.REPEAT_MODE_ONE
                    else -> Player.REPEAT_MODE_OFF
                }
                // Likewise only beside the heart: a station's id has no similar songs.
                if (command.customAction == CMD_RADIO && ownShown?.buttons?.contains(NoriButton.RADIO) == true) shown.currentMediaItem?.key?.let(::radioFrom)
                // The notification's own extras come with the command; the system's media controls hand them as its args.
                if (command.customAction == CMD_PLUGIN_BUTTON) {
                    val extras = command.customExtras.takeIf { it.containsKey(ARG_PLUGIN) } ?: args
                    val plugin = extras.getString(ARG_PLUGIN)
                    val action = extras.getString(ARG_ACTION)
                    if (plugin != null && action != null) scope.launch { dev.nori.music.logged("plugins: notification press") { nori.plugins.notificationPress(plugin, action) } }
                }
                args.getString(androidx.media3.session.MediaConstants.EXTRA_KEY_MEDIA_ID)?.let { id -> carItemCommand(command.customAction, id) }
            }
            return Futures.immediateFuture(SessionResult(SessionResult.RESULT_SUCCESS))
        }

        // Tuning goes with its controller: the app stopped (it lets go of the service) or its process died.
        override fun onDisconnected(session: MediaSession, controller: MediaSession.ControllerInfo) {
            if (controller.packageName != packageName) dev.nori.music.NoriLog.i("session: ${controller.packageName} disconnects")
            tuning(controller, false)
            cars.remove(controller)
        }

        override fun onAddMediaItems(session: MediaSession, controller: MediaSession.ControllerInfo, items: MutableList<MediaItem>): ListenableFuture<MutableList<MediaItem>> {
            val query = items.singleOrNull()?.requestMetadata?.searchQuery
            if (query != null) return scope.future { items(nori.library.search(query).songs).toMutableList() }
            // Our own UI sends complete items. Android Auto sends bare ids of things it was shown earlier.
            if (items.all { it.mediaMetadata.title != null }) return Futures.immediateFuture(items.map { it.playable() }.toMutableList())
            return scope.future {
                items.mapNotNull { i ->
                    // A row of the car's tree carries its folder with the song's key (crates/library/src/car.rs).
                    val id = dev.nori.music.ffi.library.carRow(i.mediaId)?.song ?: i.mediaId
                    served.get(id) ?: withContext(Dispatchers.IO) { runCatching { nori.library.song(itemKeysOf(listOf(id)).single()) }.getOrNull() }?.let(::item)
                }.toMutableList()
            }
        }

        override fun onPlaybackResumption(session: MediaSession, controller: MediaSession.ControllerInfo, isForPlayback: Boolean): ListenableFuture<MediaSession.MediaItemsWithStartPosition> = scope.future {
            if (!isForPlayback) {
                player.currentMediaItem?.let { current ->
                    dev.nori.music.NoriLog.i("session: ${controller.packageName} asks what resumes: live song ${player.currentMediaItemIndex} (${current.mediaId}) of ${player.mediaItemCount}")
                    return@future MediaSession.MediaItemsWithStartPosition(listOf(current), 0, player.currentPosition.coerceAtLeast(0))
                }
            }
            if (receiverOwnsQueue()) return@future MediaSession.MediaItemsWithStartPosition(emptyList(), 0, 0)
            // A saved queue that can't be read resumes nothing.
            val q = withContext(saves) { runCatching { nori.coreOnStart().loadQueue() }.onFailure { dev.nori.music.NoriLog.w("session: the saved queue can't be read: ${it.message}") }.getOrNull() }
                ?: return@future MediaSession.MediaItemsWithStartPosition(emptyList(), 0, 0)
            if (receiverCore != null) return@future MediaSession.MediaItemsWithStartPosition(emptyList(), 0, 0)
            dev.nori.music.NoriLog.i("session: ${controller.packageName} asks what resumes${if (isForPlayback) ", to play it" else ""}: saved song ${q.index} (${q.songs.getOrNull(q.index.toInt())?.id}) of ${q.songs.size}")
            // Asked only to show what would play (the system's media controls), the player is left as it is.
            val items = if (isForPlayback) taken(q) else startedFrom(held(q.songs), q.origin)
            MediaSession.MediaItemsWithStartPosition(items, q.index.toInt(), q.positionMs.toLong())
        }

        override fun onGetLibraryRoot(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, params: LibraryParams?): ListenableFuture<LibraryResult<MediaItem>> {
            params?.extras?.getInt(androidx.media3.session.MediaConstants.EXTRAS_KEY_ROOT_CHILDREN_LIMIT, 0)?.takeIf { it > 0 }?.let { rootLimit = it }
            // Signed out, the car says so and offers to open the app on the phone, rather than an empty tree.
            if (!nori.settings.value.loggedIn) return Futures.immediateFuture(failure(signedOut(), params))
            // On an IO thread: the car may ask as the app starts, before the profile is open.
            return scope.future(Dispatchers.IO) {
                val root = dev.nori.music.logged("car root") { nori.clientOnStart().browseRoot() } ?: return@future failure(unreachable(), params)
                LibraryResult.ofItem(car.folder(root), params)
            }
        }

        // The car's folders are read and made into rows on an IO thread: the core's reads, parses and the
        // songs' items are work the main thread, which carries the session and the player, does not wait on.
        override fun onGetChildren(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, parentId: String, page: Int, pageSize: Int, params: LibraryParams?): ListenableFuture<LibraryResult<ImmutableList<MediaItem>>> =
            scope.future(Dispatchers.IO) {
                val found = runCatching {
                    if (parentId == nori.client.browseRoot().id) nori.client.carRoot(rootLimit.toUInt(), offline(), page.toUInt(), pageSize.toUInt())
                    else nori.client.browseChildren(parentId, page.toUInt(), pageSize.toUInt())
                }.getOrNull()
                if (found == null || found.failed) return@future failure(unreachable(), params)
                listed(parentId, found, params)
            }

        override fun onSearch(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, query: String, params: LibraryParams?): ListenableFuture<LibraryResult<Void>> {
            // The search's failure is caught; telling the browser is media3's own.
            scope.launch {
                val found = withContext(Dispatchers.IO) { runCatching { nori.client.carSearch(query) }.getOrNull() }
                session.notifySearchResultChanged(browser, query, found?.let { it.folders.size + it.songs.size } ?: 0, params)
            }
            return Futures.immediateFuture(LibraryResult.ofVoid())
        }

        override fun onGetSearchResult(session: MediaLibrarySession, browser: MediaSession.ControllerInfo, query: String, page: Int, pageSize: Int, params: LibraryParams?): ListenableFuture<LibraryResult<ImmutableList<MediaItem>>> =
            scope.future(Dispatchers.IO) {
                val found = runCatching { nori.client.browseChildren("search:$query", page.toUInt(), pageSize.toUInt()) }.getOrNull()
                if (found == null || found.failed) return@future failure(unreachable(), params)
                listed("search:$query", found, params)
            }

        /**
         * The car's picks: a row of the tree plays its folder from it (or the whole folder, for Play and
         * Shuffle and a folder played as it is listed), a spoken request what it names. Anything else is
         * media3's own way, through [onAddMediaItems].
         */
        override fun onSetMediaItems(session: MediaSession, controller: MediaSession.ControllerInfo, items: MutableList<MediaItem>, startIndex: Int, startPositionMs: Long): ListenableFuture<MediaSession.MediaItemsWithStartPosition> {
            val one = items.singleOrNull()
            val query = one?.requestMetadata?.searchQuery
            if (query != null) return scope.future { spoken(query, one.requestMetadata.extras) }
            val row = one?.mediaId?.let(::rowOf)
            if (row != null) return scope.future { queued(withContext(Dispatchers.IO) { runCatching { nori.client.carQueue(row) }.getOrNull() }) }
            return super.onSetMediaItems(session, controller, items, startIndex, startPositionMs)
        }
    }

    /** Row [id] of the car's tree, or a folder played as it is listed as its Play row; null for anything else. */
    private fun rowOf(id: String): String? = when {
        dev.nori.music.ffi.library.carRow(id) != null -> id
        dev.nori.music.ffi.library.carPlaysWhole(id) -> dev.nori.music.ffi.library.carActionRow(id, dev.nori.music.ffi.library.CarAction.PLAY)
        else -> null
    }

    /** A page of folder [parent], [found], as the car's rows; the songs kept for a later pick by bare id. */
    private fun listed(parent: String, found: dev.nori.music.ffi.library.BrowsePage, params: LibraryParams?): LibraryResult<ImmutableList<MediaItem>> {
        val made = items(found.songs)
        made.forEach { served.put(it.mediaId, it) }
        return LibraryResult.ofItemList(car.items(parent, found, made), params)
    }

    /** A queue for the car: [q]'s songs as the player's items, from its song, shuffled when it asks. */
    private fun queued(q: dev.nori.music.ffi.library.CarQueue?): MediaSession.MediaItemsWithStartPosition {
        // Nothing to play fails the request: the car says so, rather than holding an empty item as the queue.
        check(q != null && q.songs.isNotEmpty()) { "nothing to play" }
        // As the app's Play and Shuffle do (PlayerConnection.play): the shuffle light said to the core first.
        // Another device plays: the queue is its, and this phone's own stays as it is.
        letGo()
        if (shown === elsewhere) elsewhere.startsShuffled = q.shuffle
        else if (!useReceiver()) {
            nori.session.playlistReplacing()
            nori.session.playlistShowShuffle(q.shuffle)
            controls.shuffleModeEnabled = q.shuffle
        }
        val made = startedFrom(items(q.songs), q.origin)
        val ready = if (player.receiving && shown !== elsewhere) made.withReceiverShuffle(q.shuffle) else made
        return MediaSession.MediaItemsWithStartPosition(ready, if (q.shuffle) C.INDEX_UNSET else q.index.toInt(), C.TIME_UNSET)
    }

    /**
     * What a spoken request plays ("play ... on nori"): nothing named, the queue as it was left, or else
     * Quick picks; a mix by its name, which only the app words; anything else the core's `car_voice`.
     */
    private suspend fun spoken(query: String, extras: Bundle?): MediaSession.MediaItemsWithStartPosition {
        if (query.isBlank()) {
            if (receiverOwnsQueue()) return MediaSession.MediaItemsWithStartPosition(emptyList(), 0, 0)
            val q = withContext(saves) { runCatching { nori.core.loadQueue() }.getOrNull() }
            if (receiverCore == null && q != null && q.songs.isNotEmpty()) return MediaSession.MediaItemsWithStartPosition(taken(q), q.index.toInt(), q.positionMs.toLong())
        }
        val tiles = withContext(Dispatchers.IO) { runCatching { nori.core.mixCards(nori.settings.effective.value.tasteModel) }.getOrDefault(emptyList()) }
        val mix = if (query.isBlank()) tiles.firstOrNull { it.name == dev.nori.music.ffi.library.MixName.QUICK_PICKS } ?: tiles.firstOrNull()
        else tiles.firstOrNull { CarWords.mix(it.name).equals(query.trim(), ignoreCase = true) }
        if (mix != null) return queued(withContext(Dispatchers.IO) { runCatching { nori.client.carQueue(dev.nori.music.ffi.library.carActionRow("mix:${mix.id}", dev.nori.music.ffi.library.CarAction.PLAY)) }.getOrNull() })
        val focus = when (extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_FOCUS)) {
            android.provider.MediaStore.Audio.Artists.ENTRY_CONTENT_TYPE -> dev.nori.music.ffi.library.VoiceFocus.ARTIST
            android.provider.MediaStore.Audio.Albums.ENTRY_CONTENT_TYPE -> dev.nori.music.ffi.library.VoiceFocus.ALBUM
            // Voice search still uses the playlist MIME type and extra even though the table is deprecated.
            @Suppress("DEPRECATION") android.provider.MediaStore.Audio.Playlists.ENTRY_CONTENT_TYPE -> dev.nori.music.ffi.library.VoiceFocus.PLAYLIST
            android.provider.MediaStore.Audio.Genres.ENTRY_CONTENT_TYPE -> dev.nori.music.ffi.library.VoiceFocus.GENRE
            android.provider.MediaStore.Audio.Media.ENTRY_CONTENT_TYPE -> dev.nori.music.ffi.library.VoiceFocus.SONG
            else -> dev.nori.music.ffi.library.VoiceFocus.ANY
        }
        val ask = dev.nori.music.ffi.library.VoiceAsk(
            query, focus, extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_ARTIST), extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_ALBUM),
            extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_TITLE), extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_GENRE),
            @Suppress("DEPRECATION") extras?.getString(android.provider.MediaStore.EXTRA_MEDIA_PLAYLIST),
        )
        return queued(withContext(Dispatchers.IO) { runCatching { nori.client.carVoice(ask) }.getOrNull() })
    }

    /** The car's long press on row or folder [id]: queue it next or last, heart it, download it. */
    private fun carItemCommand(action: String, id: String) = scope.launch {
        val profile = nori.settings.value.activeServerId
        dev.nori.music.logged("car item $action") {
            val song = dev.nori.music.ffi.library.carRow(id)?.song
            val whole = rowOf(id)
            val songs: List<Song> = runCatching {
                when {
                    // A song's row is that song alone; Play, Shuffle or a folder, the whole of it.
                    song != null -> listOfNotNull(withContext(Dispatchers.IO) { nori.library.song(itemKeysOf(listOf(song)).single()) })
                    whole != null -> withContext(Dispatchers.IO) { nori.client.carQueue(whole) }?.songs.orEmpty()
                    else -> listOfNotNull(withContext(Dispatchers.IO) { nori.library.song(itemKeysOf(listOf(id)).single()) })
                }
            }.getOrDefault(emptyList())
            // Another profile in use meanwhile: these songs are not its.
            if (songs.isEmpty() || nori.settings.value.activeServerId != profile) return@launch
            when (action) {
                CarTree.CMD_ITEM_NEXT, CarTree.CMD_ITEM_QUEUE -> {
                    val how = if (action == CarTree.CMD_ITEM_NEXT) Hand.NEXT else Hand.LAST
                    if (shown === elsewhere) {
                        nori.remotes.command(dev.nori.music.ffi.remote.Op.Add(songs, how == Hand.NEXT))
                        return@launch
                    }
                    controls.addMediaItems(items(songs).map { it.queued(how) })
                    if (player.playbackState == Player.STATE_IDLE) controls.prepare()
                }
                CarTree.CMD_ITEM_FAVOURITE -> songs.first().let { s ->
                    runCatching { nori.library.star(Starrable.SONG, s.id, !withContext(Dispatchers.IO) { nori.library.songStarred(s.key, s.starred) }, s.source) }
                }
                CarTree.CMD_ITEM_DOWNLOAD -> nori.downloads.download(songs)
            }
        }
    }

    /** The songs after the one playing become a radio from it (the server's similar songs, as the app's "Instant mix"). */
    private fun radioFrom(from: ItemKey) = scope.launch {
        val asked = holder
        val songs = runCatching { withContext(Dispatchers.IO) { dev.nori.music.net.lifted { nori.client.radioIn(from.source, from.id) } } }.getOrNull()?.filter { it.key != from }
        if (songs.isNullOrEmpty() || holder !== asked) return@launch
        dev.nori.music.logged("radio") {
            // Another device plays the song: the radio goes on from it there.
            if (shown === elsewhere) {
                val m = nori.remotes.mirror.value ?: return@launch
                val at = m.at?.toInt() ?: return@launch
                val heard = m.rows.take(at + 1).map { it.song }
                if (heard.lastOrNull()?.key != from) return@launch
                nori.remotes.command(dev.nori.music.ffi.remote.Op.Replace(heard + songs, at.toUInt(), elsewhere.currentPosition, m.playing, null, false, m.repeat, null, null, null, null, null))
                return@launch
            }
            controls.replacedInPlace()
            if (!player.receiving) nori.session.playlistShowShuffle(false)
            controls.shuffleModeEnabled = false
            val at = controls.currentMediaItemIndex
            if (at + 1 < controls.mediaItemCount) controls.removeMediaItems(at + 1, controls.mediaItemCount)
            controls.addMediaItems(items(songs))
        }
    }

    private fun offline(): Boolean = getSystemService(android.net.ConnectivityManager::class.java)?.activeNetwork == null

    /** Signed out: the car's message, and a button that opens the app on the phone. */
    private fun signedOut(): androidx.media3.session.SessionError {
        val open = packageManager.getLaunchIntentForPackage(packageName)?.let { PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE) }
        val extras = Bundle().apply {
            putString(androidx.media3.session.MediaConstants.EXTRAS_KEY_ERROR_RESOLUTION_ACTION_LABEL_COMPAT, nori.language.words.getString(R.string.car_open_nori))
            open?.let { putParcelable(androidx.media3.session.MediaConstants.EXTRAS_KEY_ERROR_RESOLUTION_ACTION_INTENT_COMPAT, it) }
        }
        return androidx.media3.session.SessionError(androidx.media3.session.SessionError.ERROR_SESSION_AUTHENTICATION_EXPIRED, nori.language.words.getString(R.string.car_signed_out), extras)
    }

    private fun <T : Any> failure(e: androidx.media3.session.SessionError, params: LibraryParams?): LibraryResult<T> =
        if (params != null) LibraryResult.ofError<T>(e, params) else LibraryResult.ofError<T>(e)

    private fun unreachable() = androidx.media3.session.SessionError(androidx.media3.session.SessionError.ERROR_IO, nori.language.words.getString(R.string.car_unreachable))

}

/**
 * An AudioTrack a player opened, with what was asked of it: [askedBytes] of buffer and the performance
 * mode [askedMode]. The perf build reads what the platform made of it against that; nothing else does.
 * [before]: the one it was opened beside.
 */
class OpenedTrack(val track: AudioTrack, val askedBytes: Int, val askedMode: Int, before: OpenedTrack? = null) {
    // Only the last: a longer chain would keep every track there was.
    @Volatile private var before: OpenedTrack? = before?.also { it.before = null }

    /** This one, or the one before it where only that is still open. */
    internal val live: OpenedTrack
        get() = before?.takeIf { track.state != AudioTrack.STATE_INITIALIZED && it.track.state == AudioTrack.STATE_INITIALIZED } ?: this
}

/**
 * What the perf build's recorder is told as it happens, for the timeline under each stretch
 * (docs/developers/building.md). Only that build sets [PlaybackService.observer]; in every other build it stays
 * null and each call site is one null check. Called on whatever thread the event is on: the recorder
 * hands everything to its own.
 */
interface PlaybackObserver {
    /** The ear arrived on the song [id] (a media id). */
    fun song(id: String)

    /** The service started, or ended. */
    fun service(running: Boolean)

    /** A player opened an output, or the service let it go (null). */
    fun track(opened: OpenedTrack?)

    /** Playback failed, in the player's words. */
    fun error(message: String)

    /** The output's shallow buffer (a sound page tuned) came on or off. */
    fun shallow(on: Boolean)

    /** The player started or stopped sounding. */
    fun playing(on: Boolean) {}

    /** The user pressed next or previous (the session's buttons: the app, the notification, a headset) on queue place [index]. */
    fun skipped(index: Int) {}

    /** The player arrived on queue place [index]: by itself ([auto], a song that ended) or by a jump; [shuffled] under shuffle. */
    fun arrived(index: Int, auto: Boolean, shuffled: Boolean) {}

    /** The player took its CPU wake lock ([held]) or let it go. From any thread. */
    fun wakeLock(held: Boolean) {}
}

/** The session controls start playback on a paused skip and route a jam guest's presses by role. */
@UnstableApi
internal fun ForwardingPlayer.applyDecidedButton(action: ButtonAct?) {
    when (action) {
        // Media3 prepares a stopped queue before playing.
        ButtonAct.PLAY_PAUSE -> androidx.media3.common.util.Util.handlePlayPauseButtonAction(this)
        ButtonAct.NEXT -> seekToNext()
        ButtonAct.PREVIOUS -> seekToPrevious()
        ButtonAct.NOTHING, null -> {}
    }
}

/**
 * A play button (a headset, Bluetooth) while no session is up. media3 starts the service as a foreground
 * service for it, which only reaches the foreground by playing the saved queue (onPlaybackResumption); the
 * system kills an app whose service never does. With no saved queue the press starts nothing.
 */
@UnstableApi
class MediaButtons : androidx.media3.session.MediaButtonReceiver() {
    override fun onReceive(context: android.content.Context, intent: android.content.Intent?) = take(context, intent, goAsync())

    /**
     * [intent] handled as media3 does, on a thread of its own: whether a queue is saved opens the profile,
     * which may wait on the database. [pending], the broadcast held open meanwhile, is finished after.
     */
    internal fun take(context: android.content.Context, intent: android.content.Intent?, pending: android.content.BroadcastReceiver.PendingResult?) {
        val key = intent?.let { androidx.core.content.IntentCompat.getParcelableExtra(it, android.content.Intent.EXTRA_KEY_EVENT, android.view.KeyEvent::class.java) }
        // media3 takes only a play button here, which may start the service; a skip has no song without one.
        if (key != null && (key.keyCode == android.view.KeyEvent.KEYCODE_MEDIA_NEXT || key.keyCode == android.view.KeyEvent.KEYCODE_MEDIA_PREVIOUS)) {
            SafeHandler().post {
                try { dev.nori.music.logged("media button") { PlaybackService.skips?.invoke(intent, key) } } finally { pending?.finish() }
            }
            return
        }
        Thread({ try { dev.nori.music.logged("media button") { handleIntentAndMaybeStartTheService(context, intent) } } finally { pending?.finish() } }, "nori-media-button").start()
    }

    override fun shouldStartForegroundService(context: android.content.Context, intent: android.content.Intent): Boolean =
        dev.nori.music.logged("saved queue") {
            val nori = Nori.get(context)
            val core = nori.coreOnStart()
            !nori.receiverExpected(context) && core.queueSaved()
        } ?: false
}

/**
 * Whether [intent] is the Bluetooth stack's word of an audio device (A2DP) connecting. The action is the
 * system's alone to send; the receivers hearing it are exported (the stack sends it as its own uid), so
 * an app's explicit intent with another action reaches them and is turned away here.
 */
fun audioDeviceConnected(intent: android.content.Intent): Boolean =
    intent.action == android.bluetooth.BluetoothA2dp.ACTION_CONNECTION_STATE_CHANGED &&
        intent.getIntExtra(android.bluetooth.BluetoothProfile.EXTRA_STATE, -1) == android.bluetooth.BluetoothProfile.STATE_CONNECTED

/**
 * A Bluetooth audio device connected while `playOnBluetooth` is on: a play press, so the saved queue goes
 * on as it does from a headset's button. Declared disabled in the manifest; the setting enables it
 * ([enable]), so with it off Android never starts nori for a connection.
 */
@UnstableApi
class PlayOnBluetooth : android.content.BroadcastReceiver() {
    override fun onReceive(context: android.content.Context, intent: android.content.Intent) {
        if (!audioDeviceConnected(intent)) return
        val press = android.view.KeyEvent(android.view.KeyEvent.ACTION_DOWN, android.view.KeyEvent.KEYCODE_MEDIA_PLAY)
        MediaButtons().take(context, android.content.Intent(android.content.Intent.ACTION_MEDIA_BUTTON).setComponent(android.content.ComponentName(context, MediaButtons::class.java)).putExtra(android.content.Intent.EXTRA_KEY_EVENT, press), goAsync())
    }

    companion object {
        /** Turns the receiver on or off; nothing is written when it already is. */
        fun enable(context: android.content.Context, on: Boolean) {
            val pm = context.packageManager
            val me = android.content.ComponentName(context, PlayOnBluetooth::class.java)
            val want = if (on) android.content.pm.PackageManager.COMPONENT_ENABLED_STATE_ENABLED else android.content.pm.PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
            if (pm.getComponentEnabledSetting(me) != want) pm.setComponentEnabledSetting(me, want, android.content.pm.PackageManager.DONT_KILL_APP)
        }
    }
}

/** media3's notification, a jam's song saying whose jam it is beside the app's name ([inJam]). */
@UnstableApi
private class JamNotification(context: android.content.Context, private val jamLabel: () -> String?) : androidx.media3.session.DefaultMediaNotificationProvider(
    context, { androidx.media3.session.DefaultMediaNotificationProvider.DEFAULT_NOTIFICATION_ID },
    androidx.media3.session.DefaultMediaNotificationProvider.DEFAULT_CHANNEL_ID, androidx.media3.session.DefaultMediaNotificationProvider.DEFAULT_CHANNEL_NAME_RESOURCE_ID,
) {
    override fun addNotificationActions(
        mediaSession: MediaSession, mediaButtons: ImmutableList<CommandButton>, builder: androidx.core.app.NotificationCompat.Builder,
        actionFactory: androidx.media3.session.MediaNotification.ActionFactory,
    ): IntArray {
        // Only the notification uses direction isolates. Controllers receive plain metadata.
        builder.setSubText(mediaSession.player.currentMediaItem?.mediaMetadata?.subtitle?.let { jamLabel() ?: it })
        return super.addNotificationActions(mediaSession, mediaButtons, builder, actionFactory)
    }
}
