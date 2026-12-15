package dev.nori.music.app.ui

import dev.nori.music.data.key
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.combinedClickable
import androidx.compose.ui.text.withStyle
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.AlbumViewModel
import dev.nori.music.app.vm.ArtistUi
import dev.nori.music.app.vm.ArtistViewModel
import dev.nori.music.app.vm.FolderViewModel
import dev.nori.music.app.vm.GenreViewModel
import dev.nori.music.app.vm.Load
import dev.nori.music.app.vm.PlaylistViewModel
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.model.Album
import dev.nori.music.ffi.library.AlbumDetail
import dev.nori.music.ffi.library.DownloadAct
import dev.nori.music.ffi.library.PageAction
import dev.nori.music.ffi.library.PageKind
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.library.PlaylistDetail
import dev.nori.music.ffi.model.OriginKind
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.Song

/**
 * A long playlist's way to narrow itself (play and shuffle live in the hero). An album's page has none:
 * nobody reaches for a search box to find a track among ten they can already see.
 */
@Composable
private fun FilterField(count: Int, filter: String, onFilter: (String) -> Unit) {
    val filtering = filter.isNotEmpty()
    if (!remember(count, filtering) { dev.nori.music.ffi.library.filterOffered(count.toUInt(), filtering) }) return
    SearchField(filter, onFilter, say.filter, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp))
}

/**
 * A hero page over a list of [songs] with no cover of its own (a genre, a folder, a smart playlist): its
 * name, Play and Shuffle while there is something to play, a list head with [headLabel] (the songs'
 * count and length unless given), the core's queue and download glyphs then [pageActions], and [content] under it.
 */
@Composable
internal fun SongListPage(
    title: String, songs: List<Song>, done: Set<dev.nori.music.ffi.model.ItemKey>, from: PageOrigin, actions: ActionsViewModel,
    headLabel: String = if (songs.isEmpty()) "" else say.listCaption(songs.size, songs.sumOf { it.duration.toLong() }),
    pageActions: @Composable RowScope.() -> Unit = {},
    coverUrl: String? = null, coverStandIns: List<String?> = emptyList(),
    /** After Play, where an album's seal stands. */
    afterPlay: @Composable RowScope.() -> Unit = {},
    content: LazyListScope.() -> Unit,
) {
    val any = songs.isNotEmpty()
    HeroPage(
        coverUrl = coverUrl,
        title = title,
        coverStandIns = coverStandIns,
        onPlay = if (any) { { actions.play(songs, from = from) } } else null,
        onShuffle = if (any) { { actions.shuffle(songs, from) } } else null,
        queue = remember(from) { dev.nori.music.ffi.library.PageQueue(from) },
        actions = afterPlay,
        headLabel = headLabel,
        headActions = {
            PageActionGlyphs(PageKind.Album, songs, done, actions)
            pageActions()
        },
        content = content,
    )
}

/**
 * The glyphs of a page's list head: what the core's `page_actions` offers [kind], in its order. Download and
 * Add to queue are done here ([artistId]: the artist's own songs; [playlistId]: the playlist, downloaded whole
 * and kept so); Share opens [share]'s sheet, offered where the profile shares pages; [own] answers the ones
 * only the page can do (Refresh, Edit) and a page without an answer shows no glyph for them.
 */
@Composable
internal fun PageActionGlyphs(
    kind: PageKind, songs: List<Song>, done: Set<dev.nori.music.ffi.model.ItemKey>, actions: ActionsViewModel, artist: Artist? = null,
    playlistId: String? = null, share: dev.nori.music.app.vm.ShareItem? = null, own: (PageAction) -> (() -> Unit)? = { null },
) {
    val rules = LocalRules.current
    val downloads = rules.downloads
    val missing = remember(songs, done) { songs.filterNot { it.key in done } }
    val dl = LocalDownloadMarks.current
    val dlState = dl?.state?.value
    val dlMarks = dl?.marks?.value
    val pending = remember(missing, dlState, dlMarks) {
        if (dlState == null && dlMarks == null) emptyList()
        else missing.filter { song ->
            when (dlMarks?.get(song.key)?.phase) {
                dev.nori.music.downloads.DownloadPhase.DOWNLOADING,
                dev.nori.music.downloads.DownloadPhase.QUEUED -> true
                null -> dlState != null && song.key in dlState.pendingIds
                else -> false
            }
        }
    }
    val mix = remember(rules, artist?.id) { artist != null && dev.nori.music.ffi.library.artistMixOffered(rules, artist.id) }
    val shares = rules.sharePages && share != null
    val offered = remember(kind, songs.size, missing.size, pending.size, downloads, mix, shares) {
        dev.nori.music.ffi.library.pageActions(kind, songs.size.toUInt(), missing.size.toUInt(), pending.size.toUInt(), downloads, mix, shares)
    }
    for (a in offered) when (a) {
        is PageAction.Download -> androidx.compose.animation.Crossfade(a.act, animationSpec = AppMotion.fadeIn(), label = "page-download") { act ->
            if (act == DownloadAct.STOP) {
                PageStopButton(
                    total = songs.size,
                    doneCount = songs.size - missing.size,
                    pending = pending,
                    onStop = { actions.cancelDownloads(pending) },
                    modifier = Modifier.testTag("page-download-stop"),
                )
            } else {
                GlyphButton(
                    if (act == DownloadAct.REMOVE) Iconoir.CheckCircle else Iconoir.Download,
                    say.downloadEntry(act, missing.size), quiet = true,
                    modifier = Modifier.testTag("page-download"),
                    onClick = downloadAction(act, songs, missing, pending, actions, playlistId),
                )
            }
        }
        PageAction.DownloadEverything -> GlyphButton(Iconoir.Download, say.downloadEverything, quiet = true) { artist?.let { actions.downloadArtist(it) } }
        PageAction.AddToQueue -> GlyphButton(Iconoir.Playlist, say.addToQueue, quiet = true) {
            if (artist != null) actions.queueArtist(artist) else actions.enqueue(songs)
        }
        PageAction.InstantMix -> GlyphButton(Iconoir.Sparks, say.instantMix, quiet = true) { artist?.let { actions.startArtistRadio(it) } }
        PageAction.Refresh -> own(a)?.let { GlyphButton(Iconoir.Refresh, say.newMix, quiet = true, onClick = it) }
        PageAction.Edit -> own(a)?.let { GlyphButton(Iconoir.EditPencil, say.edit, onClick = it) }
        PageAction.Update -> own(a)?.let { GlyphButton(Iconoir.RefreshDouble, say.sync, quiet = true, onClick = it) }
        PageAction.Share -> share?.let { s -> GlyphButton(Iconoir.ShareIos, say.menuShare, quiet = true, modifier = Modifier.testTag("page-share")) { actions.askShare(s) } }
    }
}

/** What a download [act] on [songs] does, [missing] being those not yet here and [pending] those in flight; those of [playlist] are downloaded whole. */
private fun downloadAction(act: DownloadAct, songs: List<Song>, missing: List<Song>, pending: List<Song>, actions: ActionsViewModel, playlist: String?): () -> Unit = when (act) {
    DownloadAct.ALL -> { { actions.download(songs, playlist) } }
    DownloadAct.MISSING -> if (playlist != null) { { actions.download(songs, playlist) } } else { { actions.download(missing) } }
    DownloadAct.STOP -> { { actions.cancelDownloads(pending) } }
    DownloadAct.REMOVE -> { { actions.undownload(songs) } }
}

/**
 * The places in [songs] a filter keeps, by the fields nori-core's `song_index` finds songs by; null
 * with no filter, for all of them. The index takes the list's text once, and only when a filter is first
 * typed; each keystroke then sends the filter.
 */
@Composable
private fun rememberMatching(songs: List<Song>, q: String): List<UInt>? {
    val index = remember(songs) { lazy { dev.nori.music.ffi.library.songIndex(songs) } }
    return remember(index, q) { if (q.isBlank()) null else index.value.view(q).rows }
}

/**
 * An artist's biography: four lines, and all of it on a tap when there is more, the way Apple's opens.
 * Cut, the fourth line ends "… More", the word in ink: the text is shortened until that fits, found
 * by measuring (a dozen measures, once per text and width). Tapped again, it folds back.
 */
@Composable
private fun Biography(text: String, modifier: Modifier) {
    var open by androidx.compose.runtime.saveable.rememberSaveable(text) { mutableStateOf(false) }
    val style = MaterialTheme.typography.bodyMedium
    val link = MaterialTheme.colorScheme.onSurface
    val measurer = androidx.compose.ui.text.rememberTextMeasurer()
    androidx.compose.foundation.layout.BoxWithConstraints(modifier.fillMaxWidth().padding(horizontal = Space.gutter)) {
        val width = constraints.maxWidth
        val folded = remember(text, width, style, link) { foldedBiography(text, width, style, link, say.more, measurer) }
        Text(
            if (open || folded == null) androidx.compose.ui.text.AnnotatedString(text) else folded,
            Modifier.fillMaxWidth().clickable(enabled = folded != null) { open = !open }.animateContentSize(),
            style = style, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** [text] cut to four lines ending "… [more]" at [width], or null when all of it fits. */
private fun foldedBiography(
    text: String, width: Int, style: androidx.compose.ui.text.TextStyle, link: androidx.compose.ui.graphics.Color, more: String,
    measurer: androidx.compose.ui.text.TextMeasurer,
): androidx.compose.ui.text.AnnotatedString? {
    val limit = androidx.compose.ui.unit.Constraints(maxWidth = width)
    val whole = measurer.measure(text, style, maxLines = 4, constraints = limit)
    if (!whole.hasVisualOverflow) return null
    fun cutAt(n: Int) = androidx.compose.ui.text.buildAnnotatedString {
        append(text.take(n).trimEnd())
        append("… ")
        withStyle(androidx.compose.ui.text.SpanStyle(color = link)) { append(more) }
    }
    // The longest start of the text that still leaves room for "… More" on the fourth line.
    var lo = 0
    var hi = whole.getLineEnd(3, visibleEnd = true)
    while (lo < hi) {
        val mid = (lo + hi + 1) / 2
        if (measurer.measure(cutAt(mid), style, maxLines = 4, constraints = limit).hasVisualOverflow) hi = mid - 1 else lo = mid
    }
    return cutAt(lo)
}

/**
 * An item of a page's body that may join it after the page is drawn (an artist's biography and top songs
 * come after the page itself): it arrives with the body, and fades in where it joins if it is late.
 */
private fun LazyItemScope.late(arrival: State<Float>): Modifier =
    itemMotion().arriving(arrival)

/** The second line of a song on its artist's page: "Album · 1979", the artist being the page's. */
private fun albumYear(song: Song): String = listOfNotNull(song.album.takeIf { it.isNotEmpty() }, song.year.takeIf { it > 0u }).joinToString(" · ")

/** An artist's releases by kind, as the core grouped them when the artist was read (`pages::release_groups`). */
private fun groupsOf(d: dev.nori.music.ffi.library.ArtistDetail): List<Pair<String, List<Album>>> =
    d.groups.map { g -> say.releaseShelf(g) to g.albums.map { d.albums[it.toInt()] } }


/**
 * A page's own queue before its songs are read, from what it shows (a queue started from it carries
 * [from]), so a page opened on the queue playing answers for it at once. Once read, the page comes with
 * its queue (`AlbumDetail.queue`, and the like), the same one.
 */
@Composable
private fun rememberPageQueue(from: PageOrigin, read: dev.nori.music.ffi.library.PageQueue?): dev.nori.music.ffi.library.PageQueue =
    read ?: remember(from) { dev.nori.music.ffi.library.PageQueue(from) }

@Composable
private fun rememberOrigin(kind: OriginKind, id: String, source: String? = null): PageOrigin = remember(kind, id, source) { PageOrigin(kind, id, source) }

/** Each of [songs]' key in the page's newer answers (the core's `row_keys`). */
@Composable
private fun rememberRowKeys(songs: List<Song>): List<String> = remember(songs) { dev.nori.music.ffi.library.rowKeys(songs.map { it.id }) }

/** Under a playlist still filling in: the rest of its songs are on their way. */
@Composable
private fun MoreSongsComing(modifier: Modifier) {
    val words = say.moreSongsComing
    Box(modifier.fillMaxWidth().padding(vertical = 20.dp).semantics { contentDescription = words }, contentAlignment = Alignment.Center) { LoadingDots(dot = 5.dp) }
}

/** Makes `playlist` a favourite on this phone, or not (the core's `pins_toggled`), as the profile open lists it. */
private fun SettingsViewModel.pin(playlist: dev.nori.music.ffi.model.Playlist, on: Boolean) =
    update { it.copy(pinnedPlaylists = dev.nori.music.ffi.library.pinsToggled(it.pinnedPlaylists, dev.nori.music.ffi.library.playlistPin(playlist, dev.nori.music.ffi.settings.serverDb(it.activeServerId)), on)) }

/** Why a hero page's detail did not come, under the hero. */
@Composable
private fun LoadFailed(message: String) = Text(
    message,
    Modifier.fillMaxWidth().padding(Space.gutter),
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    textAlign = androidx.compose.ui.text.style.TextAlign.Center,
)

/*
 * Album, artist and playlist pages each have one drawing path, from whatever is known of the page so far.
 * What the row that opened it already knew (Nav's hint: cover, title, counts) is enough for the hero to be
 * there from the first frame of the slide (Pages), with Play held in its place and the
 * songs rising in under it (Arrive) when the server answers. A page
 * opened with no hint (a deep link, "Go to album" from a song) waits behind LoadBox, which fades the same
 * page in over its loader once the detail is there.
 */

@Composable
fun AlbumScreen(id: String, actions: ActionsViewModel, vm: AlbumViewModel = viewModel(), source: String? = LocalNav.current.sourceOf("album/${android.net.Uri.encode(id)}")) {
    LaunchedEffect(id) { vm.open(id, source) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val hint = LocalNav.current.albumHint(id)
    if (hint == null) {
        LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ALBUM) }) { d -> AlbumPage(d.album, d, null, actions, vm) }
        return
    }
    val detail = (load as? Load.Ready)?.data
    AlbumPage(detail?.album ?: hint, detail, (load as? Load.Failed)?.message, actions, vm)
}

/** An album's page: [detail] null while the songs are on the wire, [failed] when they did not come. */
@Composable
private fun AlbumPage(album: Album, detail: AlbumDetail?, failed: String?, actions: ActionsViewModel, vm: AlbumViewModel) {
    val stars = LocalRules.current.stars
    val list = rememberSongListState(actions)
    val nav = LocalNav.current
    val changedRow by vm.changedRow.collectAsStateWithLifecycle(initialValue = null)
    val arrival = rememberArrival(detail != null)
    // The list head's year, count, length and quality once the songs are read; until then what the row that opened the page knew.
    val head = remember(detail, album) { detail?.let(say::albumCaption) ?: say.albumHintCaption(album.year.toInt(), album.songCount.toInt(), album.duration.toLong()) }
    // A queue started here - its Play, Shuffle or a row - is the album's; its song played from anywhere else is not.
    val from = remember(detail?.queue, album.id, album.source) { detail?.queue?.origin() ?: PageOrigin(OriginKind.ALBUM, album.id, album.source) }
    val queue = rememberPageQueue(from, detail?.queue)
    val whole = rememberPageWhole(detail?.songs.orEmpty(), list.downloaded)
    val keys = rememberRowKeys(detail?.songs.orEmpty())
    val sealed = rememberSealed(detail?.songs.orEmpty(), actions)
    val albumStarred = rememberSeal(dev.nori.music.data.StarKind.ALBUM, album.key, album.starred, actions)
    val cardMenu = LocalCardMenu.current
    HeroPage(
        coverUrl = vm.cover(album.coverArt, CoverSize.FULL),
        coverStandIns = vm.coverStandIns(album.coverArt, CoverSize.FULL),
        item = album.id,
        onLongPress = { cardMenu(dev.nori.music.app.vm.CardItem.OfAlbum(album)) },
        title = album.name,
        subtitle = album.artist,
        onSubtitle = album.artistId?.let { a ->
            { nav.artist(a, Artist(a, album.artist, album.coverArt, null, 0u, false, false)) }
        },
        // Play and shuffle wait for the songs: pressing them with an empty list would queue nothing.
        // The row itself is reserved ([awaitingPlay]) so the page does not reflow when they land.
        awaitingPlay = detail == null && failed == null,
        onPlay = detail?.let { d -> { actions.play(d.songs, from = from) } },
        onShuffle = detail?.let { d -> { actions.shuffle(d.songs, from) } },
        queue = queue,
        actions = {
            if (stars) FavoriteButton(albumStarred) { actions.starAlbum(album, !albumStarred) }
        },
        headLabel = head,
        headActions = {
            val share = dev.nori.music.app.vm.ShareItem(dev.nori.music.ffi.ShareKind.ALBUM, dev.nori.music.ffi.model.ItemKey(album.source, album.id), album.name, album.artist, actions.cover(album.coverArt, CoverSize.ROW))
            PageActionGlyphs(PageKind.Album, detail?.songs.orEmpty(), list.downloaded, actions, share = share)
        },
    ) {
        when {
            detail != null -> {
                // An album is short enough to scroll and its running order is the point of it, so the songs
                // stay exactly as the record has them, grouped by disc (as the core laid them out,
                // `pages::album_discs`) and never narrowed. A row each: only the ones on screen are composed.
                detail.discs.forEachIndexed { n, disc ->
                    // Only an album of several discs heads them (the core leaves the one disc's empty).
                    if (disc.headed) item(key = "disc-$n", contentType = "disc") { SectionTitle(remember(disc) { say.discHeading(disc) }, Modifier.arriving(arrival), compact = true) }
                    songRows(
                        sealed, actions, list,
                        numbered = true, rows = disc.songs, lines = disc.lines, changedRow = changedRow, arrival = arrival, from = from, pageWhole = whole, keys = keys,
                    )
                }
            }
            failed != null -> item(key = "fail") { LoadFailed(failed) }
            // The hero is already the page: under it, the songs' places until they land.
            else -> sketchItem(dev.nori.music.ffi.library.Reading.ALBUM)
        }
    }
}

@Composable
fun ArtistScreen(
    id: String,
    actions: ActionsViewModel,
    vm: ArtistViewModel = viewModel(),
    source: String? = LocalNav.current.sourceOf("artist/${android.net.Uri.encode(id)}"),
    name: String = "",
) {
    LaunchedEffect(id, name, source) {
        if (vm is dev.nori.music.app.vm.DownloadedArtistViewModel) vm.openDownloaded(id, name, source) else vm.open(id, source)
    }
    val load by vm.ui.collectAsStateWithLifecycle()
    val uri = LocalUriHandler.current
    var leaving by remember { mutableStateOf<String?>(null) }
    NoriDialog(leaving, { leaving = null }) { url ->
        AlertCard(title = { Text(say.openInBrowser) }, text = { Text(url) },
            confirmButton = { TextAction(say.open, { runCatching { uri.openUri(url) }; leaving = null }) }, dismissButton = { TextAction(say.cancel, { leaving = null }) })
    }
    val hint = LocalNav.current.artistHint(id.ifEmpty { name })
    if (hint == null) {
        LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ARTIST) }) { ready -> ArtistPage(ready.detail.artist, ready, null, actions, vm) { leaving = it } }
        return
    }
    val ui = (load as? Load.Ready)?.data
    ArtistPage(ui?.detail?.artist ?: hint, ui, (load as? Load.Failed)?.message, actions, vm) { leaving = it }
}

/** One shelf of an artist's page in full ("see all"): its releases as a grid, the size of a home row's. */
@Composable
fun ArtistReleasesScreen(id: String, group: Int, vm: ArtistViewModel = viewModel()) {
    val source = LocalNav.current.sourceOf("artist/${android.net.Uri.encode(id)}")
    LaunchedEffect(id) { vm.open(id, source) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ALBUMS) }) { ready ->
        val (title, albums) = remember(ready.detail) { groupsOf(ready.detail).getOrNull(group) } ?: return@LoadBox
        Column {
            LargeTitle(title)
            PrintGrid(onEnd = {}) {
                gridItems(albums, key = { it.rowKey }, contentType = { "album" }) { a ->
                    AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, { nav.album(a.id, a) }, Modifier.fillMaxWidth(), fill = true)
                }
            }
        }
    }
}

/** An artist's page: [ui] null while the detail is on the wire, [failed] when it did not come. */
@Composable
private fun ArtistPage(artist: Artist, ui: ArtistUi?, failed: String?, actions: ActionsViewModel, vm: ArtistViewModel, leave: (String) -> Unit) {
    val stars = LocalRules.current.stars
    val list = rememberSongListState(actions)
    val nav = LocalNav.current
    val arrival = rememberArrival(ui != null)
    val groups = remember(ui?.detail) { ui?.detail?.let(::groupsOf).orEmpty() }
    val similar = remember(ui?.info) { ui?.info?.similar?.let { dev.nori.music.ffi.library.similarArtists(it) }.orEmpty() }
    val topFrom = rememberOrigin(OriginKind.ARTIST_TOP, artist.id, artist.source)
    var allSongs by remember(artist.id) { mutableStateOf(false) }
    // "14 releases · 162 songs"; until the albums are read, the count the row that opened the page knew.
    val head = remember(ui?.detail, artist.albumCount) {
        val albums = ui?.detail?.albums
        if (albums != null) listOfNotNull(
            say.releases(albums.size).takeIf { albums.isNotEmpty() },
            ui.detail.releaseSongs?.toInt()?.takeIf { it > 0 }?.let(say::songs),
        ).joinToString(" · ").ifEmpty { ui.detail.songs.size.takeIf { it > 0 }?.let(say::songs).orEmpty() }
        else artist.albumCount?.takeIf { it > 0u }?.let { say.releases(it.toInt()) }.orEmpty()
    }
    val songs = rememberSealed(ui?.detail?.songs.orEmpty(), actions)
    val top = rememberSealed(ui?.top.orEmpty(), actions)
    val artistStarred = rememberSeal(dev.nori.music.data.StarKind.ARTIST, artist.key, artist.starred, actions)
    val cardMenu = LocalCardMenu.current
    HeroPage(
        coverUrl = vm.cover(artist.coverArt, CoverSize.FULL),
        coverStandIns = vm.coverStandIns(artist.coverArt, CoverSize.FULL),
        item = artist.id,
        onLongPress = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(artist)) },
        title = artist.name,
        titleSize = 32.sp,
        onPlay = ui?.let { ready ->
            if (vm is dev.nori.music.app.vm.DownloadedArtistViewModel) {
                { actions.play(ready.detail.songs, 0, from = ready.detail.queue.origin()) }
            } else {
                { actions.playArtist(ready.detail.artist) }
            }
        },
        onShuffle = ui?.let { ready ->
            if (vm is dev.nori.music.app.vm.DownloadedArtistViewModel) {
                { actions.shuffle(ready.detail.songs, ready.detail.queue.origin()) }
            } else {
                { actions.playArtist(ready.detail.artist, shuffle = true) }
            }
        },
        awaitingPlay = ui == null && failed == null,
        // Only a queue this page's Play or Shuffle started (all the artist's songs), not any song by them.
        queue = rememberPageQueue(
            rememberOrigin(if (vm is dev.nori.music.app.vm.DownloadedArtistViewModel) OriginKind.DOWNLOADS else OriginKind.ARTIST, artist.id, artist.source),
            ui?.detail?.queue,
        ),
        actions = {
            if (stars) FavoriteButton(artistStarred) { actions.starArtist(artist, !artistStarred) }
        },
        headLabel = head,
        headActions = { if (ui != null) PageActionGlyphs(PageKind.Artist, emptyList(), list.downloaded, actions, artist = artist) },
    ) {
        when {
            ui != null -> {
                ui.info?.biography?.let { bio ->
                    item(key = "bio", contentType = "bio") { Biography(remember(bio) { dev.nori.music.ffi.library.biography(bio) }, late(arrival)) }
                }
                if (ui.info?.lastFmUrl != null || ui.info?.musicBrainzId != null) item(key = "links", contentType = "links") {
                    Row(late(arrival).padding(horizontal = 12.dp)) {
                        ui.info?.lastFmUrl?.let { u -> TextAction("last.fm", { leave(u) }) }
                        ui.info?.musicBrainzId?.let { m -> TextAction("MusicBrainz", { leave(dev.nori.music.ffi.library.musicbrainzArtistUrl(m)) }) }
                    }
                }
                groups.forEachIndexed { n, (group, albums) ->
                    item(key = "group-$n", contentType = "shelf") {
                        Column(late(arrival)) {
                            SectionTitle(group, onMore = { nav.artistReleases(artist.id, n) })
                            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(albums.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                items(albums, key = { it.rowKey }) { a ->
                                    val open = if (vm is dev.nori.music.app.vm.DownloadedArtistViewModel) {
                                        { nav.downloadedAlbum(a.id, a) }
                                    } else {
                                        { nav.album(a.id, a) }
                                    }
                                    AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), PRINT, open, itemMotion())
                                }
                            }
                        }
                    }
                }
                // The songs the artist's provider lists on the page (YouTube Music's); a server lists none.
                if (ui.detail.songs.isNotEmpty()) {
                    val total = ui.detail.songs.size.toUInt()
                    val shown = dev.nori.music.ffi.library.songsShown(total, allSongs)
                    item(key = "songs", contentType = "title") { SectionTitle(say.songs, late(arrival)) }
                    songRows(
                        songs, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, keyPrefix = "songs", appear = true,
                        lines = ui.detail.songs.map(::albumYear), arrival = arrival, from = topFrom, rows = if (shown < total) (0u until shown).toList() else null,
                    )
                    if (shown < total) item(key = "songs-all", contentType = "more") {
                        TextAction(say.showAll, { allSongs = true }, Modifier.padding(horizontal = 8.dp))
                    }
                }
                if (ui.top.isNotEmpty()) {
                    item(key = "top", contentType = "title") { SectionTitle(say.topSongs, late(arrival)) }
                    // The top songs are a list of their own: played from a row they are not the page's Play.
                    songRows(
                        top, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, keyPrefix = "top", appear = true,
                        lines = ui.top.map(::albumYear), arrival = arrival, from = topFrom,
                    )
                }
                if (similar.isNotEmpty()) item(key = "similar", contentType = "similar") {
                    Column(late(arrival)) {
                        SectionTitle(say.similarArtists)
                        LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(similar.firstOrNull()?.id), contentPadding = edgePadding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            items(similar, key = { it.rowKey }) { a ->
                                val cardMenu = LocalCardMenu.current
                                Text(a.name, itemMotion().combinedClickable(onClick = { nav.artist(a.id, a) }, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(a)) }).padding(8.dp))
                            }
                        }
                    }
                }
            }
            failed != null -> item(key = "fail") { LoadFailed(failed) }
            else -> sketchItem(dev.nori.music.ffi.library.Reading.ARTIST)
        }
    }
}

@Composable
fun PlaylistScreen(
    id: String,
    actions: ActionsViewModel,
    vm: PlaylistViewModel = viewModel(),
    at: dev.nori.music.ffi.PlaylistAt = LocalNav.current.playlistAt("playlist/${android.net.Uri.encode(id)}"),
) {
    LaunchedEffect(id, at) { vm.open(id, at) }
    val load by vm.ui.collectAsStateWithLifecycle()
    var filter by remember { mutableStateOf("") }
    val detail = (load as? Load.Ready)?.data
    val hint = LocalNav.current.playlistHint(id)
    if (hint == null) {
        LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.PLAYLIST) }) { d -> PlaylistPage(id, d.playlist, d, null, actions, vm, filter, { filter = it }) }
        return
    }
    PlaylistPage(id, detail?.playlist ?: hint, detail, (load as? Load.Failed)?.message, actions, vm, filter, { filter = it })
}

/** A playlist's page: [detail] null while the songs are on the wire, [failed] when they did not come. */
@Composable
private fun PlaylistPage(
    id: String,
    playlist: dev.nori.music.ffi.model.Playlist,
    detail: PlaylistDetail?,
    failed: String?,
    actions: ActionsViewModel,
    vm: PlaylistViewModel,
    filter: String,
    onFilter: (String) -> Unit,
) {
    val settings: SettingsViewModel = viewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    val arrival = rememberArrival(detail != null)
    val head = remember(detail, playlist) {
        // Filling, as many as its source says, its length still unknown.
        val count = detail?.total?.toInt() ?: playlist.songCount?.toInt() ?: 0
        val seconds = if (detail?.filling == true) 0L else detail?.seconds?.toLong() ?: playlist.duration.toLong()
        if (count > 0) say.listCaption(count, seconds) else ""
    }
    val shown = rememberMatching(detail?.songs.orEmpty(), filter)
    val from = rememberOrigin(OriginKind.PLAYLIST, id, playlist.source)
    val whole = rememberPageWhole(detail?.songs.orEmpty(), list.downloaded)
    val keys = rememberRowKeys(detail?.songs.orEmpty())
    val sealed = rememberSealed(detail?.songs.orEmpty(), actions)
    val cardMenu = LocalCardMenu.current
    HeroPage(
        coverUrl = vm.cover(playlist.coverArt, CoverSize.FULL),
        coverStandIns = vm.coverStandIns(playlist.coverArt, CoverSize.FULL),
        item = playlist.id,
        onLongPress = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(playlist)) },
        title = playlist.name,
        // The page's own description: the card that opened it may carry another line there (a provider's, who made it).
        subtitle = remember(detail?.playlist?.comment, prefs.playlistNotes) { dev.nori.music.ffi.library.playlistDescription(detail?.playlist?.comment, prefs.playlistNotes) },
        subtitleAwaited = detail == null && failed == null && remember { dev.nori.music.ffi.library.headLineAwaited(dev.nori.music.ffi.library.Reading.PLAYLIST) },
        onPlay = detail?.let { d -> { actions.play(d.songs, from = from) } },
        onShuffle = detail?.let { d -> { actions.shuffle(d.songs, from) } },
        awaitingPlay = detail == null && failed == null,
        // Its own queue only: a song it shares with another playlist playing from there leaves it alone.
        queue = rememberPageQueue(from, detail?.queue),
        actions = {
            // Someone else's playlist its source can save to the account's library (a plugin's): the heart saves it there.
            val record = detail?.playlist?.starred ?: playlist.starred
            if (record != null) {
                val saved = rememberSeal(dev.nori.music.data.StarKind.PLAYLIST, playlist.key, record, actions)
                FavoriteButton(saved) { actions.savePlaylist(playlist, !saved) }
            } else {
                val pinned = remember(prefs.pinnedPlaylists, prefs.activeServerId, playlist) { dev.nori.music.ffi.library.playlistPinned(prefs.pinnedPlaylists, playlist, dev.nori.music.ffi.settings.serverDb(prefs.activeServerId)) }
                // Kept on this phone (the server cannot star a playlist); the home page's shelf of them is the account's.
                if (LocalRules.current.account) FavoriteButton(pinned) { settings.pin(playlist, !pinned) }
            }
        },
        headLabel = head,
        headActions = {
            // Kept downloaded as it changes where a source of the profile keeps it, as the core keeps playlists (`download_playlist`).
            val nav = LocalNav.current
            PageActionGlyphs(
                PageKind.Playlist(imported = detail?.imported == true), detail?.songs.orEmpty(), list.downloaded, actions, playlistId = id.takeIf { !playlist.mixed },
                // nori's own playlists live on this phone: no server makes them a link.
                share = if (playlist.mixed) null else dev.nori.music.app.vm.ShareItem(
                    dev.nori.music.ffi.ShareKind.PLAYLIST, dev.nori.music.ffi.model.ItemKey(playlist.source, id), playlist.name, playlist.owner.orEmpty(), vm.cover(playlist.coverArt, CoverSize.ROW),
                ),
                own = { if (it == PageAction.Update) ({ actions.syncImported(detail?.playlist ?: playlist, nav::playlistImport) }) else null },
            )
        },
    ) {
        when {
            detail != null -> {
                item(key = "filter", contentType = "filter") { Box(Modifier.arriving(arrival)) { FilterField(detail.songs.size, filter, onFilter) } }
                // A row each: a playlist of a thousand songs composes the dozen on screen, not all of them.
                songRows(
                    sealed, actions, list,
                    cover = { vm.cover(it.coverArt, CoverSize.ROW) }, rows = shown, arrival = arrival, from = from,
                    pageWhole = whole, edits = { at -> actions.rowEdits(playlist, detail.songs, at) }, keys = keys,
                )
                if (detail.filling) item(key = "filling", contentType = "filling") { MoreSongsComing(Modifier.animateItem()) }
            }
            failed != null -> item(key = "fail") { LoadFailed(failed) }
            else -> sketchItem(dev.nori.music.ffi.library.Reading.PLAYLIST)
        }
    }
}

@Composable
fun GenreScreen(name: String, actions: ActionsViewModel, vm: GenreViewModel = viewModel()) {
    LaunchedEffect(name) { vm.open(name, source = null) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    val from = rememberOrigin(OriginKind.GENRE, name)
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.MIX) }) { page ->
        val whole = rememberPageWhole(page.songs, list.downloaded)
        val sealed = rememberSealed(page.songs, actions)
        SongListPage(
            name, page.songs, list.downloaded, from, actions,
            coverUrl = vm.cover(page.coverArt, CoverSize.FULL), coverStandIns = vm.coverStandIns(page.coverArt, CoverSize.FULL),
            // As a mix's page has it: keep the genre's songs on the account as a playlist.
            afterPlay = { if (LocalRules.current.playlists && page.songs.isNotEmpty()) GlyphButton(Iconoir.PlusCircle, say.saveAsPlaylist) { actions.saveAsPlaylist(name, page.songs) } },
        ) {
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = from, pageWhole = whole)
        }
    }
}

/** One level of the folder tree: subfolders first, then the songs in it. Folder actions live on long press. */
@Composable
fun FolderScreen(id: String, source: String?, actions: ActionsViewModel, vm: FolderViewModel = viewModel()) {
    LaunchedEffect(id, source) { vm.open(id, source) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    val nav = LocalNav.current
    val cardMenu = LocalCardMenu.current
    val from = rememberOrigin(OriginKind.FOLDER, id, source)
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.SONGS) }) { d ->
        val whole = rememberPageWhole(d.songs, list.downloaded)
        val sealed = rememberSealed(d.songs, actions)
        val selfFolder = remember(d.id, d.name, source) { Artist(d.id, d.name, null, source, 0u, false, false) }
        HeroPage(
            coverUrl = null,
            title = remember(d.name) { say.folderTitle(d.name) },
            onLongPress = { cardMenu(dev.nori.music.app.vm.CardItem.OfFolder(selfFolder)) },
            headLabel = remember(d) { say.folderCaption(d.folders.size, d.songs.size, d.songs.sumOf { it.duration.toLong() }) },
        ) {
            items(d.folders, key = { "f-${it.source.orEmpty()}-${it.id}" }) { f ->
                NavRow(
                    remember(f.name) { say.folderTitle(f.name) },
                    { nav.folder(f.id, f.source) },
                    leading = { Icon(Iconoir.Folder, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) },
                    chevron = true,
                    onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfFolder(f)) },
                )
            }
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = from, pageWhole = whole)
        }
    }
}
