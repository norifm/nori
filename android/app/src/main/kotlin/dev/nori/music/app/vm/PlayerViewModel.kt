package dev.nori.music.app.vm

import dev.nori.music.data.key
import android.app.Application
import dev.nori.music.ffi.Core
import dev.nori.music.ffi.lyrics.LyricsEnd
import dev.nori.music.ffi.lyrics.LyricsHeard
import dev.nori.music.ffi.lyrics.LyricsNow
import dev.nori.music.ffi.lyrics.LyricsPick
import dev.nori.music.playback.PlayerState
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.mapNotNull
import dev.nori.music.logged

/** Whether [song] shows sealed in the player ([PlayerViewModel.seal]). */
class SongSeal(val song: dev.nori.music.ffi.model.ItemKey, val sealed: Boolean)

/** [s]'s seal: this one's while it is [s]'s, else the record's. */
fun SongSeal?.of(s: dev.nori.music.ffi.model.Song): Boolean = this?.takeIf { it.song == s.key }?.sealed ?: s.starred

class PlayerViewModel(app: Application) : NoriViewModel(app) {
    private val player = nori.player
    val state: StateFlow<PlayerState> = player.state
    /** Where a seek asked to go, while it is still being watched into place; the seek bar holds this. */
    val pendingSeek: StateFlow<Long?> = player.pendingSeek
    /** The last command's ticket the player's state answers ([dev.nori.music.data.Pending]). */
    val answered: StateFlow<Long> = player.answered

    /** A mix is being heard (see [dev.nori.music.playback.PlayerConnection.mixing]): the seek row says so. */
    val mixing: StateFlow<Boolean> = player.mixing
    /** The mixes in and out of the song, which the seek bar marks. */
    val mixMarks: StateFlow<dev.nori.music.playback.MixMarks> = player.mixMarks
    /** AutoMix is on here. A crossfade marks the seek bar too, but has no mix to open from it. */
    val autoMix: StateFlow<Boolean> = nori.settings.effective.map { it.autoMix != dev.nori.music.ffi.settings.AutoMixMode.OFF }
        .distinctUntilChanged().stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), nori.settings.effective.value.autoMix != dev.nori.music.ffi.settings.AutoMixMode.OFF)

    private val _pluginStatus = kotlinx.coroutines.flow.MutableStateFlow<List<String>>(emptyList())
    /** The lines plugins say under the output row, as last asked. */
    val pluginStatus: StateFlow<List<String>> = _pluginStatus

    /** Installed plugins' names by id, which credit a plugin's lyrics. */
    val pluginNames: StateFlow<Map<String, String>> = nori.plugins.names

    /** Asks the plugins for their lines under the output row: when the player opens and when the song changes, never on a timer. */
    fun askPluginStatus() = viewModelScope.launch { _pluginStatus.value = runCatching { nori.plugins.playerStatus() }.getOrDefault(emptyList()) }

    /**
     * The seal of the song on the page as the core has it (`starred_in`, over the queue's record of it, which
     * a restored queue's favourites read corrects), read again when a star moves; while another device plays,
     * as that one shows it.
     */
    val seal: StateFlow<SongSeal?> = kotlinx.coroutines.flow.combine(
        state.map { s -> s.current?.let { Triple(it.key, it.starred, s.playingOn != null) } }.distinctUntilChanged(),
        nori.library.starsVersion,
    ) { now, _ -> now }
        .map { now -> now?.let { (key, record, elsewhere) -> SongSeal(key, if (elsewhere) record else nori.library.songStarred(key, nori.session.queueStarred(key))) } }
        .flowOn(kotlinx.coroutines.Dispatchers.IO)
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** Just the key, so a list can highlight its playing row without observing the whole player. */
    val currentKey: StateFlow<dev.nori.music.ffi.model.ItemKey?> = state.map { it.current?.key }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /**
     * Whether the queue is the one [page] started (nori-queue `playlist_from`): its Play or Shuffle, or a
     * row of its list, and any edit since. Asked when [PlayerState.origin] or
     * [PlayerState.originThere] moves, not on every event.
     */
    fun playsFrom(page: dev.nori.music.ffi.library.PageQueue): Boolean = nori.player.playsFrom(page.origin())

    /** Whether previous restarts the song at [positionMs] (the player's own rule, `queue_previous_restarts`). */
    fun previousRestarts(positionMs: Long, hasPrevious: Boolean): Boolean = nori.session.queuePreviousRestarts(positionMs, hasPrevious)

    /**
     * The cover of [song]'s artist as their page shows it: a TV's player draws it behind
     * itself. Null without an artist, a cover, or an answer.
     */
    fun artistCoverArt(song: dev.nori.music.ffi.model.Song?): kotlinx.coroutines.flow.Flow<String?> {
        val id = song?.artistId ?: return kotlinx.coroutines.flow.flowOf(null)
        return nori.library.artistCover(id, song.source).catch { emit(null) }
    }

    /**
     * The queue's rows as the core orders them (`Core::queue_rows`); a mirrored device's are in play order
     * already. None while the profile is not open.
     */
    fun queueRows(queue: List<dev.nori.music.ffi.model.Song>, shown: Int): dev.nori.music.ffi.QueueRows =
        if (state.value.playingOn != null) dev.nori.music.ffi.mirroredQueueRows(queue, shown)
        else nori.coreNow?.let { c ->
            logged("queue rows") {
                val rows = c.queueRows(queue.size.toUInt(), shown)
                // During an edit the controller can show a different length from the core. The core
                // falls back to display order then, so read the album and duration from those same songs.
                if (rows.reorderable) rows else dev.nori.music.ffi.mirroredQueueRows(queue, shown).copy(reorderable = false)
            }
        } ?: dev.nori.music.ffi.QueueRows(emptyList(), false, emptyList(), -1, null, 0u, 0uL, 0u)

    /**
     * A jam as the player's strip says it: who hosts it ([host] null: this phone) and how many listen, which a
     * guest [waiting] to be let in does not know yet ([known]); [call]: who waits for this phone to decide.
     */
    data class JamStripState(val host: String?, val listening: Int, val watching: Boolean, val waiting: Boolean, val known: Boolean, val call: dev.nori.music.ffi.JamCall?)

    /**
     * The jam this phone hosts or is a guest in, for the "Jam · 2 joined" strips.
     * Count everyone who joined, even those only watching. The host started it.
     */
    val jamStrip: StateFlow<JamStripState?> = nori.remotes.jam
        .map { j ->
            j?.let { v ->
                val host = v.members.firstOrNull { it.role == dev.nori.music.ffi.remote.Role.HOST }
                JamStripState(if (v.hosting) null else host?.name.orEmpty(), v.members.count { it.role != dev.nori.music.ffi.remote.Role.HOST }, !v.hosting && v.listening == dev.nori.music.ffi.Listening.WATCHING, v.waiting, dev.nori.music.ffi.jamListsPeople(v), dev.nori.music.ffi.jamCall(v))
            }
        }
        .distinctUntilChanged().stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** Who asked for each entry of the jam, by queue index: the queue's "added by" chips. */
    val jamAdded: StateFlow<Map<UInt, String>> = nori.remotes.jamAdded

    /** Just the play/pause flag, for the same reason: the marked row's bars move only while it sounds. */
    val advancing: StateFlow<Boolean> = state.map { it.advancing }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), false)

    /** Kept answers and edits belong to one open profile, even when two profiles share song IDs. */
    private data class LyricTiming(val automatic: Boolean, val words: Boolean)

    private inner class ProfileLyrics(core: Core, val timing: LyricTiming) {
        // The last display can outlive a closed profile while nobody collects lyrics.
        val owner = java.lang.ref.WeakReference(core)
        val heard by lazy { LyricsHeard() }
        val updates = LyricsUpdates { logged("lyrics") { heard.now() } }

        fun edit(shown: LyricsNow.Shown, dir: Int) {
            val song = shown.song
            viewModelScope.launch {
                logged("lyrics nudge") {
                    updates.nudge(shown) { pick ->
                        val core = nori.coreNow ?: return@nudge false
                        if (owner.get() !== core || state.value.current?.key != song) return@nudge false
                        val retimed = core.lyricsNudge(song, pick, dir)
                        heard.retimed(song, retimed)
                    }
                }
            }
        }
    }

    private var followedLyrics: ProfileLyrics? = null

    /**
     * Lyrics of whatever is heard (the page's song, [PlayerState.current]); fetched only while a lyrics
     * view is collecting. What each song shows first, whether it is looked up, which answers replace
     * the words, and which songs' words are kept are the core's (`LyricsHeard`): a song come back to
     * starts from its words, and one whose lookup had ended is not looked up again.
     *
     * Every value names the song it is for, and the view shows it only under that song: the last value
     * outlives the collecting, and a panel opened again after the song changed must not be handed the
     * old song's words.
     */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    internal val lyrics: StateFlow<LyricsDisplay> = kotlinx.coroutines.flow.combine(
        nori.opens, nori.settings.effective.map { LyricTiming(it.lyricsAutoSync, it.lyricsSweep) }.distinctUntilChanged(),
    ) { (_, core), timing -> core to timing }.flatMapLatest { (core, timing) ->
        val profile = followedLyrics?.takeIf { it.owner.get() === core && it.timing == timing }
            ?: ProfileLyrics(core, timing).also { followedLyrics = it }
        profile.updates.follow(lyricsFound(profile)).displayed(
            nori.settings.effective.map { it.lyricsSweep && !it.lyricsSyllables }, profile::edit,
        ) { logged("whole words") { dev.nori.music.ffi.lyrics.wholeWords(it) } }
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), LyricsDisplay(LyricsNow.NoSong, { _, _ -> }))

    /** The profile the lyrics view opened in, which hears of its end even if another is in use by then. */
    private var lyricsIn: dev.nori.music.ffi.Client? = null

    /**
     * The lyrics view came in sight ([open]) or left it: the core warms the songs ahead's lyrics only while one
     * is. Main thread: nothing while the profile is not open.
     */
    fun lyricsView(open: Boolean) {
        val client = if (open) nori.clientNow else lyricsIn
        lyricsIn = client.takeIf { open }
        client?.let { c -> logged("lyrics view") { c.lyricsView(open) } }
        if (open) viewModelScope.launch(kotlinx.coroutines.Dispatchers.IO) { runCatching { nori.client.lyricsPrefetch() } }
    }

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    private fun lyricsFound(profile: ProfileLyrics) = state.map { it.current }.distinctUntilChanged { a, b -> a?.key == b?.key }
        .flatMapLatest { song ->
            kotlinx.coroutines.flow.flow {
                val lyricsHeard = profile.heard
                lyricsHeard.hear(song?.key)
                emit(Unit)
                if (song == null) return@flow
                val id = lyricsHeard.fetch() ?: return@flow
                var failed = false
                val end = try {
                    (dev.nori.music.app.testLyrics(song) ?: nori.library.lyricsFor(song))
                        .catch { failed = true }
                        .collect { f ->
                            val pick = LyricsPick(f.lyrics, f.source)
                            if (lyricsHeard.answer(id, pick)) emit(Unit)
                        }
                    if (failed) LyricsEnd.FAILED else LyricsEnd.DONE
                } catch (e: kotlinx.coroutines.CancellationException) {
                    lyricsHeard.ended(id, LyricsEnd.STOPPED)
                    throw e
                }
                if (lyricsHeard.ended(id, end) != null) emit(Unit)
            }.catch { dev.nori.music.NoriLog.w("lyrics", it) }
        }

    /** A plugin's sleeve paired with the song it belongs to, so a replayed value is never shown on another song. */
    data class SongArtwork(val song: dev.nori.music.ffi.model.ItemKey, val artwork: dev.nori.music.ffi.plugins.Artwork)

    /**
     * The sleeve a plugin gives the song playing (the artwork slot), or null for nori's own cover. Asked
     * only while the player collects this, which is while it is open, once per song; a new song starts
     * from null, so the last one's loop steps back at once rather than playing on under the new cover.
     */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    val artwork: StateFlow<SongArtwork?> = state.map { it.current }.distinctUntilChanged { a, b -> a?.key == b?.key }
        .flatMapLatest { song ->
            kotlinx.coroutines.flow.flow<SongArtwork?> {
                // The answer [warmArtwork] already had for it comes at once, without asking again.
                val warmed = warm?.takeIf { it.song == song?.key }
                if (warmed != null) emit(warmed.artwork?.let { SongArtwork(warmed.song, it) })
                else {
                    emit(null)
                    if (song != null) emit(runCatching { nori.plugins.artwork(song) }.getOrNull()?.let { SongArtwork(song.key, it) })
                }
            }
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** The next song's sleeve, asked ahead; only ever one. */
    private class Warmed(val song: dev.nori.music.ffi.model.ItemKey, val artwork: dev.nori.music.ffi.plugins.Artwork?)
    @Volatile private var warm: Warmed? = null

    /**
     * Asks the plugins for [song]'s sleeve before it plays (the next one, while the player is in view) and
     * warms what they answer: a loop's poster into the cover cache and the start of the loop into the
     * loop's cache, so both are there the moment the song comes. Covers, not the song: its source is never asked.
     */
    /** The player is on screen and the app in front, or not: plugins' while-visible timers run only then, and its song is made ready for the lyrics. */
    fun playerShown(shown: Boolean) {
        viewModelScope.launch(kotlinx.coroutines.Dispatchers.IO) {
            logged("plugins: player shown") { nori.plugins.playerShown(shown) }
            logged("player shown") { nori.clientNow?.playerView(shown) }
        }
    }

    fun warmArtwork(song: dev.nori.music.ffi.model.Song, posterSize: Int): kotlinx.coroutines.Job = viewModelScope.launch {
        if (warm?.song == song.key) return@launch
        val art = runCatching { nori.plugins.artwork(song) }.getOrNull()
        warm = Warmed(song.key, art)
        val shown = art ?: return@launch
        logged("warming artwork") {
            val picture = if (shown.looping) shown.poster?.replace("{size}", posterSize.toString()) else shown.url
            picture?.let { dev.nori.music.data.CoverLoader.get(getApplication()).prefetch(it) }
            if (shown.looping) kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { motion.warm(shown.url) }
        }
    }

    /**
     * The player behind a looping sleeve. The object is only made when the screen first hands it a
     * surface, and its ExoPlayer only when it first plays; without a loop neither ever is.
     */
    private val motionLazy = lazy {
        nori.motionPlayer { status ->
            val song = state.value.current ?: return@motionPlayer
            val shown = artwork.value?.takeIf { it.song == song.key }?.artwork ?: return@motionPlayer
            viewModelScope.launch { logged("plugins: artwork failed") { nori.plugins.artworkFailed(shown, song, status) } }
        }
    }
    private val motion by motionLazy

    /** The loop whose first frame is on its surface; the screen fades it in after this. */
    val motionReady: StateFlow<String?> get() = motion.ready

    /** The loop's surface arrived on screen ([shown]) or left it. */
    fun motionView(view: android.view.TextureView, shown: Boolean) {
        if (shown) motion.show(view) else if (motionLazy.isInitialized()) motion.hide(view)
    }

    fun motionPlay(url: String) = motion.play(url)

    /** Where the loop is (ms), -1 before one was made; for the test bridge. */
    val motionAtMs: Long get() = if (motionLazy.isInitialized()) motion.position else -1

    fun motionPause() {
        if (motionLazy.isInitialized()) motion.pause()
    }

    fun motionRelease() {
        if (motionLazy.isInitialized()) motion.release()
    }

    override fun onCleared() {
        motionRelease()
        super.onCleared()
    }

    private val _coversNear = kotlinx.coroutines.flow.MutableStateFlow<List<String>>(emptyList())
    /** The playing song's cover and those a skip either way lands on, for the bar to work their colours out ahead. */
    val coversNear: StateFlow<List<String>> = _coversNear

    init {
        // The artwork either side of what is playing, fetched before it is asked for, so a skip does not
        // show an empty sleeve while the server renders the next cover. Same sizes and requests as the player and the rows, so a warmed cover is a cache hit.
        // How far ahead is the core's (`Client::covers_ahead`, as many as songs are prepared ahead); already-cached ones cost a memory lookup
        // and nothing else.
        // Which positions, in which order, is the core's (`covers_around`, over the queue it keeps, which
        // also names the covers either side whose colours the bar works out ahead); it is asked once, only
        // when the queue, the playing song or a skip's target moves, not on every play/pause or buffering change.
        viewModelScope.launch {
            state
                .distinctUntilChanged { a, b -> a.queue === b.queue && a.index == b.index && a.previousIndex == b.previousIndex && a.nextIndex == b.nextIndex }
                // Asked on an IO thread: the first is asked as the player's first frame is composed, and may open the profile.
                .mapNotNull { s -> logged("covers around") { kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { nori.core.coversAround(s.index, s.previousIndex, s.nextIndex, nori.client.coversAhead()) } } }
                .distinctUntilChanged()
                .collect { around ->
                    _coversNear.value = around.near
                    // The covers a skip lands on (either side of the song playing) into memory, decoded: a
                    // skip lands on a picture that is already there. The ones further out onto the disk
                    // only, as the server sent them: decoded they held a megabyte or two each, ten either
                    // way, and a skip that far is a disk read away.
                    logged("covers ahead") {
                        val loader = dev.nori.music.data.CoverLoader.get(getApplication<Application>())
                        for (want in around.wants) {
                            val url = nori.library.coverUrl(want.id, want.size.toInt()) ?: continue
                            if (want.id in around.near) loader.prefetch(url) else loader.warm(url)
                        }
                    }
                }
        }
    }

    /** Pull, do not push: the UI reads this on its own clock while the seek bar is on screen. */
    val positionMs: Long get() = player.positionMs
    /** The player's own place, unshaped: for the test bridge's traces. */
    val playerPositionMs: Long get() = player.playerPositionMs

    /** The place still moves: the lyrics go on being drawn through a pause's fade. */
    val placeRuns: Boolean get() = player.placeRuns

    /** [positionMs] while the song playing is still [song]; null once the player has left it. */
    fun positionIn(song: dev.nori.music.ffi.model.ItemKey?): Long? = dev.nori.music.data.playheadFor(song, state.value.current?.key) { player.positionMs }

    fun connect() = player.connect()
    fun toggle() = player.toggle()
    /** Skips; the ticket the state answers it by ([answered]). */
    fun next(): Long { player.next(); return player.ticket() }
    fun previous() = player.previous()
    fun previousItem(): Long { player.previousItem(); return player.ticket() }
    fun seekTo(ms: Long) = player.seekTo(ms)
    /** A remote's Left or Right on the seek bar, from [from] (the place a press before it asked for): where it went (the core's `remote_seek`). */
    fun remoteSeek(forward: Boolean, from: Long = positionMs): Long =
        dev.nori.music.ffi.remoteSeek(from, forward, state.value.durationMs).also(::seekTo)
    fun skipTo(index: Int) = player.skipTo(index)
    fun remove(index: Int): Long { player.remove(index); return player.ticket() }
    fun restore(song: dev.nori.music.ffi.model.Song, index: Int) = player.restore(song, index)
    fun clearUpcoming() = player.clearUpcoming()
    fun putBackCleared() = player.putBackCleared()
    fun restoreQueue(id: Long) = player.restoreQueue(id)
    fun dismissQueue(id: Long, back: Boolean) = player.dismissQueue(id, back)
    fun move(from: Int, to: Int): Long { player.move(from, to); return player.ticket() }
    fun toggleShuffle() = player.setShuffle(!state.value.shuffle)
    fun cycleRepeat() = player.cycleRepeat()
    fun queueMode(name: String, value: String) = player.queueMode(name, value)
    fun sleep(minutes: Int, endOfTrack: Boolean = false, songs: Int = 0) = player.sleep(minutes, endOfTrack, songs)
}
