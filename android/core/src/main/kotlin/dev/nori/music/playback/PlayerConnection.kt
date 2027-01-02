package dev.nori.music.playback

import dev.nori.music.SafeHandler
import dev.nori.music.data.key
import android.content.ComponentName
import android.content.Context
import android.os.Bundle
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import androidx.media3.session.MediaController
import androidx.media3.session.SessionCommand
import androidx.media3.session.SessionToken
import com.google.common.util.concurrent.MoreExecutors
import dalvik.annotation.optimization.CriticalNative
import dalvik.annotation.optimization.FastNative
import dev.nori.music.Nori
import dev.nori.music.core.R
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.queue.Hand
import dev.nori.music.ffi.queue.NextAction
import dev.nori.music.ffi.queue.Sleep
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.QueueMarks
import dev.nori.music.ffi.model.RadioStation
import dev.nori.music.ffi.model.stationSong
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.Mirror
import dev.nori.music.ffi.Press
import dev.nori.music.ffi.mirrorOp
import dev.nori.music.ffi.remote.Op
import dev.nori.music.ffi.remote.Reach
import dev.nori.music.remote.bare
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

enum class Repeat { OFF, ALL, ONE }

/** Everything a UI needs to draw the player. Position is deliberately absent: see [PlayerConnection.positionMs]. */
data class PlayerState(
    val connected: Boolean = false,
    val queue: List<Song> = emptyList(),
    val index: Int = -1,
    /** What a skip either way lands on, shuffle and repeat included; -1 at an end. Not [index] ± 1 under shuffle. */
    val nextIndex: Int = -1,
    val previousIndex: Int = -1,
    /** [queue]'s indices in the order they play: the shuffle order under shuffle, otherwise 0 until size. */
    val order: List<Int> = emptyList(),
    /** Indices of the songs added by hand (Play next, Add to queue). */
    val queued: Set<Int> = emptySet(),
    /** The station playing here as it is shown, with what it announces (the core's `on_air`); null for a song. */
    val onAir: Song? = null,
    val playing: Boolean = false,
    /** The displayed song's clock advances, including while watching a jam. */
    val advancing: Boolean = playing,
    val buffering: Boolean = false,
    val shuffle: Boolean = false,
    val repeat: Repeat = Repeat.OFF,
    val durationMs: Long = 0,
    /** Why the music stopped, the core's kind; the page says it in its words. */
    val error: dev.nori.music.ffi.model.PlaybackError? = null,
    /** The sleep timer (the core's); a time is on elapsedRealtime's clock. */
    val sleep: Sleep = Sleep.Off,
    /**
     * Playing from downloads while the server is unreachable; the original queue is parked after the
     * bridge block and comes back when the network does.
     */
    val bridging: Boolean = false,
    /** The server could not be reached: the song is held and tried again. */
    val waiting: Boolean = false,
    /**
     * Moves whenever a new queue is set (nori-queue `playlist_origin_gen`), so a page asks whether the
     * queue is its own (`playlist_from`) only then.
     */
    val origin: Int = 0,
    /** The page the queue of the device playing elsewhere was started from, if it says. */
    val originThere: PageOrigin? = null,
    /** The device playing while it is not this phone: the page shows and controls that one. */
    val playingOn: String? = null,
    /** Wakes visible lyrics once when a stationary mirror moves without starting its clock. */
    val mirrorSeek: Int = 0,
    /** What [playingOn] is, for its icon. */
    val playingOnKind: dev.nori.music.ffi.remote.DeviceKind? = null,
    /** How [playingOn]'s queue plays on; null when it doesn't say, and in a jam. */
    val modes: dev.nori.music.ffi.model.QueueModes? = null,
    /** The queue played before this one where the music plays, while it can be restored; null in a jam. */
    val previousQueue: dev.nori.music.ffi.model.PreviousQueue? = null,
    /** [playingOn] is the host of a jam this phone is a guest in: the page shows it, its controls go by [jam]. */
    val jamGuest: Boolean = false,
    /** A jam guest's controls by its role (the core's `jam_controls`): which show, and whether play joins it here again. */
    val jam: dev.nori.music.ffi.JamControls? = null,
) {
    val current: Song? get() = onAir ?: queue.getOrNull(index)

    /**
     * Lyrics follow the seek bar's clock. A mirrored device can report [playing] while buffering.
     * Only the local engine needs a separate reading for the audible tail of a pause.
     */
    internal inline fun placeRuns(local: () -> Boolean?): Boolean =
        if (playingOn != null) advancing else local() ?: playing

    internal fun nextMirrorSeek(previousMs: Long?, positionMs: Long, advancing: Boolean): Int =
        if (!advancing && previousMs != positionMs) mirrorSeek + 1 else mirrorSeek

    /** A live stream plays: it has no length, no lyrics and nothing to favorite. */
    val radio: Boolean get() = current?.isRadio == true

    /** What plays can be marked a favorite. */
    val starrable: Boolean get() = current?.starrable != false

    /** Whether the page offers [control] of a jam guest's [jam]: this phone's own player offers them all. */
    private fun offers(control: (dev.nori.music.ffi.remote.Controls) -> Reach): Boolean =
        !jamGuest || jam?.controls?.let(control).let { it != null && it != Reach.NOWHERE }
    val offersPlayPause: Boolean get() = offers { it.playPause }
    val offersSkip: Boolean get() = offers { it.skip }
    val offersSeek: Boolean get() = offers { it.seek }
    val offersReorder: Boolean get() = offers { it.reorder }
    val offersVolume: Boolean get() = offers { it.volume }
}

/**
 * The UI's only handle on playback. It talks to [PlaybackService] through a
 * MediaController, so the UI holds no player and the service can outlive it.
 * State is pushed on change; the playhead is pulled ([positionMs]) so that a
 * hidden player screen costs nothing.
 */
/**
 * How long a controller connected while the app is hidden is held after its last call: long enough for the
 * service to take a play into the foreground (which then keeps it up without a controller), short enough
 * that a pause or another device's command leaves nothing bound.
 */
private const val HIDDEN_HOLD_MS = 5_000L

/** A list longer than this is made into the player's items off the main thread, and handed to it in this process. */
private const val LONG_LIST = 300

/**
 * The songs of a queue, another list from any made after it: comparing long ones song by song, as every state
 * drawn from them would, holds the main thread. One that did not change stays the same list ([PlayerConnection]).
 */
private class QueueSongs(private val songs: List<Song>) : AbstractList<Song>(), RandomAccess {
    override val size get() = songs.size
    override fun get(index: Int) = songs[index]
    override fun equals(other: Any?) = this === other
    override fun hashCode() = System.identityHashCode(this)
}

/** Preparations run in parallel, but reach the controller in request order. Main thread only. */
internal class QueuePreparations(private val scope: CoroutineScope) {
    private var queue: Job? = null
    private var last: Job? = null
    private var replacing = false
    val busy get() = last?.isActive == true

    fun drop() {
        // The last append may itself be waiting on an earlier play. Cancel both.
        queue?.cancel()
        queue = null
        last = null
        replacing = false
    }

    /** A tap in the current queue supersedes a pending Play, but keeps additions to this queue. */
    fun jump() {
        if (replacing) drop()
    }

    fun <T : Any> make(pick: Boolean, prepare: suspend () -> T?, ready: (T, () -> Boolean) -> Unit) {
        if (pick) replacing = true
        val group = queue ?: SupervisorJob(scope.coroutineContext[Job]).also { queue = it }
        val before = last
        last = CoroutineScope(scope.coroutineContext + group).launch {
            // Even a rejected append must keep the next one behind the earlier play.
            var made: T? = null
            try {
                made = prepare()
            } finally {
                if (pick && made == null && group.isActive) replacing = false
                before?.join()
            }
            // The controller may reconnect after another queue has been picked.
            if (made != null) ready(made) {
                if (pick && group.isActive) replacing = false
                group.isActive
            }
        }
    }
}

@UnstableApi
class PlayerConnection(private val context: Context, private val nori: Nori) {
    private val _state = MutableStateFlow(PlayerState())
    val state: StateFlow<PlayerState> = _state
    /** The controller to the service, or the connection under way and what waits for it. */
    private var link: Link = Link.Disconnected

    /**
     * The app is on screen ([shown]): only then is a controller held. A call made while it is hidden (a
     * widget, another device's command through remote control, a plugin) connects for that call and lets go
     * [HIDDEN_HOLD_MS] later: a held controller keeps the service bound, so without a card it would stay up,
     * its engine and remote control's poll with it, until Android killed the process.
     */
    private var appShown = false
    private val letGo = Runnable {
        when {
            appShown -> {}
            // Still connecting: its calls are run first, and the hold starts again from them.
            link is Link.Connecting -> holdWhileHidden()
            else -> disconnect()
        }
    }

    /** The app came on screen or left it; leaving lets the controller go ([disconnect]). Main thread. */
    fun shown(on: Boolean) {
        appShown = on
        main.removeCallbacks(letGo)
        if (!on) disconnect()
    }

    /** A call made while hidden: the controller goes [HIDDEN_HOLD_MS] after the last one. */
    private fun holdWhileHidden() {
        if (appShown) return
        main.removeCallbacks(letGo)
        main.postDelayed(letGo, HIDDEN_HOLD_MS)
    }
    private val controller: MediaController? get() = (link as? Link.Connected)?.controller

    /** What was asked while connecting; [edit]: an edit of the queue ([change]). */
    private class Asked(val edit: Boolean, val action: (MediaController) -> Unit)

    private sealed interface Link {
        data object Disconnected : Link
        /** Forgotten by [disconnect]: one landing after it runs [pending] and is let go at once. */
        class Connecting(val future: com.google.common.util.concurrent.ListenableFuture<MediaController>) : Link {
            val pending = ArrayList<Asked>()
        }
        class Connected(val controller: MediaController) : Link
    }

    /** Moves whenever a new queue is set (nori-queue `playlist_origin_gen`): when to ask again which page it came from. */
    val queueOrigin: Int get() = PlaylistJni.origin(nori.sessionHandle)

    /** Whether the queue the player shows, here or on the device this one controls, was started from [page]. */
    fun playsFrom(page: PageOrigin): Boolean = nori.remotes.mirror.value?.takeUnless { nori.remotes.isGuest() }?.let { it.page == page }
        ?: nori.session.playlistFrom(dev.nori.music.ffi.library.PageQueue(page))

    /**
     * The device playing elsewhere (Remotes.mirror), which the page shows and every control here acts on
     * while there is one, or the host of a jam this phone is a guest in (Remotes.jamPlaying), shown only;
     * null while this phone plays.
     */
    private var mirror: Mirror? = null
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate + dev.nori.music.caught)


    /** The jam this phone is a guest in, while it is one: its controls go by its role. */
    private var jamGuest = false

    private fun mirrored(m: Mirror?, guest: Boolean, jam: dev.nori.music.ffi.JamControls?) {
        val was = mirror
        mirror = m
        jamGuest = guest
        when {
            m != null -> showMirror(m, guest, jam, was?.positionMs)
            // Back here: the page shows this phone's own player again.
            was != null -> {
                _mixing.value = false
                _mixMarks.value = MixMarks.NONE
                controller?.let { publish(it, queueChanged = true) } ?: run { _state.value = PlayerState() }
            }
        }
        answer(mirrorAsked)
    }

    /**
     * The mirrored device's queue and playback as the page's state; its rows are in play order already. A
     * jam [guest]'s play button shows what [jam] says.
     */
    private fun showMirror(m: Mirror, guest: Boolean, jam: dev.nori.music.ffi.JamControls?, previousMs: Long?) {
        _mixing.value = m.playing && m.mixing
        val old = _state.value
        val songs = m.rows.map { it.song }
        val queue = if (songs == old.queue) old.queue else songs
        val at = m.at?.toInt() ?: -1
        val fadeUs = if (!m.playing && m.fadeUs > 0u) m.fadeUs.toLong() - (android.os.SystemClock.elapsedRealtimeNanos() / 1000 - m.atUs).coerceAtLeast(0) else 0L
        if (fadeUs > 0 && appShown) {
            // Bound redraws even if the device disconnects before sending the final position.
            main.postDelayed({
                if (mirror === m) _state.value = _state.value.copy(advancing = false)
            }, (fadeUs + 999) / 1000)
        }
        val advancing = (m.playing || fadeUs > 0 && appShown) && !m.buffering
        _state.value = old.copy(
            connected = true, queue = queue, index = at,
            mirrorSeek = old.nextMirrorSeek(previousMs, m.positionMs, advancing),
            nextIndex = m.next?.toInt() ?: -1, previousIndex = m.previous?.toInt() ?: -1,
            order = if (old.order.size == queue.size && old.order.withIndex().all { (k, v) -> k == v }) old.order else queue.indices.toList(),
            queued = emptySet(), onAir = null, playing = jam?.playing ?: m.playing, advancing = advancing, buffering = m.buffering && m.playing, shuffle = m.shuffle,
            repeat = when (m.repeat.toInt()) { Player.REPEAT_MODE_ALL -> Repeat.ALL; Player.REPEAT_MODE_ONE -> Repeat.ONE; else -> Repeat.OFF },
            durationMs = (queue.getOrNull(at)?.duration?.toLong() ?: 0L) * 1000, error = null, bridging = false, playingOn = m.name, playingOnKind = m.kind, modes = m.modes, originThere = m.page,
            previousQueue = m.previousQueue.takeUnless { guest },
            jamGuest = guest, jam = jam, waiting = jam?.waiting == true,
        )
        _mixMarks.value = MixMarks(RustPlayerJni.mixMarksOf(m.mixInMs ?: -1, m.mixOut?.startMs ?: -1, _state.value.durationMs))
    }

    /** Use the host's playhead projection for both the seek bar and the lyrics. */
    private fun mirrorPosition(m: Mirror): Long =
        PlayheadJni.mirrorPosition(m)

    /**
     * [op] for the mirrored device; shown at once, as it is expected to come out. A jam guest's goes by its
     * role (the core's `jam_press`): to the host, or its play and pause to this phone's own listening.
     */
    private fun remote(op: Op, owner: Client? = null) {
        if (!jamGuest) return run { nori.remotes.command(op, owner) }
        nori.remotes.jamPress(op) { with { c -> if (op is Op.Pause) c.pause() else if (op is Op.Play) c.play() } }
    }

    /** [press] as the core asks it of the mirrored device [m] (`Mirror::op`). */
    private fun press(m: Mirror, press: Press) {
        mirrorOp(m.bare(), press)?.let { remote(it) }
    }

    /** The mirrored device's list index for the page's row [row]. */
    private fun remoteIndex(m: Mirror, row: Int): UInt? = m.rows.getOrNull(row)?.index

    /**
     * Where the seek bar is. Through a transition the player runs ahead of the ear (the held ending is
     * counted as played so the next track arrives in time to be mixed in); the sink says what is really
     * heard, and the bar shows that, in the song it belongs to (see publish) - held while the ear has
     * changed song and the page has not followed yet, and run on from where it was while the controller
     * is being built again and can answer nothing (reporting zero then makes the bar snap to 0:00 and
     * jump back a heartbeat later). Those rules are nori-player's (heard.rs Playhead); this is one JNI
     * call with primitives in and out per frame.
     */
    val positionMs: Long get() {
        mirror?.let { return mirrorPosition(it) }
        val c = controller ?: local() ?: return PlayheadJni.runOn(clock, android.os.SystemClock.elapsedRealtime(), _state.value.playing)
        return heard(c, _state.value.index)
    }

    /**
     * The service's own player on the main thread: it
     * lives in this process, on this thread, and answers at once. The controller is let go of while the
     * app is hidden (MainActivity.onStop) and connected again only after the first frame is out, and
     * connecting takes a moment more, in which the screen come back would otherwise show the song from
     * before it went.
     */
    private fun local(): Player? =
        PlaybackService.sessionPlayer?.takeIf { android.os.Looper.myLooper() == android.os.Looper.getMainLooper() }

    /**
     * The page brought up to date from the service's player in one read, for a screen coming back: called
     * before its first frame (MainActivity.onStart), so that frame shows the song playing now. Nothing is
     * read while the app is hidden; this is one look as it returns, and the controller's own state takes
     * over when it connects.
     */
    /**
     * The queue saved for the next start, shown while the playback service is not up yet, so the mini player
     * is there in the app's first frame; the player's own state takes over when the controller connects.
     * Off the main thread: it reads the database.
     */
    fun showSaved() {
        if (nori.receiverExpected(context)) return
        val q = runCatching { nori.core.loadQueue() }.getOrNull() ?: return
        val song = q.songs.getOrNull(q.index.toInt()) ?: return
        main.post {
            if (controller == null && mirror == null && _state.value.current == null) {
                _state.value = PlayerState(queue = q.songs, index = q.index.toInt(), durationMs = song.duration.toLong() * 1000)
            }
        }
    }

    fun catchUp() {
        // The engine may have slept for minutes (the songs offloaded): it reads its output now, so that the
        // first frame's seek bar starts from a fresh reading, not one run on from its last wake.
        engine()?.look()
        if (controller != null || mirror != null) return
        val p = local() ?: return
        if (p.mediaItemCount == 0) return
        publish(p, queueChanged = true)
    }

    /**
     * The song being heard and the place in it, while that is not what the player says. Through a
     * transition the player runs ahead of the ear: the held ending is counted as played the moment it
     * is decoded, so that the next track arrives in time to be mixed in, and the player is on the next
     * song while this one's ending still plays alone. The sink says what is really heard; the UI shows
     * that, in the song it belongs to; the song is left in [heardIndex]. False when the
     * player's own word is the truth.
     *
     * The sink's reading is taken when the player asks for its position, which with a deep buffer is
     * seconds apart, so it is run on from there at one times - and past the point where the mix takes
     * over the ear has left the song, whether or not the sink has been asked since. The rules live in
     * nori-audio (crates/audio/src/heard.rs), so any app on it shows the same.
     */
    private fun heard(c: Player): Boolean {
        // One call, primitives only. The queue is the core's own.
        read(HeardJni.at(clock, android.os.SystemClock.elapsedRealtime(), c.isPlaying, c.currentPosition))
        return heardIndex >= 0
    }

    /**
     * [heard] for the seek bar, whose page shows queue index [shown]: the place the bar shows. It goes by
     * the engine's own place, read in this process ([EnginePlayer.shownMs]), not by the controller's: a
     * controller's place is the session's last word run on at one times and held at the song's length,
     * put right only by a play, a pause or a seek, so a word taken off (the S22's first reading as the
     * phone was unlocked) kept the bar at the song's end with 14 s left. A controller that drifted like
     * that is put right as well, for the notification and the lock screen that go by the same word. The
     * controller's own place stands while a seek is on its way (it has the seek; the engine not yet) and
     * on another song than the engine's.
     */
    private fun heard(c: Player, shown: Int): Long {
        val raw = c.currentPosition
        val now = android.os.SystemClock.elapsedRealtime()
        val on = c.currentMediaItemIndex
        val engine = engine()?.takeIf { seekHold == null }
        val r = PlayheadJni.position(clock, now, c.isPlaying, on, raw, shown, engine?.handle ?: 0L)
        val out = read(r)
        if (c === controller && c.isPlaying && r < 0 && now - reanchored > REANCHOR_GAP_MS) {
            reanchored = now
            dev.nori.music.NoriLog.i("seek bar: the controller ran on to $raw ms, the engine is at ${engine?.shownMs(on)} ms: the session says its place again")
            engine?.reanchor()
        }
        if (tracePositions) android.util.Log.d("noripos", "raw=$raw engine=${engine?.shownMs(on)} out=$out on=$on shown=$shown heard=$heardIndex c=${c.javaClass.simpleName} t=${Thread.currentThread().name}")
        return out
    }

    val placeRuns: Boolean get() = _state.value.placeRuns { engine()?.placeRuns }

    /** The service's engine, on the main thread only (where it lives): null with no service. */
    private fun engine(): EnginePlayer? =
        PlaybackService.rustPlayer?.takeIf { android.os.Looper.myLooper() == android.os.Looper.getMainLooper() }

    /** When a drifted controller was last put right ([heard]), elapsed realtime ms. */
    private var reanchored = Long.MIN_VALUE / 2

    /** Unpacks an answer into [heardIndex]; returns the place in it. */
    private fun read(r: Long): Long {
        heardIndex = ((r ushr 44) and 0x7FFFF).toInt() - 1
        // The ear changed song between two readings: the page changes with it now, not at the next one.
        if ((r ushr 43) and 1L != 0L) main.post { controller?.let { publish(it, queueChanged = false) } }
        return r and ((1L shl 43) - 1)
    }

    /** What [heard] last found: the queue index the ear is on (-1: the player's own). */
    private var heardIndex = -1
    /** nori-audio's reading of the transition engine: see crates/audio/src/heard.rs. */
    private val clock = HeardJni.create(nori.sessionHandle)

    private val _mixing = MutableStateFlow(false)
    /**
     * A mix (AutoMix, a crossfade) is being heard right now, while the music plays. Pushed, not polled:
     * the player says when a mix starts and stops being heard (nori-engine nudges [publish], as for a
     * change of song), so between mixes nothing runs for it.
     * Apart from [state], so that a mix starting recomposes only what says so.
     */
    val mixing: StateFlow<Boolean> = _mixing

    private val _mixMarks = MutableStateFlow(MixMarks.NONE)
    /** The mixes in and out of the song shown, for its seek bar; pushed as [mixing] is. */
    val mixMarks: StateFlow<MixMarks> = _mixMarks

    /** The player's own place, as the controller runs it on: for the test bridge's traces only. */
    val playerPositionMs: Long get() = controller?.currentPosition ?: -1L

    fun connect() {
        if (link != Link.Disconnected) return
        val future = MediaController.Builder(context, SessionToken(context, ComponentName(context, PlaybackService::class.java))).buildAsync()
        val connecting = Link.Connecting(future)
        link = connecting
        future.addListener({
            val c = runCatching { future.get() }.getOrNull()
            if (link !== connecting) {
                // Disconnected meanwhile: what was asked of it is done, and it is let go. What waits for a newer
                // controller's list waits on.
                c?.let { if (link !is Link.Connected) turns.finish(); connecting.pending.forEach { p -> p.action(it) }; connecting.pending.clear(); it.release() }
                return@addListener
            }
            if (c == null) {
                // What waited for it goes with it, not to a later connection.
                dev.nori.music.NoriLog.w("player: the controller would not connect; ${connecting.pending.size} actions dropped")
                link = Link.Disconnected
                answer(asked)
                return@addListener
            }
            link = Link.Connected(c)
            c.addListener(listener)
            // A mix starting or ending is a change to the UI, and the player itself fires no event for it.
            PlaybackService.onMixingChanged = { main.post { controller?.let { publish(it, queueChanged = false) } } }
            // A new queue made in the core: its origin read again once the service has set it.
            PlaybackService.onQueueSet = { main.post { controller?.let { publish(it, queueChanged = true) } } }
            PlaybackService.onLanded = { followSeek() }
            publish(c, queueChanged = true)
            // An action run here that finds no controller again waits for the next one.
            val waited = connecting.pending.toList()
            connecting.pending.clear()
            waited.forEach { with(it.edit, it.action) }
            holdWhileHidden()
        }, MoreExecutors.directExecutor())
    }

    fun disconnect() {
        seekHold = null
        if (link is Link.Connected) turns.finish()
        (link as? Link.Connected)?.controller?.let { it.removeListener(listener); it.release() }
        link = Link.Disconnected
        // Nothing to tell while no controller is connected: no wake of the main thread for it.
        PlaybackService.onMixingChanged = null
        PlaybackService.onQueueSet = null
        PlaybackService.onLanded = null
        _state.value = _state.value.copy(connected = false)
        // Nothing more will come of what was asked.
        answer(asked)
    }

    /**
     * Every controller call goes through here, and a MediaController may only be touched from the main
     * thread - it throws otherwise. Callers are not all on it (switching servers happens on an IO
     * thread while the network is being probed), so anything arriving from elsewhere is posted rather
     * than left to blow up in the caller's face.
     */
    private fun with(action: (MediaController) -> Unit) = with(edit = false, action)

    private fun with(edit: Boolean, action: (MediaController) -> Unit) {
        if (android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) {
            SafeHandler().post { with(edit, action) }
            return
        }
        if (link == Link.Disconnected) connect()
        holdWhileHidden()
        when (val l = link) {
            is Link.Connected -> if (edit) turns.edit { action(l.controller) } else turns.ask { action(l.controller) }
            is Link.Connecting -> l.pending += Asked(edit, action)
            // The connection failed at once: nothing to run it on.
            Link.Disconnected -> {}
        }
    }

    /** The order of what the controller is asked and what [change] edits past it. */
    private val turns = Turns { main.post(it) }

    /**
     * [edit], songs added or removed, on the session's own player. A controller announces an edit before the
     * service has made it, so the page would read the whole queue twice for each: as the controller foresaw
     * it, then as it is. Behind something [c] was just asked, and while the session shows another device or
     * a cast, the edit goes through [c]; one of [many] songs on the session's player, once [c]'s are there.
     */
    private fun change(c: MediaController, many: Boolean = false, edit: (Player) -> Unit) {
        if (many && turns.commanded) return turns.past(through = { edit(c) }) { change(c, many = true, edit) }
        val own = local()?.takeIf { !turns.commanded && PlaybackService.near?.invoke() === it }
        if (own == null) return edit(if (many) PlaybackService.near?.invoke() ?: c else c)
        edit(own)
        // Told by the controller's own event, which comes first, unless that is held back by a command under way.
        main.post { if (controller === c && !holdsCoreQueue()) publish(c, queueChanged = true) }
        turns.edited()
    }

    /** The core's kind of [error], from the code RustPlayer gave it (stoppedByItself; media3's audio output codes are the 5000s); the page says it in its words, not the exception's. */
    private fun kindOf(error: PlaybackException): dev.nori.music.ffi.model.PlaybackError = when {
        error.errorCode in 5000 until 6000 -> dev.nori.music.ffi.model.PlaybackError.OUTPUT
        error.errorCode == PlaybackException.ERROR_CODE_IO_FILE_NOT_FOUND -> dev.nori.music.ffi.model.PlaybackError.MISSING_FILE
        error.errorCode == PlaybackException.ERROR_CODE_AUTHENTICATION_EXPIRED -> dev.nori.music.ffi.model.PlaybackError.SIGN_IN
        error.errorCode == PlaybackException.ERROR_CODE_PERMISSION_DENIED -> dev.nori.music.ffi.model.PlaybackError.BLOCKED
        error.errorCode == PlaybackException.ERROR_CODE_IO_NO_PERMISSION -> dev.nori.music.ffi.model.PlaybackError.SOURCE
        error.errorCode in 3000 until 5000 -> dev.nori.music.ffi.model.PlaybackError.AUDIO
        error.isNetworkish() -> dev.nori.music.ffi.model.PlaybackError.NETWORK
        else -> dev.nori.music.ffi.model.PlaybackError.OTHER
    }

    private val listener = object : Player.Listener {
        override fun onEvents(player: Player, events: Player.Events) {
            followSeek()
            publish(player, events.contains(Player.EVENT_TIMELINE_CHANGED))
        }

        override fun onPlayerError(error: PlaybackException) {
            _state.value = _state.value.copy(error = kindOf(error))
        }
    }

    /** The core queue's revision the page's queue was read at; -1 when it was not read from the core. */
    private var viewRev = -1L

    /** The songs last read from the core and its list's revision then (0: none), so they are not sent again. */
    private var heldSongs = emptyList<Song>()
    private var heldList = 0uL

    /** Whether [heldSongs] are the core's queue as it is now. */
    private fun holdsCoreQueue() = viewRev >= 0 && PlaylistJni.rev(nori.sessionHandle) == viewRev


    private fun publish(from: Player, queueChanged: Boolean) {
        // The session follows the mirrored device then; the page reads it from the core instead.
        if (mirror != null) return
        // A controller an edit has not reached yet still has the old list and places ([change]).
        val p = from.takeUnless { turns.behind && it is MediaController } ?: local() ?: from
        val old = _state.value
        val item = p.currentMediaItem
        val fresh = queueChanged || !old.connected
        val look = fresh || p.shuffleModeEnabled != old.shuffle
        // The queue is the core's (crates/queue/src/playlist.rs), read in one call; the controller's copy
        // of it trails the service a little, and while the two differ in length the core reads the
        // player's own list instead (playlist_view_of). A timeline change is not always a queue change (a
        // song's source opening is one too), so the core's revision is asked first and a queue the page
        // already holds is not copied over again; nor are its songs when only the order changed.
        val same = look && holdsCoreQueue() && old.queue === heldSongs && old.queue.size == p.mediaItemCount
        val view = if (look && !same) nori.session.playlistViewFor(heldList, p.mediaItemCount.toUInt()) ?: playerView(p) else null
        if (view != null) { viewRev = view.rev.toLong(); heldSongs = view.songsOver(heldSongs); heldList = view.listRev }
        val queue = if (view != null) heldSongs else old.queue
        val order = view?.order?.map { it.toInt() } ?: old.order
        val queued = view?.queued?.mapTo(HashSet()) { it.toInt() } ?: old.queued
        // The song on the page is the one being heard. Into a transition the player has moved on to
        // the next song while the ending of this one still plays alone (see heard); the page stays
        // on this song until the mix is heard, and moves to the next one the moment it is, even while
        // the player is still on the old one. Which row of the page's list that is, the core decides
        // (crates/queue/src/heard.rs shown_row).
        val heardIndex = p.takeIf { from is MediaController && heard(it) }?.let {
            val page = if (queue === heldSongs && holdsCoreQueue()) null else queue.map { it.key }
            nori.session.heardShownRow(this.heardIndex.takeIf { it >= 0 }?.toUInt(), page, item?.key)?.toInt()
        }
        _mixing.value = p.isPlaying && PlaybackService.rustPlayer?.mixing == true
        _state.value = old.copy(
            connected = true, queue = queue, order = order, queued = queued,
            index = if (p.mediaItemCount == 0) -1 else heardIndex ?: p.currentMediaItemIndex,
            nextIndex = if (p.mediaItemCount == 0) -1 else p.nextMediaItemIndex,
            previousIndex = if (p.mediaItemCount == 0) -1 else p.previousMediaItemIndex,
            onAir = PlaybackService.rustPlayer?.onAir?.takeIf { it.key == item?.key },
            playing = p.isPlaying, advancing = p.isPlaying, buffering = p.playbackState == Player.STATE_BUFFERING && p.playWhenReady,
            // A weighted shuffle plays a pre-spread list with the player's shuffle off so the order sticks;
            // the core keeps the control lit until the user turns it off or starts a plain Play.
            shuffle = p.shuffleModeEnabled || PlaylistJni.shuffleShown(nori.sessionHandle),
            repeat = when (p.repeatMode) { Player.REPEAT_MODE_ALL -> Repeat.ALL; Player.REPEAT_MODE_ONE -> Repeat.ONE; else -> Repeat.OFF },
            // The heard song's length while the ear is a song behind the player, else the player's, else
            // the tags' (nori_player::heard::shown_duration_ms).
            durationMs = PlayheadJni.durationMs(heardIndex?.let { queue[it].duration.toLong() } ?: -1, p.duration, item?.mediaMetadata?.durationMs ?: 0),
            // Asked of the player, which still has it after the page was away as the music stopped.
            error = p.playerError?.let { old.error ?: kindOf(it) },
            bridging = view?.bridging ?: old.bridging,
            waiting = p.playWhenReady && PlaybackService.rustPlayer?.waiting == true,
            origin = PlaylistJni.origin(nori.sessionHandle), playingOn = null, playingOnKind = null, modes = null, originThere = null,
            // Only a new queue changes it, and that is a queue change.
            previousQueue = if (fresh) nori.coreNow?.previousQueue() else old.previousQueue,
            // Nothing of a jam left behind; a guest whose jam is not seen yet still only shows its queue.
            jamGuest = nori.remotes.isGuest(), jam = null,
            sleep = nori.session.sleep(),
        )
        _mixMarks.value = _state.value.let { s -> PlaybackService.rustPlayer?.mixMarks(s.index, s.durationMs) } ?: MixMarks.NONE
    }

    /**
     * The whole list of this view: the songs it brings, between those [held] already (`PlaylistView.held_start`).
     * The same list when nothing in it changed, so nothing drawing it looks again.
     */
    private fun dev.nori.music.ffi.queue.PlaylistView.songsOver(held: List<Song>): List<Song> {
        val (start, end) = heldStart.toInt() to heldEnd.toInt()
        if (songs.isEmpty() && start + end == held.size) return held
        return QueueSongs(ArrayList<Song>(start + songs.size + end).apply {
            addAll(held.subList(0, start))
            addAll(songs)
            addAll(held.subList(held.size - end, held.size))
        })
    }

    /** The player's own list as the core reads it while it trails the core's (playlist_view_of). */
    private fun playerView(p: Player): dev.nori.music.ffi.queue.PlaylistView {
        val items = List(p.mediaItemCount) { p.getMediaItemAt(it) }
        val t = p.currentTimeline
        val order = ArrayList<UInt>(t.windowCount)
        var i = if (t.isEmpty) C.INDEX_UNSET else t.getFirstWindowIndex(p.shuffleModeEnabled)
        while (i != C.INDEX_UNSET) { order += i.toUInt(); i = t.getNextWindowIndex(i, Player.REPEAT_MODE_OFF, p.shuffleModeEnabled) }
        return nori.session.playlistViewOf(items.keys(), items.map { it.queuedAs() ?: dev.nori.music.ffi.queue.Hand.NO }, order)
    }

    private fun items(songs: List<Song>, register: Boolean = true): List<MediaItem> {
        val cover = { song: Song -> CarArt.cover(context, song.coverArt, NOTIFICATION_ART)?.toString() }
        val items = if (register) songs.toMediaItems(nori.session, cover) else songs.heldMediaItems(cover)
        return items.map { if (it.isRadio) it.asStation() else it }
    }

    /**
     * [songs] as the player's items, finished by [with], handed to [then] with the controller. A long list is
     * made off the main thread, which would stand still for as long; what comes after it waits for it, so each
     * lands in the order asked for. A queue picked meanwhile ([pick]: this is one) leaves out what was still
     * being made for the last.
     */
    private fun made(songs: List<Song>, pick: Boolean, with: (List<MediaItem>) -> List<MediaItem>, owner: Client? = null, then: (MediaController, List<MediaItem>) -> Unit) {
        if (pick) making.drop()
        if (owner == null && !making.busy && songs.size <= LONG_LIST) return with(edit = !pick) { c -> then(c, with(items(songs))) }
        making.make(pick, {
            kotlinx.coroutines.withContext(Dispatchers.Default) {
                val prepared = with(items(songs, register = owner == null))
                if (owner == null || nori.registerQueued(owner, songs)) prepared else null
            }
        }) { made, accept ->
            with(edit = !pick) { c -> if (accept()) then(c, made) }
        }
    }

    /** The player a new queue of [made] is set on: a long one is not copied through the controller [c]. */
    private fun setter(c: MediaController, made: List<MediaItem>): Player = if (made.size > LONG_LIST) PlaybackService.near?.invoke() ?: c else c

    private val _picks = MutableStateFlow(0)
    /** Counts what was picked to play here: a Play still reading its songs gives way to it. */
    val picks: StateFlow<Int> = _picks

    private val making = QueuePreparations(scope)

    // ---- queue ----

    /**
     * A new queue of [songs]. [from]: the page they are the songs of (its Play, Shuffle or a row of its
     * list), which that page then answers for; null for a queue from no page (one song, a selection, a
     * radio or a mix drawn from a song, a queue picked up from the server). [startMs]: where in the first
     * song it starts.
     */
    fun play(songs: List<Song>, startIndex: Int = 0, shuffle: Boolean = false, from: PageOrigin? = null, startMs: Long = 0) = with { c ->
        if (songs.isEmpty()) return@with
        _picks.value++
        mirror?.let { m ->
            remote(Op.Replace(songs, startIndex.coerceIn(0, songs.lastIndex).toUInt(), startMs, true, null, shuffle, m.repeat, null, null, null, QueueMarks(from, emptyList(), emptyList()), null))
            return@with
        }
        engine()?.takeIf { it.receiving }?.let {
            making.drop()
            it.playReceived(songs, startIndex, shuffle)
            return@with
        }
        // Shuffle lit when this start asked for shuffle; cleared on a plain Play, so the album
        // control does not stay on after the row's Play starts some other queue. Pause and resume on
        // the page's own queue do not come through here, and leave the light as it was. Said to the
        // core at once, so the page does not flicker while the queue's own change is on its way.
        nori.session.playlistReplacing()
        nori.session.playlistShowShuffle(shuffle)
        c.shuffleModeEnabled = shuffle
        made(songs, pick = true, { startedFrom(it, from) }) { to, made ->
            val p = setter(to, made)
            // A shuffled start is the core's pick (Controls.setMediaItems). media3 reads an unset index from a
            // controller as the song playing now at its place, so the start is reset rather than left unset.
            // As it stands by now: Shuffle may have been pressed while a long list was made.
            if (p !== c) p.shuffleModeEnabled = c.shuffleModeEnabled
            if (shuffle) p.setMediaItems(made, true) else p.setMediaItems(made, startIndex.coerceIn(0, songs.lastIndex), startMs)
            p.prepare()
            p.play()
        }
    }

    /** Media3 still shows the last item when the queue has run out. */
    val ended: Boolean get() = mirror == null && (controller ?: local())?.playbackState == Player.STATE_ENDED

    /**
     * [songs] as the new queue around the song playing, which is [songs][at]: it goes on where it is,
     * playing or paused, rather than starting again (a tap on it in its own album's list). Any other
     * song plays as [play] would.
     */
    fun keepPlaying(songs: List<Song>, at: Int, from: PageOrigin? = null) = with { c ->
        _picks.value++
        // The device this one controls plays it: the list becomes its queue, and it goes on where it is.
        mirror?.let { m ->
            val playing = m.rows.getOrNull(m.at?.toInt() ?: -1)?.song
            if (playing != null && playing.key == songs.getOrNull(at)?.key) {
                remote(Op.Replace(songs, at.toUInt(), mirrorPosition(m), m.playing, null, false, m.repeat, null, null, null, QueueMarks(from, emptyList(), emptyList()), null))
                return@with
            }
        }
        if (mirror != null || engine()?.receiving == true || c.playbackState == Player.STATE_ENDED || c.currentMediaItem?.key != songs.getOrNull(at)?.key) return@with play(songs, at, from = from)
        nori.session.playlistReplacing()
        nori.session.playlistShowShuffle(false)
        c.shuffleModeEnabled = false
        val playing = songs[at].key
        made(songs, pick = true, { all -> startedFrom(all.toMutableList().also { it[at] = it[at].kept() }, from) }) { to, made ->
            val p = setter(to, made)
            if (p !== c) p.shuffleModeEnabled = c.shuffleModeEnabled
            // The next song came while a long list was made: it starts from the one tapped.
            p.setMediaItems(made, at, if (p.currentMediaItem?.key == playing) p.currentPosition else 0)
        }
    }

    /**
     * Play [songs] shuffled into [order] (positions in it, the core's weighted shuffle; media3's own would
     * undo the spread). Shuffle turned off then plays [songs] in their order from the song playing.
     */
    fun playShuffledOrder(songs: List<Song>, order: List<UInt>, from: PageOrigin? = null) = with { c ->
        if (songs.isEmpty() || order.isEmpty()) return@with
        _picks.value++
        mirror?.let { m ->
            remote(Op.Replace(songs, order.first(), 0, true, order, true, m.repeat, null, null, null, QueueMarks(from, emptyList(), emptyList()), null))
            return@with
        }
        engine()?.takeIf { it.receiving }?.let {
            making.drop()
            it.playReceived(songs, order.first().toInt(), true)
            return@with
        }
        nori.session.playlistReplacing()
        nori.session.playlistShowShuffle(true)
        c.shuffleModeEnabled = true
        made(songs, pick = true, { all -> startedFrom(all.toMutableList().also { it[0] = it[0].shuffled(order.map(UInt::toInt).toIntArray()) }, from) }) { to, made ->
            val p = setter(to, made)
            if (p !== c) p.shuffleModeEnabled = c.shuffleModeEnabled
            p.setMediaItems(made, order.first().toInt(), 0)
            p.prepare()
            p.play()
        }
    }

    // Where these land is the core's (nori_player::playlist::Playlist::take): after the playing song, and
    // for "last" after the songs added by hand before them, whatever the shuffle order says.
    fun playNext(songs: List<Song>) = with(edit = true) {
        if (mirror != null) return@with run { remote(Op.Add(songs, true)) }
        added(songs, Hand.NEXT)
    }

    private fun added(songs: List<Song>, how: Hand, owner: Client? = null) = made(songs, pick = false, { all -> all.map { it.queued(how) } }, owner) { c, made ->
        change(c, many = made.size > LONG_LIST) { p ->
            // Connecting and preparing a long playlist can both outlive the profile that asked.
            if (owner != null && nori.clientNow !== owner) return@change
            p.addMediaItems(made)
            if (p.playbackState == Player.STATE_IDLE) p.prepare()
        }
    }

    fun enqueue(songs: List<Song>, owner: Client? = null) = with(edit = true) {
        if (owner != null && nori.clientNow !== owner) return@with
        if (mirror != null) return@with run { remote(Op.Add(songs, false), owner) }
        added(songs, Hand.LAST, owner)
    }

    /** [station] as the queue, on the device playing; a jam guest's listening is the host's. */
    fun playRadio(station: RadioStation) {
        if (!jamGuest) play(listOf(stationSong(station)))
    }

    /** Runs [action] on the main thread once the service is up (connecting to it starts it). */
    fun connected(action: () -> Unit) = with { action() }

    /** A remote favorite only needs the service. End its wait even if the controller fails
     * so the next start cannot deliver an old press. Called on the main thread. */
    internal fun startForFavorites(done: () -> Unit) {
        try {
            connect()
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("player: could not start for a favorite: $e")
            return done()
        }
        holdWhileHidden()
        val starting = link as? Link.Connecting ?: return done()
        starting.future.addListener({ done() }) { main.post(it) }
    }

    fun skipTo(index: Int) = with { c ->
        _picks.value++
        mirror?.let { m -> remoteIndex(m, index)?.let { press(m, Press.Jump(it)) }; return@with }
        making.jump()
        c.seekToDefaultPosition(index); if (c.playbackState == Player.STATE_IDLE) c.prepare(); c.play()
    }
    fun remove(index: Int) = with(edit = true) { c ->
        mirror?.let { m -> remoteIndex(m, index)?.let { press(m, Press.Remove(it)) }; return@with }
        change(c) { p -> if (index < p.mediaItemCount) p.removeMediaItem(index) }
    }
    /** Undo of [remove]: [song] back where it was (the core's `playlist_restore`, or the mirrored device's), or at [index] if the core no longer has it. */
    fun restore(song: Song, index: Int) = with(edit = true) { c ->
        if (mirror != null) return@with run { nori.remotes.putBack(song.key) }
        change(c) { p ->
            p.addMediaItem(index.coerceIn(0, p.mediaItemCount), items(listOf(song)).single().restored())
            if (p.playbackState == Player.STATE_IDLE) p.prepare()
        }
    }
    fun move(from: Int, to: Int) = with { c ->
        mirror?.let { m ->
            val a = remoteIndex(m, from)
            val b = remoteIndex(m, to)
            if (a != null && b != null) press(m, Press.Move(a, b))
            return@with
        }
        // The controller can acknowledge its optimistic timeline before the service edits the
        // core queue. Apply the move on the same main thread and publish it before ticket() answers.
        val session = local()
        if (session == null) return@with c.moveMediaItem(from, to)
        session.moveMediaItem(from, to)
        // A song moved past the one playing changes that one's place, which the controller learns later.
        turns.edited()
        publish(c, queueChanged = true)
    }
    fun clear() = with { making.drop(); it.clearMediaItems() }

    // ---- transport ----

    /** Also prepares a queue that was restored but never loaded. */
    fun toggle() = with { c ->
        mirror?.let { m -> press(m, if (_state.value.playing) Press.Pause else Press.Play); return@with }
        Util.handlePlayPauseButtonAction(c)
    }
    fun next() = with { c ->
        mirror?.let { m -> press(m, Press.Next); return@with }
        seekHold = null
        // With nothing after, the service refills the queue and takes the skip when songs land
        // (nori_queue's next_action).
        when (dev.nori.music.ffi.queue.nextAction(c.hasNextMediaItem())) {
            NextAction.SKIP -> c.seekToNextMediaItem()
            NextAction.FILL_THEN_SKIP -> c.sendCustomCommand(SessionCommand(PlaybackService.CMD_FILL_NEXT, Bundle.EMPTY), Bundle.EMPTY)
        }
    }
    /** A rewind is a seek to the top, not a skip; the rule mirrors the service's (media3 rewinds past three seconds). */
    fun previous() = with { c ->
        mirror?.let { m -> press(m, Press.Previous); return@with }
        // Restart here, or let the player's own previous decide: nori_player::queue::previous_restarts.
        if (nori.session.queuePreviousRestarts(c.currentPosition, c.hasPreviousMediaItem())) { seekTo(0); if (!c.playWhenReady) c.play() }
        else { seekHold = null; c.seekToPrevious() }
    }
    /** The song before, even well into this one - a swipe is a request for the other record, not a restart. */
    fun previousItem() = with { c ->
        mirror?.let { m -> _state.value.previousIndex.takeIf { it >= 0 }?.let { remoteIndex(m, it) }?.let { press(m, Press.Jump(it)) }; return@with }
        seekHold = null
        c.seekToPreviousMediaItem()
    }

    /** Commands numbered by [ticket], and the last of them whose outcome [state] shows. */
    private var asked = 0L
    private val _answered = MutableStateFlow(0L)
    /**
     * The last [ticket] whose command's outcome [state] shows, done or not: set only after that state is,
     * so a screen that reads both never sees an answer ahead of its state. What a screen that drew a skip,
     * move or removal ahead waits for ([dev.nori.music.data.Pending]).
     */
    val answered: StateFlow<Long> = _answered
    /** The last command sent to the device shown ([mirror]): answered by the next state it shows. */
    private var mirrorAsked = 0L

    /**
     * A number for the command just asked of this connection: [answered] reaches it once [state] shows
     * what came of it. Here, once the controller's listeners have published it (they run on a message
     * posted to the front of the queue); on another device, with the next state of it shown (as foreseen
     * by the core, or its own answer), or once it is no longer shown.
     */
    fun ticket(): Long {
        val n = ++asked
        with { _ -> if (mirror != null) mirrorAsked = n else main.post { answer(n) } }
        return n
    }

    private fun answer(n: Long) {
        if (n > _answered.value) _answered.value = n
    }

    fun seekMix(index: Int, ms: Long) = with { c ->
        if (mirror != null || index !in 0 until c.mediaItemCount) return@with
        if (index == _state.value.index) seekTo(ms) else {
            PlayheadJni.jumped(clock)
            seekHold = null
            c.seekTo(index, ms)
        }
    }

    /** A seek. The bar holds its place ([pendingSeek]) until the engine says it landed there ([followSeek]). */
    fun seekTo(ms: Long) = with { c ->
        mirror?.let { m -> press(m, Press.Seek(ms)); return@with }
        // Asked for: the bar and the lyrics go there as they are, even a moment back (heard.rs Playhead).
        PlayheadJni.jumped(clock)
        val e = engine()
        // A receiver seeks on the server's timeline. There is no local queue jump to wait for.
        seekHold = if (e?.receiving == true) null else SeekHold(ms, e, e?.jumpsSent ?: 0L)
        // A tap is a place in the song on the page. While the ear is still on the song the player
        // has left (see publish), that is the earlier song: the seek goes to it, not to the one the
        // player is already counting.
        val heardIndex = _state.value.index.takeIf { heard(c) && it >= 0 && it != c.currentMediaItemIndex }
        if (heardIndex != null) c.seekTo(heardIndex, ms) else c.seekTo(ms)
    }

    /**
     * A seek to [ms] held until [engine] lands a jump sent after its [after] jumps; no engine: none to wait for.
     */
    private class SeekHold(val ms: Long, val engine: EnginePlayer?, val after: Long)
    private var seekHold: SeekHold? = null
        set(hold) { field = hold; _pendingSeek.value = hold?.ms }
    /**
     * Where a seek asked to go, until the engine has landed it. The seek bar holds this instead of its
     * own timer, so a slow seek reads as one held place rather than a jump, a snap-back and a glide.
     */
    private val _pendingSeek = MutableStateFlow<Long?>(null)
    val pendingSeek: StateFlow<Long?> = _pendingSeek
    private val main by lazy { SafeHandler() }

    /**
     * Lets the bar go once the engine has landed a jump sent after the seek (its position event), or the
     * engine it was sent to is gone.
     */
    private fun followSeek() {
        val hold = seekHold ?: return
        val e = engine()
        if (e == null || e !== hold.engine || (e.jumpsSent > hold.after && e.landedAll)) seekHold = null
    }

    fun setShuffle(on: Boolean) = with {
        mirror?.let { m -> press(m, Press.Shuffle(on)); return@with }
        if (engine()?.receiving != true) nori.session.playlistShowShuffle(on)
        it.shuffleModeEnabled = on
        _state.value = _state.value.copy(shuffle = on || it.shuffleModeEnabled)
    }

    /** Repeat in media3's numbering (off 0, one 1, all 2). */
    private fun setRepeat(mode: Int) = with { c ->
        mirror?.let { m -> press(m, Press.Repeat(mode.toUByte())); return@with }
        c.repeatMode = mode
    }

    /** Everything after the song playing in play order leaves the queue, here or on the mirrored device. */
    fun clearUpcoming() = with { c ->
        mirror?.let { m -> press(m, Press.Clear); return@with }
        c.sendCustomCommand(SessionCommand(PlaybackService.CMD_CLEAR, Bundle.EMPTY), Bundle.EMPTY)
    }

    /** Undo of [clearUpcoming]: the songs it took out go back where they were, where it was made. */
    fun putBackCleared() = with { c ->
        if (mirror != null) return@with run { nori.remotes.putBackCleared() }
        c.sendCustomCommand(SessionCommand(PlaybackService.CMD_PUT_BACK_CLEARED, Bundle.EMPTY), Bundle.EMPTY)
    }

    /** Takes back previous queue [id] ([PlayerState.previousQueue]), here or on the mirrored device; the two swap. */
    fun restoreQueue(id: Long) = with { c ->
        _picks.value++
        if (mirror != null) return@with remote(Op.RestoreQueue(id))
        making.drop()
        c.sendCustomCommand(SessionCommand(PlaybackService.CMD_RESTORE_QUEUE, Bundle.EMPTY), Bundle().apply { putLong(PlaybackService.ARG_QUEUE, id) })
    }

    /** Previous queue [id] is offered no more, where it was on offer; [back] undoes that just after. */
    fun dismissQueue(id: Long, back: Boolean) = with { c ->
        if (mirror != null) return@with remote(Op.DismissQueue(id, back))
        c.sendCustomCommand(SessionCommand(PlaybackService.CMD_DISMISS_QUEUE, Bundle.EMPTY), Bundle().apply { putLong(PlaybackService.ARG_QUEUE, id); putBoolean(PlaybackService.ARG_BACK, back) })
    }

    /** What a plugin asked of the player (crates/plugins session.rs), through the same controls a press uses. */
    fun plugin(control: dev.nori.music.ffi.plugins.Control) = when (control) {
        is dev.nori.music.ffi.plugins.Control.Play -> with { c -> if (!_state.value.playing) { mirror?.let { m -> press(m, Press.Play) } ?: Util.handlePlayButtonAction(c) } }
        is dev.nori.music.ffi.plugins.Control.Pause -> with { c -> mirror?.let { m -> press(m, Press.Pause) } ?: Util.handlePauseButtonAction(c) }
        is dev.nori.music.ffi.plugins.Control.Next -> next()
        is dev.nori.music.ffi.plugins.Control.Previous -> previous()
        is dev.nori.music.ffi.plugins.Control.Seek -> seekTo(control.ms.toLong())
        is dev.nori.music.ffi.plugins.Control.PlayAt -> skipTo(control.index.toInt())
        is dev.nori.music.ffi.plugins.Control.SetShuffle -> setShuffle(control.on)
        is dev.nori.music.ffi.plugins.Control.SetRepeat -> setRepeat(when (control.repeat) {
            dev.nori.music.ffi.plugins.Repeat.OFF -> Player.REPEAT_MODE_OFF
            dev.nori.music.ffi.plugins.Repeat.ONE -> Player.REPEAT_MODE_ONE
            dev.nori.music.ffi.plugins.Repeat.ALL -> Player.REPEAT_MODE_ALL
        })
        is dev.nori.music.ffi.plugins.Control.Add -> if (control.next) playNext(control.songs) else enqueue(control.songs)
        is dev.nori.music.ffi.plugins.Control.Remove -> remove(control.index.toInt())
        is dev.nori.music.ffi.plugins.Control.Move -> move(control.index.toInt(), control.to.toInt())
        is dev.nori.music.ffi.plugins.Control.Clear -> clearUpcoming()
    }

    fun cycleRepeat() = with { c ->
        mirror?.let { m -> press(m, Press.Repeat(dev.nori.music.ffi.queue.queueNextRepeat(m.repeat))); return@with }
        c.repeatMode = dev.nori.music.ffi.queue.queueNextRepeat(c.repeatMode.toUByte()).toInt()
    }

    /** AutoMix or autofill, by its setting's [name], on the mirrored device. */
    fun queueMode(name: String, value: String) {
        if (mirror != null) remote(Op.QueueMode(name, value))
    }

    /**
     * A sound page is tuned ([on]) until this is said again or [disconnect]: the service trades its
     * deep audio buffer for a band moved heard at once. Stopping never connects: without a controller, none is tuning.
     */
    fun tuning(on: Boolean) {
        val send = { c: MediaController -> c.sendCustomCommand(SessionCommand(PlaybackService.CMD_TUNING, Bundle.EMPTY), Bundle().apply { putBoolean(PlaybackService.ARG_ON, on) }) }
        if (on) with { send(it) } else controller?.let { send(it) }
    }

    /** Presses one of the session's buttons (the notification's seal, shuffle or a plugin's) the way the notification does, with what the button carries; for the test bridge. */
    fun pressSessionButton(action: String) = with { c ->
        val shown = c.mediaButtonPreferences.firstNotNullOfOrNull { b -> b.sessionCommand?.takeIf { it.customAction == action } }
        c.sendCustomCommand(shown ?: SessionCommand(action, Bundle.EMPTY), Bundle.EMPTY)
    }

    /** The notification's extra buttons as the session last published them, e.g. "sealed shuffle_off"; for the test bridge. */
    val sessionButtons: String get() = controller?.mediaButtonPreferences.orEmpty().joinToString(" ") {
        when {
            it.iconResId == R.drawable.seal -> "sealed"
            it.iconResId == R.drawable.seal_outline -> "seal"
            it.icon == androidx.media3.session.CommandButton.ICON_SHUFFLE_ON -> "shuffle_on"
            it.icon == androidx.media3.session.CommandButton.ICON_SHUFFLE_OFF -> "shuffle_off"
            it.sessionCommand?.customAction == PlaybackService.CMD_PLUGIN_BUTTON -> "plugin:" + it.sessionCommand?.customExtras?.getString(PlaybackService.ARG_ACTION)
            else -> it.sessionCommand?.customAction ?: "?"
        }
    }

    /** An alarm can expire while paused, with no player event to refresh the timer. */
    internal fun sleepEnded() {
        if (_state.value.sleep !is Sleep.Off) _state.value = _state.value.copy(sleep = Sleep.Off)
    }

    /** [minutes] 0 and [endOfTrack] false cancels. */
    fun sleep(minutes: Int, endOfTrack: Boolean = false, songs: Int = 0) = with { c ->
        c.sendCustomCommand(SessionCommand(PlaybackService.CMD_SLEEP, Bundle.EMPTY), Bundle().apply {
            putInt(PlaybackService.ARG_MINUTES, minutes); putBoolean(PlaybackService.ARG_END_OF_TRACK, endOfTrack); putInt(PlaybackService.ARG_SONGS, songs)
        }).addListener({ dev.nori.music.logged("sleep timer") { _state.value = _state.value.copy(sleep = nori.session.sleep()) } }, MoreExecutors.directExecutor())
    }
    init {
        scope.launch {
            kotlinx.coroutines.flow.combine(nori.remotes.mirror, nori.remotes.jamPlaying, nori.remotes.jamControls) { m, host, jam -> m?.let { Triple(it, false, null) } ?: host?.let { Triple(it, true, jam) } }
                .collect { dev.nori.music.logged("remote mirror") { mirrored(it?.first, it?.second == true, it?.third) } }
        }
    }

}

/** Every seek bar reading logged (tag noripos), for a check frame by frame: the test bridge's "tracelyrics". */
@Volatile var tracePositions = false

/** A drifted controller is put right at most this often (PlayerConnection.heard). */
private const val REANCHOR_GAP_MS = 2_000L

/**
 * The seek bar's place over a [HeardJni] clock (crates/queue/src/heard.rs over nori_player::heard::Playhead):
 * asked every frame the bar is drawn, so primitives only.
 */
internal object PlayheadJni {
    init { System.loadLibrary("norimusic") }

    /**
     * As [HeardJni.at], with the place the bar shows while the page shows queue index [shown] (-1: nothing).
     * [positionMs] is the player's word; [player] the engine ([EnginePlayer.handle], 0: not asked), whose own
     * place in song [on] the bar goes by when it has one. Negative when the player's word has drifted from
     * the engine's place (nori_player::heard::drifted): the session must say its place again.
     */
    @JvmStatic @CriticalNative external fun position(h: Long, nowMs: Long, playing: Boolean, on: Int, positionMs: Long, shown: Int, player: Long): Long
    @JvmStatic @CriticalNative external fun mirror(positionMs: Long, atUs: Long, rate: Double, durationS: Int, fadeUs: Int): Long
    fun mirrorPosition(m: Mirror): Long =
        mirror(m.positionMs, m.atUs, m.rate, m.duration.toInt(), m.fadeUs.toInt())
    /** The last place shown, run on from then if [playing]: for while the controller cannot be asked. */
    @JvmStatic @CriticalNative external fun runOn(h: Long, nowMs: Long, playing: Boolean): Long
    /** The listener asked for a place (a seek): the next reading is shown as it is, even a moment back in the song. */
    @JvmStatic @CriticalNative external fun jumped(h: Long)
    /** The length the page shows: the heard song's ([heardS] seconds, -1 none), else the player's, else the tags'. */
    @JvmStatic @CriticalNative external fun durationMs(heardS: Long, playerMs: Long, taggedMs: Long): Long
}

/**
 * The core's queue (crates/queue/src/playlist.rs) where it is asked on every player event or edit:
 * primitives in and out, nothing copied.
 */
internal object PlaylistJni {
    init { System.loadLibrary("norimusic") }

    // [session] is the queue session's handle (`Nori.sessionHandle`).

    /** Changes whenever the list or its order does. */
    @JvmStatic @CriticalNative external fun rev(session: Long): Long
    /** Moves whenever a new queue is set, and with it perhaps the page it came from. */
    @JvmStatic @CriticalNative external fun origin(session: Long): Int
    /** Shuffle shown as on (the player's own, or a weighted shuffle's). */
    @JvmStatic @CriticalNative external fun shuffleShown(session: Long): Boolean
    /** The play order while shuffling, written into [out] when it is exactly that long; its length, -1 when not shuffling. */
    @JvmStatic @FastNative external fun order(session: Long, out: IntArray): Int
}
