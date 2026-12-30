package dev.nori.music.data

import dev.nori.music.ffi.model.Album
import dev.nori.music.ffi.library.AlbumDetail
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.library.ArtistDetail
import dev.nori.music.ffi.model.ArtistInfo
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.Core
import dev.nori.music.ffi.model.Genre
import dev.nori.music.ffi.model.IngestStats
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.lyrics.LyricsPick
import dev.nori.music.ffi.lyrics.LyricsShown
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.channelFlow
import dev.nori.music.ffi.Page
import dev.nori.music.ffi.PageShown
import dev.nori.music.ffi.PlaylistChange
import dev.nori.music.ffi.PlaylistChanged
import dev.nori.music.ffi.SearchObserver
import dev.nori.music.ffi.SearchSession
import dev.nori.music.ffi.library.SearchView
import dev.nori.music.ffi.StarsShown
import dev.nori.music.ffi.model.Playlist
import dev.nori.music.ffi.library.PlaylistDetail
import dev.nori.music.ffi.model.RadioStation
import dev.nori.music.ffi.Read
import dev.nori.music.ffi.model.SearchResult
import dev.nori.music.ffi.model.ServerInfo
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.model.Starrable
import dev.nori.music.ffi.library.Starred
import dev.nori.music.ffi.library.SealAsk
import dev.nori.music.ffi.library.AlbumSort
import dev.nori.music.ffi.library.librarySizes
import dev.nori.music.ffi.net.Write
import dev.nori.music.net.lifted
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext

/** What can be starred. The marks are kept per kind by the core (`stars.rs`), each item by its key. */
enum class StarKind(internal val target: Starrable) {
    SONG(Starrable.SONG), ALBUM(Starrable.ALBUM), ARTIST(Starrable.ARTIST), PLAYLIST(Starrable.PLAYLIST),
}

/** How the app sizes, names and keeps artwork (the core's `cover_rules`), read once. */
object Covers {
    val rules: dev.nori.music.ffi.CoverRules by lazy { dev.nori.music.ffi.coverRules() }

    /**
     * A cover of an octo-fiesta provider item (external song, album, artist or playlist), which is never
     * kept on disk: octo-fiesta draws a "not downloaded" badge on it and replaces the picture under the same id
     * once the item is in the library. The core's (`is_provider_cover`), through a `@FastNative` door:
     * 0.2 µs and nothing allocated, where the same test in Kotlin took 0.5 µs and 32 bytes.
     */
    fun isProvider(url: String): Boolean = dev.nori.music.look.CoverPixels.isProvider(url)

    /** Whether [url] is a picture on this device, its own or in a song's file (the core's `cover_path`). */
    fun isLocal(url: String): Boolean = url.startsWith("file://")
}

/**
 * Everything the app knows about the server. The core's [Client] does the work - which address, what is
 * stored and for how long, what is queued while offline, how LRCLIB is asked - and this turns its answers
 * into flows for the screens: the stored answer first, the network's only when it differs. The UI never
 * sees bytes or URLs.
 */
class Library(
    private val coreOf: () -> Core,
    private val clientOf: () -> Client,
    /** The core and the client when the profile is open, else null, for the main thread ([dev.nori.music.Nori.coreNow]). */
    private val coreNow: () -> Core?,
    private val clientNow: () -> Client?,
    private val favoriteCalls: () -> kotlinx.coroutines.CoroutineDispatcher,
    /** A write or sync can outlive its profile. Keep the client that produced the change with it. */
    private val keptChanged: (Client, dev.nori.music.ffi.transfers.KeptChange) -> Unit,
) {
    // Resolved on every use, which is always on an IO thread: the core belongs to the active server profile
    // and building it costs ~100 ms the UI thread should not pay.
    private val core get() = coreOf()
    private val client get() = clientOf()
    /** How much each read asks for (the core's `library_sizes`). */
    private val sizes by lazy { librarySizes() }

    /** The core's marks moved, or what its seals read did ([starsVersion]): the seals shown are asked again. */
    fun marksMoved() {
        _starsVersion.update { it + 1 }
    }

    /**
     * Whether song [key] shows sealed as the core has it (`starred_in`): this session's mark, else its
     * [record], the favourites its source listed and those kept here. It takes a lock in the core, no I/O;
     * the [record] while the profile is not open.
     */
    fun songStarred(key: ItemKey, record: Boolean): Boolean =
        coreNow()?.let { c -> dev.nori.music.logged("seal") { c.starredIn(key.source, Starrable.SONG, key.id, record) } } ?: record

    /**
     * Whether each of [items] of [kind] shows sealed, as the core has it (`Core::seals`): a whole list in
     * one call, asked again whenever [starsVersion] moves. It takes locks in the core, no I/O. Each as its
     * record says while the profile does not open.
     */
    suspend fun seals(kind: StarKind, items: List<SealAsk>): List<Boolean> = withContext(Dispatchers.IO) {
        dev.nori.music.logged("seals") { core.seals(kind.target, items) } ?: items.map { it.record }
    }

    /**
     * A queue restored from the session before holds its songs' seals as they were when queued: the core
     * asks each source for its favourites and corrects the records of the songs sealed or unsealed elsewhere
     * since (`Client::queue_favourites`); once they are read, the seals are asked again.
     */
    suspend fun queueFavourites() = withContext(Dispatchers.IO) { client.queueFavourites(sealsMoved) }

    /**
     * [queueFavourites] of the sources that could not be reached then, as the network comes back
     * (`Client::queue_favourites_missed`): nothing is asked when all had answered.
     */
    suspend fun queueFavouritesMissed() = withContext(Dispatchers.IO) { client.queueFavouritesMissed(sealsMoved) }

    private val sealsMoved = object : StarsShown {
        override fun moved() = marksMoved()
    }
    /** Bumped on every star change, so the seals shown and one-shot reads (the favourites list) are asked again. */
    private val _starsVersion = MutableStateFlow(0)
    val starsVersion: StateFlow<Int> = _starsVersion.asStateFlow()

    /** A read that always asks the server. */
    private suspend fun <T> call(read: Read, pick: (Page) -> T): T = withContext(Dispatchers.IO) { pick(lifted { client.readNow(read) }) }

    /**
     * The stored answer paints the screen at once; the server is asked unless that answer is fresh, and
     * its answer is emitted only when it differs. All of it, and when a failure is an error (offline with
     * something stored is not), is the core's (`Client::read_cached`); this only hands each page on.
     */
    private inline fun <T> cached(read: Read, crossinline pick: (Page) -> T): Flow<T> = shown { c, page -> c.readCached(read, page) }.map { pick(it) }

    /** [cached] of an item's read in the profile's [source] it comes from (null: the profile's own). */
    private inline fun <T> cachedIn(source: String?, read: Read, crossinline pick: (Page) -> T): Flow<T> =
        shown { c, page -> c.readCachedIn(source, read, page) }.map { pick(it) }

    /** Each page [read] shows, as it shows it. */
    private fun shown(read: suspend (Client, PageShown) -> Unit): Flow<Page> = channelFlow {
        val c = client
        val shown = object : PageShown {
            override fun show(page: Page) { trySend(page) }
        }
        lifted { read(c, shown) }
    }.buffer(Channel.UNLIMITED).flowOn(Dispatchers.IO)

    /**
     * Throws away the stored answers whose key starts with one of [prefixes], so the next read of them
     * has to ask the server (see the core's `drop_cached`).
     */
    suspend fun dropCached(vararg prefixes: String) = withContext(Dispatchers.IO) { lifted { client.dropCached(prefixes.toList()) } }

    // ---- session ----

    suspend fun musicFolders(): List<dev.nori.music.ffi.model.MusicFolder> = call(Read.MusicFolders) { (it as Page.Folders).v }


    // ---- search ----

    /** Always asks the server, so provider results from octo-fiesta show up. */
    suspend fun search(query: String): SearchResult =
        call(Read.Search(query, sizes.searchSongs, sizes.searchAlbums, sizes.searchArtists)) { (it as Page.Found).v }

    /** The first usable matches and the full answer, until the query changes. */
    fun searchInto(session: SearchSession, query: String): Flow<SearchView> = channelFlow {
        val observer = object : SearchObserver {
            override fun show(view: SearchView) { trySend(view) }
        }
        lifted { session.askShowing(client, query, observer) }?.let { send(it) }
    }.buffer(Channel.UNLIMITED).flowOn(Dispatchers.IO)

    /** The server's next page of [kind] for the search [session] shows: its loading view, then the page added. */
    fun searchMoreInto(session: SearchSession, kind: dev.nori.music.ffi.library.SearchKind): Flow<SearchView> = channelFlow {
        val observer = object : SearchObserver {
            override fun show(view: SearchView) { trySend(view) }
        }
        lifted { session.moreShowing(client, kind, observer) }?.let { send(it) }
    }.buffer(Channel.UNLIMITED).flowOn(Dispatchers.IO)

    suspend fun searchHistory(): List<String> = withContext(Dispatchers.IO) { core.searchHistory() }
    suspend fun forgetSearches() = withContext(Dispatchers.IO) { core.searchForget() }
    suspend fun forgetSearch(query: String) = withContext(Dispatchers.IO) { core.searchForgetOne(query) }

    // ---- browse ----

    /** "By year" is this year's albums; "random" is never stored (the core decides both). */
    fun albums(sort: AlbumSort, size: Int, offset: Int = 0, genre: String? = null): Flow<List<Album>> =
        cached(Read.AlbumList(sort, size, offset, genre)) { (it as Page.Albums).v }

    fun artists(): Flow<List<Artist>> = cached(Read.ArtistIndex) { (it as Page.Artists).v }
    fun album(id: String, source: String?): Flow<AlbumDetail> = cachedIn(source, Read.AlbumById(id)) { (it as Page.AlbumPage).v }

    /** Page [offset] of a home album shelf, read as the core says (`shelf_albums_read`). */
    fun shelfAlbums(shelf: dev.nori.music.ffi.library.HomeShelf.Albums, offset: Int = 0): Flow<List<Album>> =
        cached(dev.nori.music.ffi.shelfAlbumsRead(shelf.sort, shelf.size, shelf.followsStars, offset.toUInt())) { (it as Page.Albums).v }
    /** Artist [id] of [source] as one artist across the profile's sources (the core's `read_artist`). */
    fun artist(id: String, source: String?): Flow<ArtistDetail> = shown { c, page -> c.readArtist(source, id, page) }.map { (it as Page.ArtistPage).v }
    /** The cover of artist [id] as [source] itself has it: its page there, without the profile's other sources [artist] joins to it. */
    fun artistCover(id: String, source: String?): Flow<String?> = cachedIn(source, Read.ArtistById(id)) { (it as Page.ArtistPage).v.artist.coverArt }
    fun artistInfo(id: String, source: String?): Flow<ArtistInfo> = cachedIn(source, Read.ArtistAbout(id)) { (it as Page.About).v }
    /** An artist page's top songs, by the core's read for them (`artist_top_songs`). */
    fun topSongs(read: Read): Flow<List<Song>> = cached(read) { (it as Page.Songs).v }
    fun playlists(): Flow<List<Playlist>> = cached(Read.PlaylistList) { (it as Page.Playlists).v }
    /** Home's playlists shelf of [playlists]: the first [take] in the core's order for it, the sealed first (`Core::home_playlists`). */
    suspend fun homePlaylists(playlists: List<Playlist>, take: UInt): List<Playlist> = withContext(Dispatchers.IO) { core.homePlaylists(playlists, take) }
    /** The sources' own Homes (`ProfileRules.feed`) as kept, one after another, then the plugins' shelves; null when none is. */
    suspend fun homeFeedKept(): List<dev.nori.music.ffi.model.FeedShelf>? = withContext(Dispatchers.IO) { lifted { client.homeFeedKept() } }

    /**
     * The sources' own Homes and the plugins' shelves, each asked anew: all of them again each time one brings
     * something else, over once every one answered.
     */
    fun homeFeedShowing(): Flow<List<dev.nori.music.ffi.model.FeedShelf>> = channelFlow {
        val shown = object : dev.nori.music.ffi.FeedShown {
            override fun show(feed: List<dev.nori.music.ffi.model.FeedShelf>) { trySend(feed) }
        }
        lifted { client.homeFeedShowing(shown) }
    }.buffer(Channel.CONFLATED).flowOn(Dispatchers.IO)

    suspend fun homeFilters(): List<dev.nori.music.ffi.HomeFilter> = withContext(Dispatchers.IO) { lifted { client.homeFilters() } }
    suspend fun filteredHome(filter: dev.nori.music.ffi.HomeFilter): List<dev.nori.music.ffi.model.FeedShelf> =
        withContext(Dispatchers.IO) { lifted { client.filteredHome(filter) } }

    suspend fun featuredAlbums(limit: Int): List<Album> = withContext(Dispatchers.IO) { client.featuredAlbums(limit.coerceAtLeast(0).toUInt()) }
    suspend fun featuredPlaylists(): List<Playlist> = withContext(Dispatchers.IO) { client.featuredPlaylists() }
    /** Playlist [id]'s page where it is kept (the core's `read_playlist`). */
    fun playlist(id: String, at: dev.nori.music.ffi.PlaylistAt): Flow<PlaylistDetail> = shown { c, page -> c.readPlaylist(id, at, page) }.map { (it as Page.PlaylistPage).v }
    /** The album grid's favorites, in their current order. */
    fun favoriteAlbums(sort: AlbumSort, reversed: Boolean): Flow<List<Album>> =
        shown { c, page -> c.readFavoriteAlbums(sort, reversed, page) }.map { (it as Page.Albums).v }
    /** The favourites, with this session's marks laid over them by the core as they are read. */
    fun starred(): Flow<Starred> = cached(Read.StarredItems) { (it as Page.StarredPage).v }

    /**
     * The starred songs handed to the mixes (the core's `mix_favourites_stored` and `_refresh`): read and
     * handed inside the core, the stored answer first and the server's when it differs. Emits after each.
     */
    fun handFavourites(): Flow<Unit> = flow {
        val c = client
        val stored = lifted { c.mixFavouritesStored() }
        if (stored.handed) emit(Unit)
        if (stored.fresh) return@flow
        if (lifted { c.mixFavouritesRefresh(stored.digest) }) emit(Unit)
    }.flowOn(Dispatchers.IO)
    fun genres(): Flow<List<Genre>> = cached(Read.GenreList) { (it as Page.Genres).v }

    /** Each page of a [read] the core chose and takes back whole, such as the All page's (`library_overview_reads`). */
    fun pages(read: Read): Flow<Page> = cached(read) { it }
    fun radio(): Flow<List<RadioStation>> = cached(Read.RadioList) { (it as Page.Stations).v }

    /**
     * The server's lyrics, and when it has no timed ones and the settings allow it, what the lyrics
     * services have: asked together, ranked and remembered by the core (`lyrics_lookup`), each better
     * answer emitted as it comes. Leaving the lyrics stops collecting this, which cancels the lookup and
     * every request in it.
     */
    fun lyricsFor(song: Song): Flow<FoundLyrics> = channelFlow {
        // The server's first, then the services', each only when it is new, in the core's order
        // (`Client::lyrics_for`).
        val shown = object : LyricsShown {
            override fun show(pick: LyricsPick) { trySend(FoundLyrics(pick.lyrics, pick.origin)) }
        }
        lifted { client.lyricsFor(ItemKey(song.source, song.id), shown) }
    }.buffer(Channel.UNLIMITED).flowOn(Dispatchers.IO)

    // ---- local only: history, mixes, smart playlists (all computed in the Rust core from the index) ----

    suspend fun clearHistory() = withContext(Dispatchers.IO) { core.historyClear() }

    suspend fun excludedFromMixes(): List<ItemKey> = withContext(Dispatchers.IO) { core.mixExcludedSongs() }

    suspend fun excludeFromMixes(key: ItemKey, excluded: Boolean) = withContext(Dispatchers.IO) { core.mixExcludedSet(key, excluded) }

    // ---- what to play: each list is made in the core (actions.rs), requests included ----

    /** A radio from one song: it, then what the server finds similar, or random songs of its genre. */
    suspend fun radio(song: Song): List<Song> = withContext(Dispatchers.IO) { lifted { client.radioIn(song.source, song.id) } }

    /** An instant mix from an artist: what the server finds similar, then picks around the artist's songs. */
    suspend fun artistRadio(artist: Artist): List<Song> = withContext(Dispatchers.IO) { lifted { client.artistRadioIn(artist.source, artist.id) } }

    /** Every album of an artist (a provider's left out), in order, as one list of songs. */
    /** What an artist, album or playlist plays, from the profile's source it comes from (null: its own; the core's `*_songs_in`). */
    suspend fun artistSongs(artistId: String, source: String?): List<Song> = withContext(Dispatchers.IO) { lifted { client.artistSongsIn(source, artistId) } }
    suspend fun albumSongs(albumId: String, source: String?): List<Song> = withContext(Dispatchers.IO) { lifted { client.albumSongsIn(source, albumId) } }
    suspend fun playlistSongs(playlist: Playlist, owner: Client? = null): List<Song> = withContext(Dispatchers.IO) {
        lifted { (owner ?: client).playlistSongsAt(playlist.id, dev.nori.music.ffi.playlistAt(playlist)) }
    }

    suspend fun shuffleAll(): List<Song> = withContext(Dispatchers.IO) { lifted { client.shuffleAll() } }
    /** The songs list's Shuffle: random songs of those [starredOnly] and [filter] keep, and what they play from (the core's `shuffle_listed`). */
    suspend fun shuffleListed(starredOnly: Boolean, filter: dev.nori.music.ffi.library.LibraryFilter) = withContext(Dispatchers.IO) { lifted { client.shuffleListed(starredOnly, filter) } }
    suspend fun shuffleAlbums(): List<Song> = withContext(Dispatchers.IO) { lifted { client.shuffleAlbums() } }

    suspend fun smartPlaylists() = withContext(Dispatchers.IO) { core.smartList() }
    fun smartDefaults() = dev.nori.music.ffi.library.smartDefaults()
    private val _smartVersion = MutableStateFlow(0)
    /** Bumped as a smart playlist is made, changed or deleted, so each page of them reads again. */
    val smartVersion: StateFlow<Int> = _smartVersion.asStateFlow()
    suspend fun smartSave(id: String, name: String, json: String): String =
        withContext(Dispatchers.IO) { core.smartSave(id, name, json) }.also { _smartVersion.update { it + 1 } }
    suspend fun smartDelete(id: String) = withContext(Dispatchers.IO) { core.smartDelete(id) }.also { _smartVersion.update { it + 1 } }
    suspend fun smartPage(json: String): dev.nori.music.ffi.library.SmartPage =
        withContext(Dispatchers.IO) { core.smartPage(json, sizes.smartSongs) }


    /** Sorted pages of the offline index: the "all songs" and "by decade" lists. */
    suspend fun browseSongs(sort: String, descending: Boolean, starredOnly: Boolean, years: IntRange?, offset: Int, limit: Int): List<Song> = withContext(Dispatchers.IO) {
        core.browseSongs(sort, descending, starredOnly, (years?.first ?: 0).toUInt(), (years?.last ?: 0).toUInt(), offset.toUInt(), limit.toUInt())
    }

    suspend fun decades(): List<dev.nori.music.ffi.library.Decade> = withContext(Dispatchers.IO) { core.browseDecades() }

    /** The profile's folder tree, for libraries organised by directory rather than by tags. */
    fun folders(): Flow<List<Artist>> = cached(Read.FolderIndex) { (it as Page.Artists).v }
    fun folder(id: String, source: String? = null): Flow<dev.nori.music.ffi.model.Directory> =
        cachedIn(source, Read.FolderById(id)) { (it as Page.DirectoryPage).v }

    /** The [limit] genres with most indexed songs, each with a cover (the core's `genre_tiles`). */
    suspend fun genreTiles(limit: Int): List<dev.nori.music.ffi.library.GenreTile> = withContext(Dispatchers.IO) { core.genreTiles(limit.toUInt()) }
    suspend fun genreCover(genre: String): String? = withContext(Dispatchers.IO) { core.genreCover(genre) }


    suspend fun randomSongs(): List<Song> = call(Read.RandomSongs(sizes.randomSongs, null)) { (it as Page.Songs).v }

    suspend fun songsByGenre(genre: String): List<Song> = withContext(Dispatchers.IO) { lifted { client.genreSongs(genre) } }

    /** Every indexed song of the decade from [start], for its page's Play (the core's `decade_songs`). */
    suspend fun decadeSongs(start: Int): List<Song> = withContext(Dispatchers.IO) { core.decadeSongs(start.toUInt()) }

    /** What a genre's or a decade's page locked to [scope] holds: its lists' counts and picture; null without an index (the core's `scope_summary`). */
    suspend fun scopeSummary(scope: dev.nori.music.ffi.library.LibraryFilter): dev.nori.music.ffi.library.ScopeSummary? = withContext(Dispatchers.IO) { core.scopeSummary(scope) }

    /** The artists of a page locked to [scope], for its Artists view (the core's `artists_in`). */
    suspend fun artistsIn(scope: dev.nori.music.ffi.library.LibraryFilter): List<Artist> = withContext(Dispatchers.IO) { core.artistsIn(scope) }


    /** Keep the client that made the picks so the same profile records them on acceptance. */
    suspend fun autofill(): Pair<Client, dev.nori.music.ffi.Refill> = withContext(Dispatchers.IO) {
        val asked = client
        asked to asked.autofill()
    }

    /** The rest of the songs of the page the queue was started from, joined to it once they came (the core's `queue_follow`); null when none joined. */
    suspend fun queueFollow(): dev.nori.music.ffi.queue.Followed? = withContext(Dispatchers.IO) { client.queueFollow() }

    /** What a plugin plays when the queue ended; empty while none decides. */
    suspend fun queueEnded(last: ItemKey?): List<Song> = withContext(Dispatchers.IO) { client.queueEnded(last) }

    /**
     * Draws mix [id] unless this period's draw is there already ([again]: a different one); the core
     * fetches the server's random songs when the index has nothing to draw from. True when it changed.
     */
    suspend fun mixEnsure(id: String, again: Boolean): Boolean = withContext(Dispatchers.IO) { client.mixEnsure(id, again) }

    /** Draws whichever mixes are missing or from the last period. True when any tile changed. */
    suspend fun mixWarm(): Boolean = withContext(Dispatchers.IO) { client.mixWarmAll() }

    /**
     * The queue another device or app left on the server, when it is worth offering to this one while it is
     * [playing] or not and shows the song [shown]; whether it is, is the core's (`queue_offer`).
     */
    suspend fun queueOffer(playing: Boolean, shown: ItemKey?): dev.nori.music.ffi.library.QueueOffer? =
        withContext(Dispatchers.IO) { lifted { client.queueOffer(playing, shown) } }

    /**
     * Home's [rows], with "For you" when [mixes], from what this device keeps (the core's `home_kept`): no
     * request, so the page is whole at once; the shelves' own reads bring the server's after.
     */
    suspend fun homeKept(rows: List<dev.nori.music.ffi.settings.HomeRow>, mixes: Boolean): dev.nori.music.ffi.HomeKept =
        withContext(Dispatchers.IO) { lifted { client.homeKept(rows, mixes) } }

    /** Page [offset] entries into [row]'s full view in offline mode, from the downloads (the core's `home_row_downloaded`); null past its end. */
    suspend fun homeRowDownloaded(row: dev.nori.music.ffi.settings.HomeRow, offset: Int): dev.nori.music.ffi.ShelfItems? =
        withContext(Dispatchers.IO) { lifted { client.homeRowDownloaded(row, offset.toUInt()) } }

    /** [offer] was taken or turned down: the same queue is not offered again. Main thread: nothing while the profile is not open. */
    fun queueOfferDone(offer: dev.nori.music.ffi.library.QueueOffer) {
        clientNow()?.let { c -> dev.nori.music.logged("queue offer done") { c.queueOfferDone(offer) } }
    }

    /** Song [key], asked of its source. */
    suspend fun song(key: ItemKey): Song? = withContext(Dispatchers.IO) { (lifted { client.readNowIn(key.source, Read.SongById(key.id)) } as Page.OneSong).v }

    // ---- writes: the core sends them, keeps them while offline and drops the reads they make stale ----

    private suspend fun write(w: Write) = withContext(Dispatchers.IO) { lifted { client.write(w) } }

    /** Replays queued writes. Stops at the first network failure; a write the server rejects is dropped. */
    suspend fun flushPending() = withContext(Dispatchers.IO) { lifted { client.flushPending() } }

    suspend fun star(kind: StarKind, id: String, on: Boolean, source: String?) =
        star(kind, on) { ItemKey(source, id) }

    /** Route and reserve in one turn on the remote worker. Only the write leaves for IO.
     * [local] returns null when another device handles the press or the source is ambiguous. */
    internal suspend fun star(kind: StarKind, on: Boolean, local: (Client) -> ItemKey?) {
        val opened = clientNow()
        var starred: Pair<Client, ItemKey>? = null
        withContext(favoriteCalls()) {
            val owner = opened ?: client
            if (owner !== clientNow()) return@withContext
            val key = local(owner) ?: return@withContext
            starred = owner to key
            lifted { owner.prepareStar(key.source, kind.target, key.id, on, sealsMoved) }.use { press ->
                withContext(Dispatchers.IO) { lifted { press.send() } }
            }
            // Now the server has it, so the lists that come from it can be asked again.
            _starsVersion.update { it + 1 }
            if (kind == StarKind.PLAYLIST) _playlistsVersion.update { it + 1 }
        }
        val (owner, key) = starred ?: return
        // The heart stands; favorites not brought up to date now are at the next look ([syncKept]).
        if (kind == StarKind.SONG) withContext(Dispatchers.IO) {
            runCatching { owner.keptFavoritesWritten(key.source) }.onSuccess { keptChanged(owner, it) }.onFailure { if (it is kotlinx.coroutines.CancellationException) throw it }
        }
    }

    /** Playlist lists and pages read again as edits appear, settle or roll back. */
    private val _playlistsVersion = MutableStateFlow(0)
    val playlistsVersion: StateFlow<Int> = _playlistsVersion.asStateFlow()

    /** A new playlist named [name] of [songs], kept where the core says (`Client::new_playlist_in`). */
    suspend fun createPlaylist(name: String, songs: List<Song>) {
        withContext(Dispatchers.IO) { lifted { client.playlistCreate(name, songs) } }
        _playlistsVersion.update { it + 1 }
    }

    /**
     * A playlist named [name] of what [picks] chose for [list], following [link] if it came from one
     * (`Client::playlist_import_create`).
     */
    suspend fun createImported(name: String, link: String?, list: dev.nori.music.ffi.library.ImportList, picks: List<dev.nori.music.ffi.library.ImportPick>) {
        withContext(Dispatchers.IO) { lifted { client.playlistImportCreate(name, link, list, picks) } }
        _playlistsVersion.update { it + 1 }
    }

    /** Imported [playlist] synced from its link (`Client::playlist_import_update`); a kept one's downloads follow. */
    suspend fun syncImported(playlist: Playlist): dev.nori.music.ffi.ImportUpdated =
        withContext(Dispatchers.IO) { lifted { client.playlistImportUpdate(playlist) } }.also { if (it is dev.nori.music.ffi.ImportUpdated.Done) importsChanged() }

    /** The songs a sync of [playlist] asked about ([asked]) answered with [picks] (`Client::playlist_import_answer`). */
    suspend fun answerImported(playlist: Playlist, asked: List<dev.nori.music.ffi.library.ImportAsk>, picks: List<dev.nori.music.ffi.library.ImportPick>) {
        withContext(Dispatchers.IO) { lifted { client.playlistImportAnswer(playlist, asked, picks) } }
        importsChanged()
    }

    /** The app came on screen: imported playlists not synced for a day are (`Client::imports_update_due`). */
    suspend fun syncImportsDue() {
        if (withContext(Dispatchers.IO) { lifted { client.importsUpdateDue() } } > 0u) importsChanged()
    }

    /** Imported playlists changed: their pages read again, and kept ones' downloads follow. */
    private suspend fun importsChanged() {
        _playlistsVersion.update { it + 1 }
        syncKept(dev.nori.music.ffi.transfers.KeptCheck.OPENED)
    }

    // Build row IDs and reserve each edit in tap order. The server wait leaves this dispatcher
    // free to prepare later edits, including edits to the rows the first one just changed.
    private val playlistEdits = Dispatchers.IO.limitedParallelism(1)

    suspend fun playlistChange(playlist: Playlist, change: () -> PlaylistChange, previewed: (() -> Unit)? = null): PlaylistChanged {
        val opened = clientNow()
        return withContext(playlistEdits) {
            val owner = opened ?: client
            var refresh = false
            try {
                owner.preparePlaylistChange(playlist, change()).use { write ->
                    if (write.preview()) {
                        refresh = true
                        _playlistsVersion.update { it + 1 }
                        if (previewed != null) withContext(Dispatchers.Main.immediate) { previewed() }
                    }
                    val changed = withContext(Dispatchers.IO) { lifted { write.send() } }
                    if (changed is PlaylistChanged.Done) {
                        refresh = true
                        keptChanged(owner, changed.kept)
                    }
                    changed
                }
            } finally {
                // Release the write before reading again, including when a preview was cancelled.
                if (refresh) _playlistsVersion.update { it + 1 }
            }
        }
    }

    /** The playlists [songs] can go into, each with the ones it lacks (the core's `playlist_choices`). */
    suspend fun playlistChoices(songs: List<Song>): List<dev.nori.music.ffi.library.PlaylistChoice> =
        withContext(Dispatchers.IO) { lifted { client.playlistChoices(songs) } }

    suspend fun createRadio(name: String, streamUrl: String) = withContext(Dispatchers.IO) { lifted { client.stationCreate(name, streamUrl) } }
    suspend fun deleteRadio(station: RadioStation) = withContext(Dispatchers.IO) { lifted { client.stationDelete(station) } }

    /**
     * The link the share sheet makes to the [kind] [key] named [name] (the core's `share`): with [inNori] one that
     * opens in nori, else its source's public link, open for [lasts]; [downloads] lets whoever opens that download.
     */
    suspend fun share(kind: dev.nori.music.ffi.ShareKind, key: ItemKey, name: String, lasts: dev.nori.music.ffi.ShareLasts, downloads: Boolean, inNori: Boolean): String =
        withContext(Dispatchers.IO) { lifted { client.share(key.source, kind, key.id, name, dev.nori.music.ffi.ShareSet(lasts, downloads, inNori)) } }

    /** Whether the share sheet makes links that open in nori, as it was last left. */
    suspend fun shareInNori(): Boolean = withContext(Dispatchers.IO) { clientNow()?.shareInNori() ?: true }

    /**
     * Where nori link [link] leads (the core's `shared_at`); null for no such link. [signedIn]: a profile is in
     * use, which a link that starts the app comes ahead of, so the lookup opens it. Nowhere here without one,
     * or with one that does not open.
     */
    suspend fun sharedAt(link: String, signedIn: Boolean): dev.nori.music.ffi.SharedAt? = withContext(Dispatchers.IO) {
        val opened = if (signedIn) runCatching { client }.getOrNull() else null
        opened?.sharedAt(link) ?: dev.nori.music.ffi.sharedElsewhere(link)
    }

    // ---- queue hand-off between devices ----

    /** The core's queue handed to the server (`Client::playlist_push`); nothing when there is nothing to hand. */
    suspend fun pushQueue(current: ItemKey?, positionMs: Long) = withContext(Dispatchers.IO) { lifted { client.playlistPush(current, positionMs) } }


    // ---- offline index ----

    /**
     * Walks the whole library into the local index and drops what the server no longer has. The pages go
     * from the socket into SQLite inside Rust; only the counts come back.
     */
    /** A page of the songs list (the core's `songs_listed`): the offline index's, or the server's where the profile keeps none. */
    suspend fun songsListed(sort: String, reversed: Boolean, starredOnly: Boolean, yearFrom: UInt, yearTo: UInt, offset: UInt) =
        withContext(Dispatchers.IO) { lifted { client.songsListed(sort, reversed, starredOnly, yearFrom, yearTo, offset) } }

    /** A page of the songs list narrowed by [filter] (the core's `songs_listed_filtered`). */
    suspend fun songsListedFiltered(sort: String, reversed: Boolean, starredOnly: Boolean, filter: dev.nori.music.ffi.library.LibraryFilter, offset: UInt) =
        withContext(Dispatchers.IO) { lifted { client.songsListedFiltered(sort, reversed, starredOnly, filter, offset) } }

    /** A page of the indexed albums in [sort]'s order turned around, which the server cannot list (the core's `albums_indexed`). */
    suspend fun albumsIndexed(sort: AlbumSort, reversed: Boolean, offset: Int, size: Int): List<Album> =
        withContext(Dispatchers.IO) { core.albumsIndexed(sort, reversed, offset.toUInt(), size.toUInt()) }

    /** A page of the indexed albums narrowed by [starredOnly] and [filter] (the core's `albums_filtered`). */
    suspend fun albumsFiltered(sort: AlbumSort, reversed: Boolean, starredOnly: Boolean, filter: dev.nori.music.ffi.library.LibraryFilter, offset: Int, size: Int): List<Album> =
        withContext(Dispatchers.IO) { core.albumsFiltered(sort, reversed, starredOnly, filter, offset.toUInt(), size.toUInt()) }

    /** Metadata filter values present in the offline index for Albums ([albums]) or Songs (![albums]). */
    suspend fun libraryFacets(albums: Boolean): dev.nori.music.ffi.library.LibraryFacets =
        withContext(Dispatchers.IO) { core.libraryFacets(albums) }

    /** [libraryFacets] of the items of a page locked to [scope], its locked genre left out (the core's `library_facets_in`). */
    suspend fun libraryFacetsIn(albums: Boolean, scope: dev.nori.music.ffi.library.LibraryFilter): dev.nori.music.ffi.library.LibraryFacets =
        withContext(Dispatchers.IO) { core.libraryFacetsIn(albums, scope) }

    suspend fun sync(): IngestStats = withContext(Dispatchers.IO) { sync(client, automatic = false) }

    internal suspend fun syncIfDue(asked: Boolean) = refreshIndex(
        clientOf, clientNow,
        due = { if (asked) it.syncAsked() else it.syncDue() },
        scan = { sync(it, automatic = true) },
    )

    private suspend fun sync(owner: Client, automatic: Boolean): IngestStats {
        val stats = lifted { if (automatic) owner.syncAutomatic(false) else owner.syncLibrary() }
        // A download failure must not turn a successful index refresh into a failed sync.
        dev.nori.music.logged("download new library songs") {
            if (clientNow() === owner && coreNow()?.autoDownloadLibrary() == true) {
                val queued = owner.syncLibraryDownloads()
                keptChanged(owner, dev.nori.music.ffi.transfers.KeptChange(queued, emptyList()))
            }
        }
        if (stats != indexed) {
            indexed = stats
            _indexVersion.update { it + 1 }
        }
        return stats
    }

    /** What the last [sync] counted in the offline index. */
    private var indexed: IngestStats? = null
    private val _indexVersion = MutableStateFlow(0)
    /** Bumped when a sync changes what the offline index holds, so pages read from it (Home's shelves) read again. */
    val indexVersion: StateFlow<Int> = _indexVersion.asStateFlow()

    /** Brings the playlists kept downloaded up to date with the server when [check] is due (the core's `kept_playlists_sync`). */
    suspend fun syncKept(check: dev.nori.music.ffi.transfers.KeptCheck) = withContext(Dispatchers.IO) {
        val owner = client
        keptChanged(owner, lifted { owner.keptPlaylistsSync(check) })
    }

    suspend fun indexSize(): IngestStats = withContext(Dispatchers.IO) { core.indexSize() }

    /** The signed prefixes the profile's cover addresses start with, by source (null: its own); a null prefix where the core makes each one. */
    private class CoverForm(val prefixes: Map<String?, String?>)
    @Volatile private var coverForm: CoverForm? = null

    /**
     * Called for every row a list draws, on the UI thread: plain string work, no FFI. The core signs the
     * prefixes once (per server and address) and says how the rest is put together (`cover_rules`); a row
     * only appends its id and size, which is cheaper than any crossing into the core would be. A cover of
     * another source names it after the rules' source mark and takes that source's prefix. A provider
     * without a prefix, and a cover that is an address already, are sized by the core (`cover_address`).
     * Null while the profile is not open: this never opens it. Twin: CoreTwins.kt.
     */
    fun coverUrl(id: String?, size: Int): String? {
        if (id == null) return null
        val form = coverForm ?: (coreNow() ?: return null).let { c ->
            CoverForm((dev.nori.music.logged("cover prefixes") { c.coverPrefixes() } ?: return null).associate { it.source to it.prefix?.plus(Covers.rules.idParam) })
        }.also { coverForm = it }
        val mark = id.indexOf(Covers.rules.sourceMark)
        val source = if (mark < 0) null else id.substring(mark + Covers.rules.sourceMark.length)
        // An address already (a radio station's logo) is the core's to read, as is a source without a prefix.
        val prefix = form.prefixes[source]?.takeUnless { "://" in id } ?: return coreNow()?.let { c -> dev.nori.music.logged("cover address") { c.coverAddress(id, size.toUInt()) } }
        return prefix + android.net.Uri.encode(if (mark < 0) id else id.substring(0, mark)) + Covers.rules.sizeParam + size
    }

    /** The signed prefix changes with the server, the credentials or the address in use. */
    fun onServerChanged() { coverForm = null }

    /** Another profile is active: the seals shown are its core's to answer. */
    fun onProfileChanged() = marksMoved()

    private val _readableVersion = MutableStateFlow(0)
    /** The library can be read again: its owner is back, with songs that may be others, or a jam's host let this guest in. */
    val readableVersion: StateFlow<Int> = _readableVersion.asStateFlow()
    fun readable() = _readableVersion.update { it + 1 }

    /** The account acts as another (the core dropped what it kept of the one before): hearts and lists are read again. */
    fun onAccountChanged() {
        marksMoved()
        _playlistsVersion.update { it + 1 }
        // A different channel can have exactly the same rules but a different Home.
        readable()
    }
}

/** The check can wait on a server. Only the same opening of the profile may act on its answer. */
internal suspend fun <Owner : Any> refreshIndex(
    clientOf: () -> Owner, clientNow: () -> Owner?,
    due: suspend (Owner) -> Boolean, scan: suspend (Owner) -> Unit,
): Unit = withContext(Dispatchers.IO) {
    val owner = clientOf()
    if (due(owner) && clientNow() === owner) scan(owner)
}
