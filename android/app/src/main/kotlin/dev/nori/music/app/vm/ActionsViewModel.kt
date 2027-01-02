package dev.nori.music.app.vm

import dev.nori.music.ffi.Client
import dev.nori.music.ffi.LibraryWait
import dev.nori.music.ffi.Picked
import android.app.Application
import dev.nori.music.ffi.model.Starrable
import dev.nori.music.downloads.DownloadState
import dev.nori.music.downloads.DownloadSubmission
import dev.nori.music.downloads.DownloadMark
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.transfers.DownloadQueueCounts
import dev.nori.music.ffi.transfers.DownloadSections
import dev.nori.music.ffi.transfers.KeptCheck
import dev.nori.music.net.said
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.mapLatest
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.stateIn
import dev.nori.music.ffi.model.Album
import dev.nori.music.ffi.model.OriginKind
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.Playlist
import dev.nori.music.ffi.PlaylistChange
import dev.nori.music.ffi.PlaylistChanged
import dev.nori.music.ffi.library.PlaylistChoice
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.Song
import dev.nori.music.data.key
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import dev.nori.music.ffi.settings.SwipeAction
import kotlinx.coroutines.flow.last
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import dev.nori.music.ffi.queue.ShufflePlan
import dev.nori.music.ffi.queue.TapPlan
import dev.nori.music.ffi.queue.shufflePlan
import dev.nori.music.ffi.sync.SyncEvent
import dev.nori.music.app.ui.say
import dev.nori.music.settings.server

/** Removing a song from its original playlist position, even on a sorted page. */
typealias RemoveFromPlaylist = () -> Unit

/** A list of songs as it was asked ([asked]) and as the core sealed it ([songs]) at star version [stars]. */
class Sealed(val asked: List<Song>, val songs: List<Song>, val stars: Int) {
    /** Every seal was as its record says. */
    val alike get() = songs === asked

    /** How many songs [newer] starts with that this was asked for. */
    fun shared(newer: List<Song>): Int {
        var same = 0
        while (same < asked.size && same < newer.size && asked[same] === newer[same]) same++
        return same
    }

    /** [newer] with the seals answered here: what a list that changed shows until its own are answered. */
    fun over(newer: List<Song>): List<Song> {
        if (newer === asked) return songs
        val same = shared(newer)
        // Rows added at the end only: they show their records.
        if (same == asked.size && alike) return newer
        val seals = if (same == asked.size) emptyMap() else songs.associate { it.key to it.starred }
        return newer.mapIndexed { i, s -> if (i < same) songs[i] else seals[s.key]?.takeIf { it != s.starred }?.let { s.copy(starred = it) } ?: s }
    }
}

/** Everything that can be done to a song, album or playlist from any screen. One instance per activity. */
class ActionsViewModel(app: Application) : NoriViewModel(app) {
    /**
     * What the library waits for: the device with its files, or a jam's host to let this guest in. It appears
     * as soon as that is there, without polling.
     */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    val libraryWaits: StateFlow<LibraryWait?> = nori.opens.flatMapLatest { (_, core) ->
        if (core.kind() != dev.nori.music.ffi.settings.ServerKind.Local && !nori.remotes.isGuest()) return@flatMapLatest flowOf(core.libraryWaits())
        var waited = false
        nori.remotes.changes.map {
            val waits = core.libraryWaits()
            // The page can still be subscribed during a short disconnect.
            if (waited && waits == null) nori.library.readable()
            waited = waits != null
            waits
        }
    }.flowOn(Dispatchers.IO).stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    private val _messages = Channel<String>(Channel.CONFLATED)
    /** One-line confirmations and failures, for a snackbar or whatever the UI uses. */
    val messages = _messages.receiveAsFlow()
    fun tell(words: String) { _messages.trySend(words) }

    /** A sync notice whose button, [action], takes the side of synced profile [id] that sync set aside. */
    class SyncOffer(val words: String, val action: String, val id: String)
    private val _syncOffers = Channel<SyncOffer>(Channel.CONFLATED)
    val syncOffers = _syncOffers.receiveAsFlow()
    fun useOther(id: String) = nori.sync.post { it.useOther(id) }
    /**
     * [songs] with each seal as the core has it ([dev.nori.music.data.Library.seals]), one call for the whole
     * list off the UI thread, asked again whenever a star moves. A list shows this, not the records it was
     * read with; [songs] itself where they agree. [before]: the list's last answer. While no star moved since,
     * the songs it answered for at the start of [songs] are not asked again, so a list read in pages asks for
     * each page once.
     */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    fun sealed(songs: List<Song>, before: Sealed?): Flow<Sealed> = if (songs.isEmpty()) kotlinx.coroutines.flow.flowOf(Sealed(songs, songs, -1)) else nori.library.starsVersion.mapLatest { stars ->
        val known = if (before?.stars == stars) before.shared(songs) else 0
        val rest = songs.subList(known, songs.size)
        val seals = if (rest.isEmpty()) emptyList() else nori.library.seals(Starrable.SONG, rest.map { dev.nori.music.ffi.library.SealAsk(it.key, it.starred) })
        val alike = (known == 0 || before?.alike == true) && rest.indices.all { rest[it].starred == seals[it] }
        Sealed(songs, if (alike) songs else songs.mapIndexed { i, s ->
            if (i < known) before!!.songs[i]
            else seals[i - known].let { if (s.starred == it) s else s.copy(starred = it) }
        }, stars)
    }.flowOn(Dispatchers.IO)

    /** Whether item [key] of [kind], its record saying [record], shows sealed as the core has it; asked again whenever a star moves. */
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    fun sealed(kind: Starrable, key: ItemKey, record: Boolean): Flow<Boolean> =
        nori.library.starsVersion.mapLatest { nori.library.seals(kind, listOf(dev.nori.music.ffi.library.SealAsk(key, record))).first() }.flowOn(Dispatchers.IO)
    val downloads: StateFlow<DownloadState> = nori.downloads.state

    // A process started in the background could not restart the download service; with a screen up it can.
    init { nori.downloads.resume() }

    // Asked once the app is on screen: an update that changed the analysis offers the downloads a new one.
    init { nori.downloads.offerAtStart() }

    /**
     * Check kept playlists and opted-in library downloads when the app returns to the screen.
     * The core limits these checks to once per half hour.
     */
    fun shown() {
        viewModelScope.launch { runCatching { nori.library.syncKept(KeptCheck.SHOWN) } }
        // Imported playlists not synced for a day follow their links, only while the app is on screen.
        viewModelScope.launch { logged("imports sync") { nori.library.syncImportsDue() } }
    }

    // What happened among this device's paired devices ("New device paired: MacBook").
    init {
        viewModelScope.launch {
            nori.sync.events.collect { e ->
                val action = say.syncUseOther(e)
                val id = (e as? SyncEvent.Conflict)?.id ?: (e as? SyncEvent.RemovedWhileChanged)?.id
                when {
                    action != null && id != null -> _syncOffers.trySend(SyncOffer(say.syncEvent(e), action, id))
                    told(e) -> _messages.trySend(say.syncEvent(e))
                }
            }
        }
    }

    // What plugins show while they run, said as the app's own messages are.
    // Only hands the line on: nothing here throws.
    init { viewModelScope.launch { nori.plugins.notices.collect { _messages.trySend(it.line) } } }

    // Plugins off at this start (safe mode), said once a process.
    init { viewModelScope.launch { logged("plugins: safe start") { nori.plugins.takeSafeStart() }?.let { (safe, names) -> _messages.trySend(say.pluginsSafe(safe, names)) } } }

    private val _crash = MutableStateFlow<String?>(null)
    /** The crash that ended the app's process before this one, offered once for a report ([dev.nori.music.Report.lastCrash]). */
    val crash: StateFlow<String?> = _crash.asStateFlow()
    init {
        val app = getApplication<Application>()
        viewModelScope.launch { _crash.value = withContext(Dispatchers.IO) { logged("crash offer") { dev.nori.music.Report.lastCrash(app) } } }
    }

    /**
     * The offered crash answered; when [report], the address of a new issue reporting it, its form filled
     * in. It is offered no more once the address is made: that ends the offer's own effect.
     */
    suspend fun crashAnswered(report: Boolean): String? {
        val crash = _crash.value?.takeIf { report }
        val version = "${dev.nori.music.app.BuildConfig.VERSION_NAME} (${dev.nori.music.app.BuildConfig.BUILD_TYPE})"
        val platform = "Android ${android.os.Build.VERSION.RELEASE} (SDK ${android.os.Build.VERSION.SDK_INT}), ${android.os.Build.MANUFACTURER} ${android.os.Build.MODEL}"
        val source = crash?.let { withContext(Dispatchers.IO) { runCatching { nori.core.sourceReport() }.getOrDefault("") } }
        val link = crash?.let { withContext(Dispatchers.IO) { dev.nori.music.ffi.crashIssueLink(version, platform, source.orEmpty(), it) } }
        // The whole report on the clipboard too: a browser or app that opens the issue without its form
        // keeps only the title (#264), and the link carries only what fits.
        if (crash != null) runCatching {
            val whole = "nori $version\n$platform\n\n## Source\n${source.orEmpty().trim()}\n\n## Crash\n$crash"
            getApplication<Application>().getSystemService(android.content.ClipboardManager::class.java)
                ?.setPrimaryClip(android.content.ClipData.newPlainText("nori crash report", whole))
        }
        _crash.value = null
        return link
    }

    /** The actions plugins add to each kind of item's menu, read before any menu opens. */
    val pluginMenus = nori.plugins.menus

    /** Runs a plugin's menu action on [items], calling [onDone] when finished. */
    fun runPluginMenu(entry: dev.nori.music.ffi.plugins.MenuEntry, items: dev.nori.music.ffi.plugins.Items, onDone: (() -> Unit)? = null) {
        viewModelScope.launch {
            try {
                nori.plugins.runMenu(entry, items)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("plugin menu ${entry.plugin}", e)
                tell(say.menuFailure(e))
            } finally {
                onDone?.invoke()
            }
        }
    }

    /** Item [id]'s rating as shown (this session's change over its record's [listed] value). */
    fun itemRating(id: String, listed: UByte): Int = (nori.coreNow?.itemRating(id, listed) ?: listed).toInt()

    val mixPlayer get() = nori.player.state
    val mixing get() = nori.player.mixing
    val mixMarks get() = nori.player.mixMarks
    val pendingSeek get() = nori.player.pendingSeek

    data class SongMix(val screen: dev.nori.music.ffi.queue.MixScreen, val index: Int)

    suspend fun mixView(selected: Song?): SongMix? = withContext(Dispatchers.IO) {
        val state = mixPlayer.value
        if (state.playingOn != null || state.jamGuest || state.onAir != null || state.index < 0) return@withContext null
        val clock = dev.nori.music.playback.PlaybackService.rustPlayer?.mixClock()
        val current = state.current ?: return@withContext null
        if (selected != null && clock == null && current.key != selected.key) return@withContext null
        val screen = nori.session.mixScreen(state.index.toUInt(), selected?.key, mixMarks.value.out < 1f, clock?.first?.toUInt())
        screen?.takeIf { it.song.id == current.id && it.song.source == current.source }?.let { SongMix(it, state.index) }
    }

    suspend fun mixMeasured(seq: ULong) = withContext(Dispatchers.IO) { nori.session.mixMeasured(seq) }

    /** Seeks to [fraction] of the mix graph, also when the sheet closes at once. The queue index it went to, null when it no longer can. */
    fun seekMix(view: dev.nori.music.ffi.queue.MixView, fraction: Float): kotlinx.coroutines.Deferred<Int?> = viewModelScope.async {
        val state = mixPlayer.value
        if (state.playingOn != null || state.jamGuest || state.onAir != null || !state.offersSeek) return@async null
        // The core goes by the entries' numbers, so the song may change meanwhile.
        val target = withContext(Dispatchers.IO) { nori.session.mixSeek(view.fromSeq, view.toSeq, fraction) } ?: return@async null
        val now = mixPlayer.value
        val can = now.origin == state.origin && now.queue === state.queue &&
            now.playingOn == null && !now.jamGuest && now.onAir == null && now.offersSeek
        target.index.toInt().takeIf { can }?.also { nori.player.seekMix(it, target.ms) }
    }

    fun mixPosition(view: dev.nori.music.ffi.queue.MixView, reduced: Boolean) = kotlinx.coroutines.flow.flow {
        while (true) {
            val clock = dev.nori.music.playback.PlaybackService.rustPlayer?.mixClock() ?: break
            if (clock.first != view.fromIndex.toInt()) break
            emit((clock.second - view.startMs).coerceIn(0L, view.durationMs.toLong()).toInt())
            kotlinx.coroutines.delay(if (reduced) 200L else 33L)
        }
    }.flowOn(Dispatchers.Default)

    suspend fun recordingInfo(song: Song) = withContext(Dispatchers.IO) {
        val client = nori.clientNow
        runCatching { client?.recordingInfo(song.key) }.getOrNull().takeIf { client === nori.clientNow }
    }

    /** The lines plugins add to [song]'s info; none when they could not be asked. */
    suspend fun pluginSongInfo(song: Song): List<dev.nori.music.ffi.plugins.InfoGroup> = runCatching {
        val current = song.copy(userRating = nori.core.itemRating(song.id, song.userRating))
        nori.plugins.songInfo(current)
    }.getOrDefault(emptyList())

    /** The same song can occur twice. Only restart the local entry that opened this menu. */
    fun originalAction(id: ItemKey) = flow<(() -> Unit)?> {
        val client = nori.clientNow ?: return@flow
        val opened = nori.player.state.value
        fun stillHere(): Boolean {
            val now = nori.player.state.value
            return nori.clientNow === client && now.playingOn == null && !now.jamGuest &&
                now.origin == opened.origin && now.index == opened.index && now.current?.key == id
        }
        if (!stillHere() || !client.originalAvailable(id)) return@flow
        emit {
            starts {
                if (!stillHere()) return@starts
                val index = withContext(Dispatchers.IO) { client.playOriginal(id) }?.toInt()
                if (index == opened.index && stillHere()) nori.player.skipTo(index)
            }
        }
        nori.player.state.first { !stillHere() }
        emit(null)
    }.flowOn(Dispatchers.IO)

    /** [song] with the actual file quality of what is playing or downloaded, probing an unprobed download off the UI thread. */
    suspend fun songShown(song: Song): Song = withContext(Dispatchers.IO) {
        runCatching {
            val playing = dev.nori.music.playback.PlaybackService.rustPlayer?.fileQuality(song.key)
            if (playing != null) {
                return@runCatching nori.core.songShown(song, playing)
            }
            if (nori.core.downloadNeedsProbe(song.key)) {
                nori.downloads.probe(song.key)
            }
            nori.core.songShown(song, null)
        }.getOrDefault(song)
    }

    // Plugins updated from their repos as the app came to the front, or updates waiting for the user, said
    // quietly. Only words what it is handed: nothing here throws.
    init {
        viewModelScope.launch { nori.plugins.updated.collect { done -> done.forEach { (name, u) -> _messages.trySend(say.pluginUpdated(name, u.to)) } } }
        viewModelScope.launch { nori.plugins.waiting.collect { names -> _messages.trySend(say.pluginsWaiting(names)) } }
    }

    internal fun attempt(done: String? = null, block: suspend () -> Unit) = viewModelScope.launch {
        reporting {
            block()
            done?.let(::tell)
        }
    }

    private inline fun <T> reporting(block: () -> T): T? = try {
        block()
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        dev.nori.music.NoriLog.w("action", e)
        tell(e.said ?: say.saidFailed)
        null
    }

    // ---- selection mode: long-press a song anywhere, then act on the whole selection ----

    private val picked = Selection { song: Song -> song.key }
    val selection: StateFlow<List<Song>> = picked.items
    /** A jam guest has nothing to do with a selection: a long press selects nothing. */
    fun toggleSelected(song: Song) { if (!nori.rules.asks) picked.toggle(song) }

    /** A jam guest's profile (the core's `ProfileRules`): what it plays or queues goes to the jam, by its role. */
    private val guest: Boolean get() = nori.rules.asks

    /** What a jam guest's pick did (the core's `Remote::jam_play`, `jam_add`): asked of the host, or sent to its queue ([sent]). */
    private fun picked(p: Picked, sent: String?) {
        when (p) {
            is Picked.Asked -> _messages.trySend(say.jamAsked(p.title))
            Picked.Sent -> sent?.let { _messages.trySend(it) }
            Picked.Nowhere -> {}
        }
    }

    /** A Play whose songs are still being read; what is played next takes its place. */
    private var starting: kotlinx.coroutines.Job? = null

    // Also what is played from elsewhere: a station, the queue offered, a row of the queue, a widget.
    init { viewModelScope.launch { nori.player.picks.drop(1).collect { startedNow() } } }

    /** [attempt] of a Play that reads its songs first: another one, or a song tapped meanwhile, is what the user wants now. */
    private fun starts(block: suspend () -> Unit) {
        starting?.cancel()
        starting = attempt(block = block)
    }

    /** Something plays now: a Play still reading its songs is not to replace it. */
    private fun startedNow() {
        val reading = starting
        starting = null
        reading?.cancel()
    }

    /** Plays [songs] from [index], or shuffled; a jam guest's goes to the jam (`Remote::jam_play`). */
    private fun start(songs: List<Song>, index: Int = 0, shuffle: Boolean = false, from: PageOrigin? = null) {
        if (songs.isEmpty()) { _messages.trySend(say.nothingToPlay); return }
        startedNow()
        if (guest) nori.remotes.ask({ it.jamPlay(songs, index.toUInt(), shuffle) }) { picked(it, null) }
        else nori.player.play(songs, index, shuffle = shuffle, from = from)
    }
    fun clearSelection() = picked.clear()
    /** Back while songs are selected lets go of them and goes no further (see [Selection.back]). */
    fun backFromSelection(): Boolean = picked.back()
    /** The page on screen is now [key] (a back stack entry): a selection does not outlive its page. */
    fun onPage(key: String) = picked.onPage(key)

    /**
     * What a plain tap on row [index] of [songs] does: the core's answer from the settings (`tap_plan`).
     * [from] is the page whose list [songs] is: playing the list from the row is that page's queue, and
     * its Play reads Pause; one song on its own is no page's. A tap on the song [playing] now does not
     * start it again: the list becomes the queue around it and it goes on. True when the player should
     * open on it.
     */
    fun tap(songs: List<Song>, index: Int, from: PageOrigin?, playing: Song?): Boolean {
        if (guest) return false.also { start(songs, index) }
        val kept = playing?.takeUnless { nori.player.ended }
        val plan = nori.session.tapPlan(picked.items.value.isNotEmpty())
        val plays = plan == TapPlan.PLAY_LIST || plan == TapPlan.PLAY_ONE
        if (plays) startedNow()
        when (plan) {
            TapPlan.SELECT -> toggleSelected(songs[index])
            TapPlan.PLAY_LIST -> if (kept == null) nori.player.play(songs, index, from = from)
            else {
                // keepPlaying checks the live media key. Only the playing slot keeps its original id.
                val queue = if (kept === songs[index]) songs else songs.toMutableList().apply { set(index, kept) }
                nori.player.keepPlaying(queue, index, from)
            }
            TapPlan.PLAY_ONE -> if (kept == null) nori.player.play(listOf(songs[index]))
            TapPlan.QUEUE -> enqueue(listOf(songs[index]))
            TapPlan.PLAY_NEXT -> playNext(listOf(songs[index]))
        }
        return plays && kept != null
    }

    /** What swiping a song row right and left does, as set in Settings. */
    val swipes: Pair<SwipeAction, SwipeAction> get() = nori.settings.effective.value.let { it.swipeRight to it.swipeLeft }

    // By id: the core has the artist's albums from reading the page, so they need not be handed back.
    /** Artist [artist]'s songs, from the source it comes from. */
    fun playArtist(artist: Artist, shuffle: Boolean = false) = starts {
        start(nori.library.artistSongs(artist.id, artist.source), shuffle = shuffle, from = PageOrigin(OriginKind.ARTIST, artist.id, artist.source))
    }
    fun queueArtist(artist: Artist) = attempt { enqueue(nori.library.artistSongs(artist.id, artist.source)) }
    fun downloadArtist(artist: Artist) = attempt { download(nori.library.artistSongs(artist.id, artist.source)) }

    /** A manual append cannot follow a partial page. Keep the playlist and order from the tap. */
    fun queuePlaylist(shown: PlaylistShown) {
        val owner = nori.clientNow ?: return
        if (!shown.detail.filling) return add(shown.songs, next = false, say.addedToQueue, owner)
        attempt {
            val songs = nori.library.playlistSongs(shown.detail.playlist, owner)
            val ordered = if (shown.own) songs else withContext(Dispatchers.Default) {
                dev.nori.music.ffi.library.playlistSongsOrdered(songs, shown.order).places.map { songs[it.toInt()] }
            }
            add(ordered, next = false, say.addedToQueue, owner)
        }
    }

    /** An album, playlist, artist, mix or folder [CardMenu] opened on, played, shuffled, queued or downloaded whole. */
    fun play(c: CardItem) = starts { start(songsOf(c), from = originOf(c)) }
    fun shuffle(c: CardItem) = starts {
        val songs = songsOf(c)
        if (songs.isEmpty()) _messages.send(say.nothingToPlay) else shuffle(songs, from = originOf(c))
    }
    fun queue(c: CardItem, next: Boolean) = attempt { songsOf(c).let { if (next) playNext(it) else enqueue(it) } }
    fun download(c: CardItem) = attempt {
        val songs = songsOf(c)
        if (songs.isEmpty()) _messages.send(say.nothingToPlay) else download(songs)
    }
    private suspend fun songsOf(c: CardItem): List<Song> = when (c) {
        is CardItem.OfAlbum -> nori.library.albumSongs(c.album.id, c.album.source)
        is CardItem.OfPlaylist -> nori.library.playlistSongs(c.playlist)
        is CardItem.OfArtist -> nori.library.artistSongs(c.artist.id, c.artist.source)
        is CardItem.OfMix -> MixStore.songs(nori, c.mix.id)
        is CardItem.OfFolder -> nori.library.folder(c.folder.id, c.folder.source).last().songs
    }
    private fun originOf(c: CardItem) = when (c) {
        is CardItem.OfAlbum -> PageOrigin(OriginKind.ALBUM, c.album.id, c.album.source)
        is CardItem.OfPlaylist -> PageOrigin(OriginKind.PLAYLIST, c.playlist.id, c.playlist.source)
        is CardItem.OfArtist -> PageOrigin(OriginKind.ARTIST, c.artist.id, c.artist.source)
        is CardItem.OfMix -> PageOrigin(OriginKind.MIX, c.mix.id)
        is CardItem.OfFolder -> PageOrigin(OriginKind.FOLDER, c.folder.id, c.folder.source)
    }

    /** [songs] from [index]; [from] the page they are the list of, if they are one page's (see [tap]). */
    fun play(songs: List<Song>, index: Int = 0, from: PageOrigin? = null) {
        start(songs, index, from = from)
    }

    /** Spreads artists and albums apart (in the core) unless the user prefers a plain random order. */
    fun shuffle(songs: List<Song>, from: PageOrigin? = null) {
        if (guest) return start(songs, shuffle = true)
        // Every song crosses to the core and back an order: off the screen's thread.
        starts {
            val plan = withContext(Dispatchers.Default) { shufflePlan(songs) }
            startedNow()
            when (plan) {
                ShufflePlan.Empty -> {}
                ShufflePlan.PlayerShuffle -> nori.player.play(songs, shuffle = true, from = from)
                is ShufflePlan.Order -> nori.player.playShuffledOrder(songs, plan.order, from)
            }
        }
    }

    suspend fun excludedFromMixes(song: Song): Boolean = song.key in nori.library.excludedFromMixes()

    fun excludeFromMixes(song: Song, on: Boolean) = attempt(if (on) say.excludedFromMixes else say.backInMixes) { nori.library.excludeFromMixes(song.key, on) }

    /** The lists in the picked file [uri] (`m3u::playlist_file_read`), handed to [read]; said when it holds none. */
    fun readImportFile(uri: android.net.Uri, read: (List<dev.nori.music.ffi.library.ImportList>) -> Unit) = attempt {
        val lists = withContext(Dispatchers.IO) {
            val bytes = getApplication<Application>().contentResolver.openInputStream(uri)?.use { readAtMost(it, PICKED_MOST) } ?: ByteArray(0)
            dev.nori.music.ffi.library.playlistFileRead(uri.lastPathSegment, bytes)
        }
        if (lists.isEmpty()) _messages.send(say.importFileEmpty) else read(lists)
    }
    fun exportPlaylist(uri: android.net.Uri, playlist: Playlist, songs: List<Song>) = attempt {
        withContext(Dispatchers.IO) {
            val text = checkNotNull(dev.nori.music.ffi.library.playlistM3u(playlist, songs))
            checkNotNull(getApplication<Application>().contentResolver.openOutputStream(uri, "wt")).bufferedWriter().use { it.write(text) }
        }
    }

    /** A reviewed import of [list], made the playlist [name] of what [picks] chose, following [link] if it came from one. */
    suspend fun saveImported(name: String, link: String?, list: dev.nori.music.ffi.library.ImportList, picks: List<dev.nori.music.ffi.library.ImportPick>): Boolean =
        importEnds(say.playlistCreated(name)) { nori.library.createImported(name, link, list, picks) }

    /** [block], after which the import under review is over; failed, it stays with every song chosen. Whether it was done. */
    private suspend fun importEnds(done: String?, block: suspend () -> Unit): Boolean {
        val sent = nori.imports.sends() ?: return false
        var ended = false
        try {
            attempt(done) { block(); ended = true }.join()
        } finally {
            nori.imports.sent(sent, ended)
        }
        return ended
    }
    /**
     * Imported [playlist] synced from its link: what changed is said, and the songs it could not find are
     * handed to [missed] to choose songs for.
     */
    fun syncImported(playlist: Playlist, missed: (dev.nori.music.data.ImportSource.Missed) -> Unit) = attempt {
        _messages.send(say.syncing)
        when (val done = nori.library.syncImported(playlist)) {
            is dev.nori.music.ffi.ImportUpdated.Done -> {
                _messages.send(say.synced(done.added.toInt(), done.removed.toInt()))
                if (done.ask.isNotEmpty()) missed(dev.nori.music.data.ImportSource.Missed(playlist, done.ask))
            }
            dev.nori.music.ffi.ImportUpdated.Unreadable -> _messages.send(say.syncUnreadable)
            // Syncing by itself already: its page reads again once that ends.
            dev.nori.music.ffi.ImportUpdated.Busy -> {}
        }
    }
    /** The songs a sync of [playlist] could not find ([asked]) answered with [picks]: those chosen are added to it. */
    suspend fun answerImported(playlist: Playlist, asked: List<dev.nori.music.ffi.library.ImportAsk>, picks: List<dev.nori.music.ffi.library.ImportPick>): Boolean =
        importEnds(say.addedToPlaylist(playlist.name).takeIf { picks.any { it is dev.nori.music.ffi.library.ImportPick.Found } }) { nori.library.answerImported(playlist, asked, picks) }
    /** [songs] added by hand. */
    fun playNext(songs: List<Song>) = add(songs, next = true, say.playingNext)
    fun enqueue(songs: List<Song>) = add(songs, next = false, say.addedToQueue)
    /** A jam guest's goes to the jam (`Remote::jam_add`). */
    private fun add(songs: List<Song>, next: Boolean, done: String, owner: Client? = null) {
        if (owner != null && nori.clientNow !== owner) return
        if (songs.isEmpty()) { _messages.trySend(say.nothingToPlay); return }
        if (guest) return nori.remotes.ask({
            if (owner == null || nori.clientNow === owner) it.jamAdd(songs, next) else Picked.Nowhere
        }) { picked(it, done) }
        if (next) nori.player.playNext(songs) else nori.player.enqueue(songs, owner)
        _messages.trySend(done)
    }

    // Each shuffle marks its queue, so its refills go on the same way whatever the autoplay setting says.
    fun shuffleAll() = starts { start(nori.library.shuffleAll(), from = PageOrigin(OriginKind.SHUFFLE_SONGS, "")) }
    /** The songs list's own, of the songs its filter keeps. */
    fun shuffleListed(starredOnly: Boolean, filter: dev.nori.music.ffi.library.LibraryFilter) = starts { nori.library.shuffleListed(starredOnly, filter).let { start(it.songs, from = it.from) } }
    /** Random albums, each whole and in its own order. */
    fun shuffleAlbums() = starts { start(nori.library.shuffleAlbums(), from = PageOrigin(OriginKind.SHUFFLE_ALBUMS, "")) }

    /** An endless-ish mix seeded from one song. */
    /** A radio from the song playing goes on with it: only the songs after it change. */
    fun startRadio(song: Song) = starts { nori.library.radio(song).let { if (guest) start(it) else nori.player.keepPlaying(it, 0) } }

    /** An artist's instant mix, played from its start; an artist with none says so. */
    fun startArtistRadio(artist: Artist) = starts { start(nori.library.artistRadio(artist)) }

    /** Starring a provider song asks octo-fiesta to fetch it without streaming it to the phone. */
    fun addToLibrary(key: ItemKey) = attempt(say.serverDownloading) {
        nori.library.star(Starrable.SONG, key.id, true, key.source)
    }

    fun star(song: Song, on: Boolean) = attempt {
        nori.remotes.starWherePlaying(on) { song.key }
    }
    fun starAlbum(album: Album, on: Boolean) = attempt { nori.library.star(Starrable.ALBUM, album.id, on, album.source) }
    fun starArtist(artist: Artist, on: Boolean) = attempt { nori.library.star(Starrable.ARTIST, artist.id, on, artist.source) }
    /**
     * Seals [playlist] or lets it go: saved to the account's library where its source keeps others', else sealed on
     * this phone (the core's `favorites.rs`). nori's own is kept in the profile open.
     */
    fun sealPlaylist(playlist: dev.nori.music.ffi.model.Playlist, on: Boolean) = attempt { nori.library.star(Starrable.PLAYLIST, playlist.id, on, playlist.source) }

    private val _shares = Channel<String>(Channel.BUFFERED)
    /** Links ready to hand to the system share sheet. */
    val shares = _shares.receiveAsFlow()

    data class ShareRequest(val item: ShareItem, val inNori: Boolean)

    private val _sharing = MutableStateFlow<ShareRequest?>(null)
    /** What the share sheet is open on. */
    val sharing = _sharing.asStateFlow()
    private val _shareMaking = MutableStateFlow(false)
    /** The server is making the share sheet's link. */
    val shareMaking: StateFlow<Boolean> = _shareMaking.asStateFlow()

    fun askShare(item: ShareItem) {
        viewModelScope.launch { _sharing.value = ShareRequest(item, nori.library.shareInNori()) }
    }
    fun closeShare() { _sharing.value = null }

    /** A link to [item] made as the sheet set it, handed to the system share sheet; the sheet closes once it is. */
    fun share(item: ShareItem, lasts: dev.nori.music.ffi.ShareLasts, downloads: Boolean, inNori: Boolean) = attempt {
        _shareMaking.value = true
        try {
            _shares.send(nori.library.share(item.kind, item.key, item.title, lasts, downloads, inNori))
            if (_sharing.value?.item == item) _sharing.value = null
        } finally {
            _shareMaking.value = false
        }
    }

    data class LibraryDownloads(val profile: String, val mode: dev.nori.music.ffi.settings.LibraryDownload, val automatic: Boolean)

    val libraryDownloads = readOnDownloadChange(
        combine(nori.opens, nori.reportedRules, nori.library.indexVersion, nori.downloads.libraryChanges) { _, _, _, _ -> },
    ) {
        val profile = nori.settings.value.activeServerId
        val owner = nori.core
        LibraryDownloads(profile, owner.libraryDownloadMode(), owner.autoDownloadLibrary())
    }

    fun stopAutomaticDownloads(profile: String) {
        if (nori.settings.value.activeServerId != profile) return
        val owner = nori.coreNow ?: return
        attempt { nori.downloads.stopAutomatic(owner) }
    }

    data class LibraryReview(val detail: String?, val empty: Boolean = false, val start: ((Boolean) -> Unit)? = null)

    /** Read once while the sheet is open. Only confirmation submits the batch the user reviewed. */
    suspend fun reviewLibraryDownloads(profile: String): LibraryReview {
        val unavailable = LibraryReview(say.saidFailed)
        if (nori.settings.value.activeServerId != profile) return unavailable
        val owner = nori.clientNow ?: return unavailable
        return try {
            val (batch, empty, ask) = withContext(Dispatchers.IO) {
                val prepared = owner.prepareAccountDownloads()
                Triple(prepared, prepared.isEmpty(), prepared.ask(nori.downloads.freeBytes()?.toULong()))
            }
            if (nori.clientNow !== owner) return unavailable
            val mobile = !empty && withContext(Dispatchers.IO) { nori.http.onMobileData }
            val detail = when {
                empty -> say.noNewDownloads
                ask != null -> say.downloadAskTitle(ask.songs.toInt()) + " " + say.downloadAskText(ask, mobile)
                mobile -> say.downloadAskText(null, true)
                else -> null
            }
            LibraryReview(detail, empty) { automatic ->
                attempt {
                    if (nori.clientNow !== owner || nori.settings.value.activeServerId != profile || _downloadQuestion.value != null) return@attempt
                    val start: suspend () -> Unit = {
                        if (nori.clientNow === owner) {
                            val result = nori.downloads.downloadLibrary(owner, batch, automatic)
                            if (empty && result.failure == null) tell(say.noNewDownloads) else tellDownloadSubmission(result)
                        }
                    }
                    // If the connection changed while the sheet was open, ask before using mobile data.
                    val askMobile = !empty && !mobile && withContext(Dispatchers.IO) { nori.http.onMobileData }
                    if (nori.clientNow !== owner || _downloadQuestion.value != null) return@attempt
                    if (askMobile) _downloadQuestion.value = DownloadQuestion(ask, true, start) else start()
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("reading library downloads", e)
            LibraryReview(e.said ?: say.saidFailed)
        }
    }

    private val _downloadQuestion = MutableStateFlow<DownloadQuestion?>(null)
    /** Songs waiting for a yes before they download: many, big, or over mobile data. */
    val downloadQuestion: StateFlow<DownloadQuestion?> = _downloadQuestion.asStateFlow()

    /**
     * Downloads [songs]; all of [playlist]'s, when given, which is then kept downloaded as it changes. A big
     * download (the core's `download_ask`) and one on mobile data ask first; with no network at all they
     * wait for one, as on Wi-Fi.
     */
    fun download(songs: List<Song>, playlist: String? = null) {
        // [downloadNow] has its failure in its result.
        viewModelScope.launch {
            val (mobile, ask) = withContext(Dispatchers.IO) { nori.http.onMobileData to nori.core.downloadAsk(songs, nori.downloads.freeBytes()?.toULong()) }
            if (mobile || ask != null) _downloadQuestion.value = DownloadQuestion(ask, mobile) { downloadNow(songs, playlist) }
            else downloadNow(songs, playlist)
        }
    }

    /** The answer to [downloadQuestion]. */
    fun downloadAnswered(yes: Boolean) {
        val q = _downloadQuestion.value ?: return
        _downloadQuestion.value = null
        // [downloadNow] has its failure in its result.
        if (yes) viewModelScope.launch { q.start() }
    }

    private suspend fun downloadNow(songs: List<Song>, playlist: String? = null) =
        tellDownloadSubmission(nori.downloads.download(songs, playlist))

    fun tellDownloadSubmission(result: DownloadSubmission) {
        say.downloadSubmission(result)?.let(::tell)
    }

    /** The downloads lacking an analysis, read back one at a time under the download service. */
    fun analyseDownloads() = nori.downloads.analyse(::analysing)

    /** Downloaded songs offered an analysis, waiting for a yes or a not now. */
    val analysisOffer: StateFlow<dev.nori.music.ffi.AnalysisOffer?> = nori.downloads.analysisOffer

    fun answerAnalysis(yes: Boolean) = nori.downloads.answerOffer(yes, ::analysing)

    private fun analysing(n: Int) {
        _messages.trySend(if (n > 0) say.analysingDownloads(n) else say.nothingToAnalyse)
    }

    private val _removal = MutableStateFlow<List<ItemKey>?>(null)
    /** Downloads asked to be removed, waiting for a yes. */
    val removal: StateFlow<List<ItemKey>?> = _removal.asStateFlow()

    /** Gives the downloads back after a yes: the same menu entry that offered them should be able to take them away. */
    fun undownload(songs: List<Song>) { _removal.value = songs.map { it.key } }

    /** The answer to removing [removal]. */
    fun removeAsked(yes: Boolean) {
        val ids = _removal.value ?: return
        _removal.value = null
        if (!yes) return
        removeDownloads(ids)
        _messages.trySend(say.downloadsRemoved(ids.size))
    }
    fun removeDownloads(ids: List<ItemKey>) = nori.downloads.remove(ids)

    /** What each download this session touched is doing; see [dev.nori.music.downloads.Downloads.marks]. */
    val downloadMarks: StateFlow<Map<ItemKey, DownloadMark>> = nori.downloads.marks

    /** The table or any song's phase changed. */
    private val phaseChanges = combine(nori.downloads.state, nori.downloads.marks) { _, _ -> }

    /**
     * [read] from the core, asked again whenever [changes] emits, and only while watched. Null
     * until the first answer, which is not the same as empty.
     */
    private fun <T : Any> readOnDownloadChange(changes: Flow<*>, read: () -> T): StateFlow<T?> =
        // A song finishing changes the table and its mark together: the changes are only the signal, and
        // the ones that arrive while it is being read are asked for once, not once each.
        changes
            .conflate()
            .map { runCatching(read).getOrNull() }
            .flowOn(kotlinx.coroutines.Dispatchers.IO)
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /**
     * The downloads screen's lists: downloading, waiting (in the order they will run), failed, and
     * finished this session, split in the core.
     */
    val downloadSections: StateFlow<DownloadSections?> = readOnDownloadChange(phaseChanges) { nori.core.downloadSections() }

    /** How many of [downloadSections]' songs are on their way and how many failed, without the songs. */
    val downloadQueueCounts: StateFlow<DownloadQueueCounts?> = readOnDownloadChange(phaseChanges) { nori.core.downloadQueueCounts() }

    /** Finished albums and unfiled songs, read only while the downloads page is watching; only the table changes them, not a phase. */
    val downloadedLibrary: StateFlow<dev.nori.music.ffi.library.DownloadedLibrary?> =
        readOnDownloadChange(nori.downloads.state) { nori.core.downloadedLibrary() }

    // The submission has its failure in its result.
    fun retryDownloads(songs: List<Song>) = viewModelScope.launch {
        downloadNow(songs)
    }
    /** Every failed download again, those the screen lists and those it only counts. */
    fun retryFailedDownloads() = viewModelScope.launch {
        val failed = withContext(Dispatchers.IO) { runCatching { nori.core.downloadFailed() }.getOrDefault(emptyList()) }
        if (failed.isNotEmpty()) downloadNow(failed)
    }
    fun cancelDownloads(songs: List<Song>) = nori.downloads.cancel(songs.map { it.key })
    fun cancelAllDownloads() = nori.downloads.cancelAll()

    val playlistsVersion get() = nori.library.playlistsVersion

    /** The server's answer when the stored one is stale: the first is the stored one, which a playlist just made is not in yet. */
    private suspend fun playlists(): List<Playlist> = runCatching { nori.library.playlists().last() }.getOrDefault(emptyList())
    /** Where [songs] can be added, each playlist with what it already has of them; null, said why, when they cannot be read. */
    suspend fun playlistChoices(songs: List<Song>): List<PlaylistChoice>? = reporting { nori.library.playlistChoices(songs) }

    suspend fun songsForPlaylist(card: CardItem): List<Song>? = reporting {
        songsOf(card).ifEmpty { _messages.send(say.nothingToPlay); null }
    }

    private fun changePlaylist(playlist: Playlist, done: String? = null, failed: () -> Unit = {}, change: () -> PlaylistChange) = attempt {
        var changed = false
        try {
            when (val result = nori.library.playlistChange(playlist, change)) {
                is PlaylistChanged.Done -> { changed = true; done?.let { _messages.send(it) } }
                is PlaylistChanged.Refused -> _messages.send(refusal(playlist, result.why))
            }
        } finally {
            if (!changed) failed()
        }
    }

    /** Adds what [c] lacks of [songs], which it was offered for. */
    fun addToPlaylist(c: PlaylistChoice, songs: List<Song>) =
        changePlaylist(c.playlist, say.addedToPlaylist(c.playlist.name)) { PlaylistChange.Add(c.adds.map { songs[it.toInt()] }) }

    /** Why [playlist] does not take some songs, in words. */
    private fun refusal(playlist: Playlist, why: dev.nori.music.ffi.library.PlaylistRefusal): String = when (why) {
        is dev.nori.music.ffi.library.PlaylistRefusal.OtherSource -> say.takesOnlyItsSongs(playlist.name, sourceName(why.source))
    }

    /** What the profile's source [source] is called (null: the profile's own). */
    private fun sourceName(source: String?): String = sourceProfile(source)?.let { sourceName(nori.settings.value, it, nori.plugins.names.value) }.orEmpty()

    /** The saved profile the profile's source [source] is (null: the profile's own). */
    private fun sourceProfile(source: String?): dev.nori.music.ffi.settings.SavedServer? =
        nori.settings.value.let { p -> dev.nori.music.ffi.settings.sourceProfile(p.servers, p.activeServerId, source) }
    /**
     * Whether the profile may change [p]: nori's own always, a source's as that source's account (the core's
     * `playlist_editable_in`). Asked as a page draws: false while the profile is not open.
     */
    fun editable(p: Playlist): Boolean =
        nori.clientNow?.let { c -> logged("playlist editable") { c.playlistEditableIn(p, sourceProfile(p.source)?.user.orEmpty()) } } ?: false

    fun deletePlaylist(p: Playlist) = changePlaylist(p) { PlaylistChange.Delete }

    suspend fun coverAllowed(p: Playlist): Boolean = withContext(Dispatchers.IO) {
        logged("playlist cover") { nori.clientNow?.playlistCoverAllowed(p) } ?: false
    }

    suspend fun playlistPicture(uri: android.net.Uri): Pair<ByteArray, android.graphics.Bitmap> = withContext(Dispatchers.IO) {
        val bytes = getApplication<Application>().contentResolver.openInputStream(uri)?.use { readAtMost(it, dev.nori.music.ffi.covers.pictureReadMost().toInt()) }
            ?: throw dev.nori.music.ffi.covers.PictureException.Unreadable()
        val png = dev.nori.music.ffi.covers.playlistPicture(bytes)
        val options = android.graphics.BitmapFactory.Options().apply { inSampleSize = 4 }
        val bitmap = android.graphics.BitmapFactory.decodeByteArray(png, 0, png.size, options)
            ?: throw dev.nori.music.ffi.covers.PictureException.Unreadable()
        png to bitmap
    }

    fun editPlaylist(p: Playlist, name: String, cover: ByteArray?, saved: () -> Unit) = attempt(say.playlistSaved) {
        var previewed = false
        nori.library.playlistChange(p, { PlaylistChange.Details(name, cover) }) {
            previewed = true
            saved()
        }
        if (!previewed) saved()
    }

    private fun playlistRowIds(playlist: Playlist, songs: List<Song>) =
        if (playlist.mixed) dev.nori.music.ffi.model.itemKeyTexts(songs.map { it.key }) else songs.map { it.id }

    /**
     * What row [at] of [playlist], which holds [songs] in its own order, offers to change (the core's `playlist_edits`);
     * null for nothing. The menu only offers removal.
     */
    fun rowRemoval(playlist: Playlist, songs: List<Song>, at: Int): RemoveFromPlaylist? {
        val edits = dev.nori.music.ffi.library.playlistEdits(at.toUInt(), songs.size.toUInt(), editable(playlist), false)
        val remove = dev.nori.music.ffi.library.PlaylistEdit.REMOVE
        if (remove !in edits) return null
        return { changePlaylist(playlist) { PlaylistChange.Edit(playlistRowIds(playlist, songs), at.toUInt(), remove) } }
    }

    /** [failed] when the playlist keeps its order after all. */
    fun movePlaylistSong(playlist: Playlist, songs: List<Song>, from: Int, to: Int, failed: () -> Unit) {
        if (from == to || from !in songs.indices || to !in songs.indices || !editable(playlist)) return failed()
        changePlaylist(playlist, failed = failed) { PlaylistChange.Move(playlistRowIds(playlist, songs), from.toUInt(), to.toUInt()) }
    }

    /** The core chooses a name that won't repeat an earlier save. */
    fun saveAsPlaylist(title: String, songs: List<Song>) = attempt {
        val name = dev.nori.music.ffi.library.savedMixName(title, playlists().map { it.name })
        nori.library.createPlaylist(name, songs)
        tell(say.playlistCreated(name))
    }

    /** A radio station kept on the server, or one taken off it; [done] once it was. Only an admin of the server may: a refusal is said. */
    fun addStation(name: String, url: String, done: () -> Unit) = attempt { nori.library.createRadio(name, url); done() }
    fun deleteStation(station: dev.nori.music.ffi.model.RadioStation, done: () -> Unit) = attempt { nori.library.deleteRadio(station); done() }
    fun addToNewPlaylist(name: String, songs: List<Song>) = attempt(say.playlistCreated(name)) { nori.library.createPlaylist(name, songs) }
}

/** An album's, playlist's, artist's or mix's card, row or page head, which a long press opens a menu on. */
sealed interface CardItem {
    data class OfAlbum(val album: Album) : CardItem
    data class OfPlaylist(val playlist: Playlist) : CardItem
    data class OfArtist(val artist: Artist) : CardItem
    data class OfMix(val mix: MixCard) : CardItem
    data class OfFolder(val folder: Artist) : CardItem
}

/** The albums, playlists and artists of a source's or a plugin's shelf, in that order. */
internal fun dev.nori.music.ffi.model.FeedShelf.cards(): List<CardItem> =
    buildList(albums.size + playlists.size + artists.size) {
        albums.mapTo(this, CardItem::OfAlbum)
        playlists.mapTo(this, CardItem::OfPlaylist)
        artists.mapTo(this, CardItem::OfArtist)
    }

/** What a share sheet is about: the [kind] [key], shown as [title] over [line] beside [cover]. */
data class ShareItem(val kind: dev.nori.music.ffi.ShareKind, val key: ItemKey, val title: String, val line: String, val cover: String?)

/** Songs asked for that wait for a yes: [ask] when they are many or big, [mobile] when they'd come over mobile data. */
data class DownloadQuestion(val ask: dev.nori.music.ffi.transfers.DownloadAsk?, val mobile: Boolean, val start: suspend () -> Unit)
