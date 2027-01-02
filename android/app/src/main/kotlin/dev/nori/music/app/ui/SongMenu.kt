package dev.nori.music.app.ui

import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.data.key
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.draw.alpha
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.launch
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.CardItem
import dev.nori.music.ffi.lyrics.LyricsNow
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.model.Playlist
import dev.nori.music.ffi.library.SongAction
import dev.nori.music.ffi.library.SongMenuItem
import dev.nori.music.ffi.library.SongMenuPlace
import dev.nori.music.ffi.model.Song

/**
 * One line of a sheet. The icon is what keeps a column of these from reading as a wall of text, so
 * every row of the song menu carries one; the sleep timer's own numbers are a list of values rather
 * than a list of actions, and they are left plain.
 */
@Composable
private fun Item(text: String, icon: ImageVector? = null, enabled: Boolean = true, divider: Boolean = true, onClick: () -> Unit) {
    // Not offered now (the core's `SongMenuItem::enabled`): there, greyed, and a tap does nothing.
    GroupRow(text, if (enabled) onClick else null, Modifier.alpha(if (enabled) 1f else 0.38f), icon = icon, divider = divider, minHeight = SHEET_ROW)
}

/** What a song's menu shows: its sheet, or one of what comes up over it. */
private enum class MenuStage { MENU, PLAYLIST, DETAILS, SLEEP, LYRICS }

/**
 * Only the player's menu has sleep and lyrics: they belong to the evening, not to a song in a list.
 * [Row.page] is the album or artist page it was opened on, which it does not offer to go to; a playlist
 * row can offer removal at its original position.
 */
sealed interface SongTarget {
    val song: Song
    data class Row(override val song: Song, val page: dev.nori.music.ffi.model.PageOrigin?, val remove: dev.nori.music.app.vm.RemoveFromPlaylist?) : SongTarget
    data class Player(override val song: Song) : SongTarget
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SongMenu(target: SongTarget?, actions: ActionsViewModel, player: dev.nori.music.app.vm.PlayerViewModel, onDismiss: () -> Unit) {
    val song = target?.song
    val playing = target as? SongTarget.Player
    // Which of the menu's stages is up, fresh each time the menu opens. The sheet slides down as the
    // sleep choices, the details or the playlist picker come up over it, and each of those leaves with
    // the menu when it is done.
    val open = song != null
    var stage by rememberKept(open) { MenuStage.MENU }
    val downloads by actions.downloads.collectAsState()
    var shown by remember { mutableStateOf<Song?>(null) }
    LaunchedEffect(song, downloads.doneCount) {
        if (song != null) shown = actions.songShown(song)
    }
    NoriSheet(playing?.takeIf { stage == MenuStage.SLEEP }, onDismiss) { SleepChoices(player, onDismiss) }
    NoriSheet(playing?.takeIf { stage == MenuStage.LYRICS }, onDismiss) { LyricsSheet(player, it.song.key) }
    NoriSheet(song?.takeIf { stage == MenuStage.DETAILS }, onDismiss) { s -> TrackInfo(shown?.takeIf { it.key == s.key } ?: s, actions, onDismiss) }
    NoriSheet(song?.takeIf { stage == MenuStage.PLAYLIST }, onDismiss) { s -> PlaylistPicker(listOf(s), actions, onDismiss) }

    // A sheet with a half-open stage swallows the first back gesture to collapse itself, which reads
    // as the menu refusing to close. There is only ever one stage here, so back always dismisses.
    NoriSheet(target?.takeIf { stage == MenuStage.MENU }, onDismiss) { shownTarget ->
        val song = shownTarget.song
        val fromPlayer = shownTarget is SongTarget.Player
        val row = shownTarget as? SongTarget.Row
        val page = row?.page
        // No stretch past the ends and no lift, here or in the other sheets: a menu that fits moved under every swipe.
        Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
            // What the menu offers, in what order and where, is the core's (`menus::song_menu`); the words are
            // this app's (`Say.songAction`), made once when the menu opens.
            // The player's song as the player's seal shows it (its record is the queue's); any other as the core has it.
            val asked = rememberSeal(dev.nori.music.ffi.model.Starrable.SONG, song.key, song.starred, actions)
            val starred = if (fromPlayer) player.seal.collectAsState().value?.takeIf { it.song == song.key }?.sealed ?: asked else asked
            val download = when (song.key) {
                in downloads.doneIds -> dev.nori.music.ffi.library.SongDownload.DONE
                in downloads.pendingIds -> dev.nori.music.ffi.library.SongDownload.PENDING
                else -> dev.nori.music.ffi.library.SongDownload.NONE
            }
            val rules = LocalRules.current
            val nav = LocalNav.current
            val lyrics = fromPlayer && player.lyrics.collectAsState().value.now.shownFor(song.key) != null
            var excluded by remember(song.id) { mutableStateOf(false) }
            LaunchedEffect(song.id) { excluded = runCatching { actions.excludedFromMixes(song) }.getOrDefault(false) }
            val original = if (!fromPlayer) null else androidx.compose.runtime.key(song.key) {
                remember { actions.originalAction(song.key) }.collectAsState(null).value
            }
            val items = remember(song, starred, excluded, download, fromPlayer, lyrics, rules, page, original) {
                val menu = dev.nori.music.ffi.library.songMenu(song, starred, excluded, download, fromPlayer, lyrics, rules.stars, rules.account, rules.shares, rules.playlists, rules.downloads, rules.radio, rules.asks, page)
                if (original != null) dev.nori.music.ffi.library.offerOriginal(menu) else menu
            }
            val byPlace = remember(items) { items.groupBy { it.place } }
            @Composable fun entry(item: SongMenuItem, divider: Boolean = false) {
                val label = remember(item.action, say) { say.songAction(item.action) }
                when (val a = item.action) {
                    is SongAction.Favourite -> SheetGlyph(if (a.on) Kanji.Seal else Kanji.Sealed, label, lit = !a.on) { actions.star(song, a.on) }
                    SongAction.Details -> SheetGlyph(Iconoir.InfoCircle, label) { stage = MenuStage.DETAILS }
                    SongAction.RemoveDownload -> SheetGlyph(Iconoir.Trash, label, quiet = true) { actions.undownload(listOf(song)); onDismiss() }
                    SongAction.StopDownload -> SheetGlyph(Iconoir.Xmark, label, quiet = true) { actions.cancelDownloads(listOf(song)); onDismiss() }
                    SongAction.Download -> SheetGlyph(Iconoir.Download, label, quiet = true) { actions.download(listOf(song)); onDismiss() }
                    SongAction.Share -> SheetGlyph(Iconoir.ShareIos, label, quiet = true) {
                        actions.askShare(dev.nori.music.app.vm.ShareItem(dev.nori.music.ffi.ShareKind.SONG, song.key, song.title, song.artist, actions.cover(song.coverArt, CoverSize.ROW)))
                        onDismiss()
                    }
                    SongAction.PlayOriginal -> Item(label, Iconoir.Play, divider = divider) { original?.invoke(); onDismiss() }
                    SongAction.PlayNext -> Item(label, Iconoir.PlaylistPlay, divider = divider) { actions.playNext(listOf(song)); onDismiss() }
                    SongAction.AddToQueue -> Item(label, Iconoir.Playlist, divider = divider) { actions.enqueue(listOf(song)); onDismiss() }
                    SongAction.AddToPlaylist -> Item(label, Iconoir.PlusCircle, divider = divider) { stage = MenuStage.PLAYLIST }
                    // Stays open: the line turns to say the other way.
                    is SongAction.ExcludeFromMixes -> Item(label, Iconoir.Prohibition, divider = divider) { actions.excludeFromMixes(song, a.on); excluded = a.on }
                    SongAction.Lyrics -> Item(label, Iconoir.QuoteMessage, enabled = item.enabled, divider = divider) { stage = MenuStage.LYRICS }
                    SongAction.SleepTimer -> Item(label, Iconoir.HalfMoon, divider = divider) { stage = MenuStage.SLEEP }
                    SongAction.Radio -> Item(label, Iconoir.Sparks, divider = divider) { actions.startRadio(song); onDismiss() }
                    SongAction.AddToLibrary -> Item(label, Iconoir.FolderPlus, divider = divider) { actions.addToLibrary(song.key); onDismiss() }
                    is SongAction.GoToAlbum, is SongAction.GoToArtist -> Unit // Linked by SongNames.
                }
            }
            val names = remember(items) { byPlace[SongMenuPlace.NAMES].orEmpty().map { it.action } }
            SheetHead(actions.cover(song.coverArt, CoverSize.ROW), song.title, "", trailing = { byPlace[SongMenuPlace.TITLE]?.forEach { entry(it) } }) {
                SongNames(song, names) { a ->
                    when (a) {
                        is SongAction.GoToAlbum -> nav.album(a.id, song.albumHint(), song.source)
                        // The song's own cover stands in for a lone artist's until their page has one.
                        is SongAction.GoToArtist -> nav.artist(a.id, song.artistHint(a.id, a.name))
                        else -> Unit
                    }
                    onDismiss()
                }
            }
            HeadLine()
            // The album page's way of saying it, in its own case: "FLAC 16/44.1", "MP3 320 kbps".
            val qualitySong = shown?.takeIf { it.key == song.key } ?: song
            val quality = remember(qualitySong, say) { say.quality(qualitySong) }.orEmpty()
            val glyphs = byPlace[SongMenuPlace.GLYPHS].orEmpty()
            // A station not playing has neither.
            if (quality.isNotEmpty() || glyphs.isNotEmpty()) Row(Modifier.fillMaxWidth().heightIn(min = 40.dp).padding(start = SHEET_INSET, end = SHEET_GLYPH_END), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                Text(
                    quality, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                )
                glyphs.forEach { entry(it) }
            }
            // What is done with the song, then what opens more or switches a state (a jam guest's menu has
            // neither): a menu shows everything.
            val groups = remember(items) { byPlace[SongMenuPlace.LINE].orEmpty().groupBy { it.more } }
            for (group in groups.values) {
                SheetGroup { group.forEachIndexed { k, item -> entry(item, divider = k < group.lastIndex) } }
            }
            if (row?.remove != null) SheetGroup {
                Item(say.removeFromPlaylist, Iconoir.Xmark, divider = false) { row.remove(); onDismiss() }
            }
            PluginItems(actions, dev.nori.music.ffi.plugins.ItemKind.SONG, dev.nori.music.ffi.plugins.Items.Songs(listOf(song)), onDismiss)
        }
    }
}

/** A glyph of the song menu, in the columns the title's and the line under it share; drawn the size of a line's icon. */
@Composable
private fun SheetGlyph(
    icon: ImageVector, description: String, modifier: Modifier = Modifier,
    enabled: Boolean = true, lit: Boolean = false, quiet: Boolean = false, onClick: () -> Unit,
) = GlyphButton(icon, description, modifier.size(SHEET_GLYPH), enabled = enabled, lit = lit, quiet = quiet, iconSize = SHEET_GLYPH_ICON, onClick = onClick)

/** What this song says of its album, for the head of the album's page until that is read. */
internal fun Song.albumHint(): dev.nori.music.ffi.model.Album? = albumId?.let { id ->
    dev.nori.music.ffi.model.Album(
        id = id, name = album, artist = "", artistId = null, coverArt = coverArt, songCount = 0u, duration = 0u, year = year, genre = null, starred = false,
        isExternal = isExternal, releaseTypes = emptyList(), isCompilation = false, userRating = 0u, playCount = 0u, created = null,
        explicitStatus = dev.nori.music.ffi.model.ExplicitStatus.UNMARKED, musicBrainzId = null, source = source,
    )
}

/** The same of the artist [id] named [name]. The song's cover stands in for a lone artist's until the page has one. */
internal fun Song.artistHint(id: String, name: String): Artist =
    Artist(id, name, coverArt.takeIf { artists.size <= 1 }, null, 0u, false, isExternal = false, source = source)

/**
 * The song's artists, then its album: each name in [names] in ink, opening its page through [open]; what
 * stands between them, and a name of the page the menu is on, stays quiet.
 */
@Composable
private fun SongNames(song: Song, names: List<SongAction>, open: (SongAction) -> Unit) {
    val ink = MaterialTheme.colorScheme.onSurface
    val quiet = MaterialTheme.colorScheme.onSurfaceVariant
    val link = androidx.compose.ui.text.TextLinkStyles(androidx.compose.ui.text.SpanStyle(color = ink, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium))
    val style = MaterialTheme.typography.bodySmall.copy(color = quiet)
    val artists = remember(song) { dev.nori.music.ffi.library.artistPieces(song) }
    val line = androidx.compose.ui.text.buildAnnotatedString {
        artists.forEachIndexed { i, piece ->
            if (i > 0 && piece.id != null && artists[i - 1].id != null) append(", ")
            val go = names.firstOrNull { it is SongAction.GoToArtist && it.id == piece.id }
            if (go == null) append(piece.text)
            else withLink(androidx.compose.ui.text.LinkAnnotation.Clickable(piece.text, link) { open(go) }) { append(piece.text) }
        }
    }
    // As many lines as the names take: one cut off could not be opened.
    if (line.isNotEmpty()) Text(line, style = style)
    val album = names.firstOrNull { it is SongAction.GoToAlbum }
    // A link, not a clickable: a clickable's touch area would reach up over the line above.
    val albumLine = androidx.compose.ui.text.buildAnnotatedString {
        if (album == null) append(song.album)
        else withLink(androidx.compose.ui.text.LinkAnnotation.Clickable(song.album, androidx.compose.ui.text.TextLinkStyles(androidx.compose.ui.text.SpanStyle(color = ink))) { open(album) }) { append(song.album) }
    }
    if (albumLine.isNotEmpty()) Text(albumLine, style = style, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
}

@Composable
private fun PlaylistEditor(p: Playlist, actions: ActionsViewModel, close: () -> Unit) {
    var name by rememberKept { p.name }
    var allowed by remember { mutableStateOf(false) }
    var picture by rememberKept<Pair<ByteArray, android.graphics.Bitmap>?> { null }
    var busy by remember { mutableStateOf(false) }
    var problem by rememberKept<String?> { null }
    val scope = rememberCoroutineScope()
    LaunchedEffect(p) { allowed = actions.coverAllowed(p) }
    val picker = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.GetContent()) { uri ->
        if (uri != null) scope.launch {
            busy = true
            problem = null
            try {
                picture = actions.playlistPicture(uri)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                problem = say.pictureError(e as? dev.nori.music.ffi.covers.PictureException ?: dev.nori.music.ffi.covers.PictureException.Unreadable())
            } finally {
                busy = false
            }
        }
    }
    val ready = !busy && name.isNotBlank() && (name.trim() != p.name || picture != null)
    val save: () -> Unit = {
        if (ready) {
            busy = true
            scope.launch {
                actions.editPlaylist(p, name, picture?.first, close).join()
                busy = false
            }
        }
    }
    AlertCard(
        title = { Text(say.editPlaylist) },
        text = {
            Column(verticalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(12.dp)) {
                Row(Modifier.fillMaxWidth().clickable(enabled = allowed && !busy) { picker.launchPicker("image/*") },
                    verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    val preview = picture?.second
                    if (preview == null) Cover(actions.cover(p.coverArt, CoverSize.CARD), 72.dp, glyph = Iconoir.Playlist)
                    else androidx.compose.foundation.Image(preview.asImageBitmap(), null, Modifier.size(72.dp).clip(androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover)))
                    if (allowed) Text(say.choosePicture, Modifier.padding(start = 12.dp), style = MaterialTheme.typography.labelLarge)
                }
                FormField(name, { name = it }, Modifier.fillMaxWidth().testTag("rename"), placeholder = { Text(say.playlistName) }, singleLine = true, autofocus = true, onDone = save)
                problem?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
            }
        },
        confirmButton = { TextAction(say.save, save, enabled = ready) },
        dismissButton = { TextAction(say.cancel, close, enabled = !busy) },
    )
}

/**
 * An album's, playlist's, artist's or mix's card menu: play it, play it next, add it to the queue, and edit or
 * delete a playlist of the account's own. A jam guest only asks.
 */
@Composable
fun CardMenu(card: CardItem?, actions: ActionsViewModel, onDismiss: () -> Unit) {
    var deleting by rememberKept<dev.nori.music.ffi.model.Playlist?> { null }
    var editing by rememberKept<Playlist?> { null }
    DeleteQuestion(deleting, { it.name }, { actions.deletePlaylist(it) }, { deleting = null })
    NoriDialog(editing, { editing = null }) { p -> PlaylistEditor(p, actions) { editing = null } }
    var picking by rememberKept(card) { false }
    NoriSheet(card?.takeIf { picking && (it is CardItem.OfAlbum || it is CardItem.OfFolder) }, onDismiss) { target ->
        var songs by rememberKept<List<Song>?>(target) { null }
        LaunchedEffect(target) { songs = actions.songsForPlaylist(target) ?: return@LaunchedEffect onDismiss() }
        songs?.let { PlaylistPicker(it, actions, onDismiss) } ?: LoadingDots(Modifier.fillMaxWidth().padding(vertical = 16.dp).wrapContentWidth())
    }
    NoriSheet(card?.takeUnless { picking }, onDismiss) { card ->
        val (title, line, art) = when (card) {
            is CardItem.OfAlbum -> Triple(card.album.name, card.album.subtitle, card.album.coverArt)
            is CardItem.OfPlaylist -> Triple(card.playlist.name, card.playlist.owner.orEmpty(), card.playlist.coverArt)
            is CardItem.OfArtist -> Triple(card.artist.name, card.artist.albumCount?.takeIf { it > 0u }?.let { say.albums(it.toInt()) }.orEmpty(), card.artist.coverArt)
            is CardItem.OfMix -> Triple(card.mix.title, "", null)
            is CardItem.OfFolder -> Triple(say.folderTitle(card.folder.name), "", null)
        }
        Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
            SheetHead(
                if (card is CardItem.OfMix) card.mix.covers.firstOrNull() else actions.cover(art, CoverSize.ROW),
                title,
                line,
                round = card is CardItem.OfArtist,
                glyph = when (card) {
                    is CardItem.OfArtist -> Iconoir.User
                    is CardItem.OfPlaylist -> Iconoir.Playlist
                    else -> Iconoir.MusicNote
                },
                leading = if (card is CardItem.OfFolder) ({
                    Box(
                        Modifier.size(44.dp).clip(androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover))
                            .background(MaterialTheme.colorScheme.surfaceVariant),
                        androidx.compose.ui.Alignment.Center,
                    ) {
                        Icon(Iconoir.Folder, null, Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }) else null,
            )
            SheetGroup {
                if (!LocalRules.current.asks) {
                    Item(say.play, Iconoir.Play) { actions.play(card); onDismiss() }
                    if (card is CardItem.OfFolder) Item(say.shuffle, Iconoir.Shuffle) { actions.shuffle(card); onDismiss() }
                }
                Item(say.menuPlayNext, Iconoir.PlaylistPlay) { actions.queue(card, next = true); onDismiss() }
                val toPlaylist = (card is CardItem.OfAlbum || card is CardItem.OfFolder) && LocalRules.current.playlists
                val download = card is CardItem.OfFolder && LocalRules.current.downloads
                Item(say.addToQueue, Iconoir.Playlist, divider = toPlaylist || download) { actions.queue(card, next = false); onDismiss() }
                if (toPlaylist) Item(say.addToPlaylist, Iconoir.PlusCircle, divider = download) { picking = true }
                if (download) Item(say.downloadAll, Iconoir.Download, divider = false) { actions.download(card); onDismiss() }
            }
            if (card is CardItem.OfPlaylist && actions.editable(card.playlist)) SheetGroup {
                Item(say.editPlaylist, Iconoir.EditPencil) { editing = card.playlist; onDismiss() }
                Item(say.delete, Iconoir.Trash, divider = false) { deleting = card.playlist; onDismiss() }
            }
            when (card) {
                is CardItem.OfAlbum -> PluginItems(actions, dev.nori.music.ffi.plugins.ItemKind.ALBUM, dev.nori.music.ffi.plugins.Items.Albums(listOf(card.album)), onDismiss)
                is CardItem.OfPlaylist -> PluginItems(actions, dev.nori.music.ffi.plugins.ItemKind.PLAYLIST, dev.nori.music.ffi.plugins.Items.Playlists(listOf(card.playlist)), onDismiss)
                is CardItem.OfArtist -> PluginItems(actions, dev.nori.music.ffi.plugins.ItemKind.ARTIST, dev.nori.music.ffi.plugins.Items.Artists(listOf(card.artist)), onDismiss)
                is CardItem.OfMix, is CardItem.OfFolder -> {}
            }
        }
    }
}

/** The actions plugins add to [kind]'s menu, after nori's own, each run on [items]; read before the menu opened. */
@Composable
private fun PluginItems(actions: ActionsViewModel, kind: dev.nori.music.ffi.plugins.ItemKind, items: dev.nori.music.ffi.plugins.Items, onDismiss: () -> Unit) {
    val menus by actions.pluginMenus.collectAsState()
    val rules = LocalRules.current
    val entries = menus[kind].orEmpty().filter { dev.nori.music.ffi.plugins.menuEntryShown(it, items, rules.subsonic) }
    if (entries.isNotEmpty()) SheetGroup {
        entries.forEachIndexed { i, e ->
            val divider = i < entries.lastIndex
            if (e.scale > 0u) {
                PluginScaleRow(e, items, actions, divider)
            } else {
                Item(e.label, pluginGlyph(e.glyph), divider = divider) { actions.runPluginMenu(e, items); onDismiss() }
            }
        }
    }
}

/** One inline scale row added by a plugin (1..N steps, tapping the active step clears to 0). Stays open. */
@Composable
private fun PluginScaleRow(
    entry: dev.nori.music.ffi.plugins.MenuEntry,
    items: dev.nori.music.ffi.plugins.Items,
    actions: ActionsViewModel,
    divider: Boolean,
) {
    val (itemId, listed) = when (items) {
        is dev.nori.music.ffi.plugins.Items.Songs -> items.v1.firstOrNull()?.let { it.id to it.userRating } ?: ("" to 0u.toUByte())
        is dev.nori.music.ffi.plugins.Items.Albums -> items.v1.firstOrNull()?.let { it.id to it.userRating } ?: ("" to 0u.toUByte())
        else -> "" to 0u.toUByte()
    }
    val steps = entry.scale.toInt().coerceIn(1, 5)
    var value by remember(itemId, entry.plugin, entry.action) {
        mutableIntStateOf(if (itemId.isNotEmpty()) actions.itemRating(itemId, listed) else 0)
    }
    val scheme = MaterialTheme.colorScheme
    GroupRow(
        entry.label,
        icon = Iconoir.Star,
        divider = divider,
        minHeight = SHEET_ROW,
        trailing = {
            Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                for (n in 1..steps) {
                    val lit = n <= value
                    Box(
                        Modifier.size(34.dp).clip(PillShape).clickable {
                            val next = if (n == value) 0 else n
                            value = next
                            actions.runPluginMenu(entry.copy(action = "${entry.action}:$next"), items) {
                                if (itemId.isNotEmpty()) value = actions.itemRating(itemId, listed)
                            }
                        },
                        contentAlignment = androidx.compose.ui.Alignment.Center,
                    ) {
                        Icon(
                            if (lit) Iconoir.StarSolid else Iconoir.Star,
                            "${entry.label} $n",
                            Modifier.size(18.dp),
                            tint = if (lit) scheme.onSurface else scheme.onSurface.copy(alpha = 0.22f),
                        )
                    }
                }
            }
        },
    )
}

/**
 * Upward drags and flings the sheet's lines had no use for, kept from the sheet: an open sheet otherwise
 * lifts under them and springs back. Downward ones still reach it, so a swipe down closes it.
 */
internal val KeepUpwardDrags = object : androidx.compose.ui.input.nestedscroll.NestedScrollConnection {
    override fun onPostScroll(consumed: androidx.compose.ui.geometry.Offset, available: androidx.compose.ui.geometry.Offset, source: androidx.compose.ui.input.nestedscroll.NestedScrollSource) =
        androidx.compose.ui.geometry.Offset(0f, available.y.coerceAtMost(0f))
    override suspend fun onPostFling(consumed: androidx.compose.ui.unit.Velocity, available: androidx.compose.ui.unit.Velocity) =
        androidx.compose.ui.unit.Velocity(0f, available.y.coerceAtMost(0f))
}

/** The song or record a menu is about, right under the sheet's handle: its cover, its name, a line, [more], and [trailing] at the right. */
@Composable
private fun SheetHead(cover: String?, title: String, line: String, round: Boolean = false, glyph: androidx.compose.ui.graphics.vector.ImageVector = Iconoir.MusicNote, leading: (@Composable () -> Unit)? = null, trailing: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit = {}, more: @Composable () -> Unit = {}) {
    Row(Modifier.fillMaxWidth().padding(start = SHEET_INSET, end = SHEET_GLYPH_END, bottom = 8.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        if (leading != null) leading() else Cover(cover, 44.dp, radius = if (round) 22.dp else Radius.cover, glyph = glyph)
        Column(Modifier.weight(1f).padding(start = 12.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            if (line.isNotEmpty()) Text(line, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            more()
        }
        trailing()
    }
}

/** A sheet's lines that belong together, on a card of their own as the library's groups sit on its page. */
@Composable
private fun SheetGroup(content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) = GroupCard(content = content)

/** The hairline under a sheet's head (the song or record), as wide as the cards under it. */
@Composable
private fun HeadLine() = Box(Modifier.padding(horizontal = SHEET_SIDE)) { Hairline(startIndent = 0.dp, endIndent = 0.dp) }

private fun LyricsNow.shownFor(key: ItemKey): LyricsNow.Shown? =
    (this as? LyricsNow.Shown)?.takeIf { it.song == key && it.pick.lyrics.lines.isNotEmpty() }

/**
 * The playing song's lyrics: where they came from, how finely they are timed, who set their timing and
 * by how much (the core's `LyricsTiming`), and a step earlier or later, kept for these words.
 */
@Composable
private fun LyricsSheet(player: dev.nori.music.app.vm.PlayerViewModel, id: ItemKey) {
    val display = player.lyrics.collectAsState().value
    val shown = display.now.shownFor(id) ?: return
    val lyrics = shown.pick.lyrics
    val source = shown.pick.origin
    val pluginNames by player.pluginNames.collectAsState()
    Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(say.lyrics)
        SheetGroup {
            GroupRow(
                remember(source, lyrics.synced, lyrics.wordTimed, pluginNames, say) { say.lyricsSource(source, lyrics.synced, lyrics.wordTimed, pluginNames) },
                subtitle = if (lyrics.synced) remember(lyrics.timing, say) { say.lyricsTiming(lyrics.timing) } else null,
                minHeight = SHEET_ROW, divider = lyrics.synced,
            )
            // The value in a slot of its own width, so − and + stay put as it changes.
            if (lyrics.synced) GroupRow(say.lyricsOffset, minHeight = SHEET_ROW, divider = false, trailing = {
                SheetGlyph(Iconoir.Minus, say.later) { display.nudge(-1) }
                Text(
                    say.lyricsShift(dev.nori.music.ffi.lyrics.lyricsOffsetMs(lyrics.timing)),
                    Modifier.widthIn(min = 76.dp), style = MaterialTheme.typography.titleMedium,
                    textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                )
                SheetGlyph(Iconoir.Plus, say.lyricsEarlier) { display.nudge(1) }
            })
        }
        if (lyrics.synced && lyrics.timing is dev.nori.music.ffi.model.LyricsTiming.Yours) SheetGroup {
            Item(say.reset, Iconoir.Refresh, divider = false) { display.nudge(0) }
        }
    }
}

/** The sleep choices on their own sheet, so the song's menu is not buried under eleven of them. */
@Composable
private fun SleepChoices(player: dev.nori.music.app.vm.PlayerViewModel, onDone: () -> Unit) {
    val state by player.state.collectAsState()
    Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(say.sleepTimer)
        val running = state.sleep !is dev.nori.music.ffi.queue.Sleep.Off
        // The choices are the core's (`menus::sleep_choices`); "Off" is all zeros.
        val elsewhere = state.playingOn != null
        val choices = remember(running, elsewhere) { dev.nori.music.ffi.library.sleepChoices(running, elsewhere) }
        val words = remember(choices, say) { choices.map(say::sleepChoice) }
        SheetGroup {
            choices.forEachIndexed { n, c -> Item(words[n], divider = n < choices.lastIndex) { player.sleep(c.minutes.toInt(), c.endOfTrack, c.songs.toInt()); onDone() } }
        }
    }
}

/**
 * Search the playlists that can take [songs], or use the search as the name of a new one.
 * A playlist that already has them all is checked and takes nothing.
 */
@Composable
fun PlaylistPicker(songs: List<Song>, actions: ActionsViewModel, onDone: () -> Unit) {
    var choices by rememberKept<List<dev.nori.music.ffi.library.PlaylistChoice>?>(songs) { null }
    var naming by rememberKept { false }
    var name by rememberKept { "" }
    var query by rememberKept { "" }
    val version by actions.playlistsVersion.collectAsStateWithLifecycle()
    LaunchedEffect(songs, version, naming) {
        if (!naming) choices = actions.playlistChoices(songs) ?: return@LaunchedEffect onDone()
    }
    val create = { if (name.isNotBlank()) { actions.addToNewPlaylist(name.trim(), songs); onDone() } }
    val list = rememberLazyListState()
    Column(Modifier.nestedScroll(KeepUpwardDrags).windowInsetsPadding(gestureBarRoom).imePadding()) {
        SheetTitle(if (naming) say.newPlaylist else say.addToPlaylist)
        SheetGroup {
            Row(Modifier.fillMaxWidth(), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                if (!naming) Icon(Iconoir.Search, null, Modifier.padding(start = GROUP_INSET).size(19.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Box(Modifier.weight(1f)) {
                    if (naming) GroupField(name, { name = it }, placeholder = say.playlistName, divider = false, autofocus = true, onDone = create)
                    else GroupField(query, { query = it; list.requestScrollToItem(0) }, placeholder = say.search, divider = false)
                }
                if (naming) TextAction(say.create, create, enabled = name.isNotBlank())
                else TextAction(say.newPlaylist, { name = query.trim(); naming = true })
            }
        }
        if (naming) {
            androidx.activity.compose.BackHandler { naming = false }
            return@Column
        }
        val all = choices
        if (all == null) {
            LoadingDots(Modifier.fillMaxWidth().padding(vertical = 16.dp).wrapContentWidth())
        } else if (all.isNotEmpty()) {
            val names = remember(all) { all.map { it.playlist.name } }
            val shown = remember(names, query) { dev.nori.music.ffi.library.matchingChoices(names, query) }
            SheetGroup {
                LazyColumn(Modifier.remoteRestores().heightIn(max = 360.dp), state = list) {
                    if (shown.isEmpty()) item { Text(say.nothingMatches, Modifier.padding(GROUP_INSET), color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    keyedItems(shown.size, key = { shown[it].toInt() }) { n ->
                        val choice = all[shown[n].toInt()]
                        Box(itemMotion()) {
                            PlaylistChoiceRow(choice, songs.size, actions, divider = n < shown.lastIndex) { actions.addToPlaylist(choice, songs); onDone() }
                        }
                    }
                }
            }
        }
    }
}

/** A playlist offered in [PlaylistPicker], for [asked] songs: its cover, its name, and what it has of them. */
@Composable
private fun PlaylistChoiceRow(c: dev.nori.music.ffi.library.PlaylistChoice, asked: Int, actions: ActionsViewModel, divider: Boolean, onClick: () -> Unit) {
    val full = c.adds.isEmpty()
    val scheme = MaterialTheme.colorScheme
    Column {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 52.dp).then(if (full) Modifier else Modifier.clickable(onClick = onClick))
                .padding(horizontal = GROUP_INSET, vertical = 8.dp),
            verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
        ) {
            Cover(actions.cover(c.playlist.coverArt, CoverSize.ROW), PICKED_COVER, radius = Radius.cover, mark = c.playlist.source, glyph = Iconoir.Playlist)
            Column(Modifier.weight(1f).padding(horizontal = GROUP_INSET)) {
                Text(c.playlist.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                // One that takes only its own source's songs says so; a tap says why it took none.
                val line = when (val why = c.refused) {
                    is dev.nori.music.ffi.library.PlaylistRefusal.OtherSource -> say.onlySongsFrom(LocalSourceNames.current[why.source].orEmpty())
                    null -> say.playlistHolds(c.holds.toInt(), asked, c.playlist.knownCount)
                }
                if (line.isNotEmpty()) Text(line, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = 1)
            }
            if (full) Icon(Iconoir.Check, null, Modifier.size(20.dp), tint = scheme.onSurface)
        }
        if (divider) Hairline(startIndent = GROUP_INSET * 2 + PICKED_COVER)
    }
}

private val PICKED_COVER = 40.dp

/**
 * Everything the server said about one file, a sheet's content: each line its name and value, on a card;
 * then what plugins add, each group on its own card under its name, a line with a link opening it.
 */
@Composable
fun TrackInfo(song: Song, actions: ActionsViewModel, close: () -> Unit) {
    // Which rows there are, in what order and how each reads is nori-core's (`fmt::track_info`).
    val state by actions.mixPlayer.collectAsStateWithLifecycle()
    val mixing by actions.mixing.collectAsStateWithLifecycle()
    val marks by actions.mixMarks.collectAsStateWithLifecycle()
    val seeking by actions.pendingSeek.collectAsStateWithLifecycle()
    var mix by rememberKept<ActionsViewModel.SongMix?>(song.key) { null }
    var viewing by rememberKept(song.key) { false }
    LaunchedEffect(song.key, state.index, state.origin, state.queue, state.order, state.repeat, state.playingOn, state.jamGuest, state.onAir, mixing, marks, viewing, seeking == null) {
        // Read again once a seek lands. Paused, nothing else tells that it left the mix.
        if (viewing && seeking != null) return@LaunchedEffect
        val next = actions.mixView(song.takeUnless { viewing })
        if (viewing && next == null) close() else mix = next
        if (viewing && next != null && next.screen.waveform.isEmpty() && actions.mixMeasured(next.screen.seq)) {
            actions.mixView(null)?.let { mix = it }
        }
    }
    val shown = mix
    if (viewing && shown != null) {
        MixSheet(shown, actions, state, close)
        return
    }
    val recording by produceState<dev.nori.music.ffi.RecordingInfo?>(null, song.key, state.index, state.playingOn, state.jamGuest) {
        value = if (state.playingOn == null && !state.jamGuest && state.current?.key == song.key) actions.recordingInfo(song) else null
    }
    val rows = remember(song, say, recording) { say.trackInfo(song, recording) }
    val groups by produceState(emptyList<dev.nori.music.ffi.plugins.InfoGroup>(), song) { value = actions.pluginSongInfo(song) }
    val uri = androidx.compose.ui.platform.LocalUriHandler.current
    DetailsSheet(rows, before = {
        if (shown != null) SheetGroup {
            GroupRow(say.seeMix, { viewing = true }, icon = Iconoir.SineWave, chevron = true, divider = false)
        }
    }) {
        // Asked as the sheet opens: the plugins' lines come in under nori's own, never in place of them.
        AnimatedVisibility(groups.isNotEmpty(), enter = AppMotion.grow(), exit = ExitTransition.None) {
            Column {
                groups.forEach { g ->
                    GroupLabel(g.name)
                    SheetGroup {
                        g.lines.forEachIndexed { n, l ->
                            val link = l.link
                            GroupRow(l.words, link?.let { { runCatching { uri.openUri(it) } } }, chevron = link != null, minHeight = SHEET_ROW, divider = n < g.lines.lastIndex)
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun DetailsSheet(rows: List<Pair<String, String>>, before: @Composable () -> Unit = {}, extra: @Composable () -> Unit = {}) {
    Column(Modifier.nestedScroll(KeepUpwardDrags).verticalScroll(rememberScrollState(), overscrollEffect = null).windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(say.details)
        before()
        androidx.compose.foundation.text.selection.SelectionContainer {
            SheetGroup { rows.forEachIndexed { n, (label, value) -> InfoLine(label, value, divider = n < rows.lastIndex) } }
        }
        extra()
    }
}

/** A line of [DetailsSheet]: its name quiet at the start, its value in ink at the end, wrapping when long. */
@Composable
private fun InfoLine(label: String, value: String, divider: Boolean) {
    val scheme = MaterialTheme.colorScheme
    Column {
        Row(Modifier.fillMaxWidth().heightIn(min = 40.dp).padding(horizontal = GROUP_INSET, vertical = 8.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            Text(label, style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant, maxLines = 1)
            Text(value, Modifier.weight(1f).padding(start = 16.dp), style = MaterialTheme.typography.bodyMedium, textAlign = androidx.compose.ui.text.style.TextAlign.End)
        }
        if (divider) Hairline(startIndent = GROUP_INSET)
    }
}

/** Shown instead of nothing while songs are selected: the batch actions. */
@Composable
fun SelectionBar(actions: ActionsViewModel) {
    val selection by actions.selection.collectAsState()
    // Above the early return, so the picker can leave after the selection it cleared is gone.
    var picking by rememberKept { false }
    NoriSheet(selection.takeIf { picking && it.isNotEmpty() }, { picking = false }) { songs ->
        PlaylistPicker(songs, actions) { picking = false; actions.clearSelection() }
    }
    LaunchedEffect(selection.isEmpty()) { if (selection.isEmpty()) picking = false }
    // Rises in and out on the app's clock (NoriBar), never on one frame; while it leaves it shows the
    // selection it had.
    NoriBar(selection.takeIf { it.isNotEmpty() }) { songs ->
        androidx.compose.material3.Surface(
            Modifier.padding(horizontal = 12.dp, vertical = 8.dp), shape = PillShape, color = MaterialTheme.colorScheme.surfaceContainer,
            contentColor = MaterialTheme.colorScheme.onSurface, border = hairlineBorder(),
        ) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                SelectedCount(songs.size, Modifier.weight(1f).padding(start = 8.dp))
                BarAction(say.play) { actions.play(songs); actions.clearSelection() }
                BarAction(say.next) { actions.playNext(songs); actions.clearSelection() }
                BarAction(say.queue) { actions.enqueue(songs); actions.clearSelection() }
                if (LocalRules.current.playlists) BarAction(say.playlist) { picking = true }
                if (LocalRules.current.downloads) BarAction(say.get) { actions.download(songs); actions.clearSelection() }
                IconButton(actions::clearSelection) { Icon(Iconoir.Xmark, say.clearSelection, Modifier.size(20.dp)) }
            }
        }
    }
}

/**
 * One of the selection bar's text buttons: Material's, with its padding and its 58 dp least width taken
 * in (a set least width stands in for the default), so the five and the ✕ leave the count room on a
 * phone 360 dp wide.
 */
@Composable
private fun BarAction(label: String, onClick: () -> Unit) =
    TextButton(
        onClick, Modifier.widthIn(min = 40.dp), contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = 8.dp),
        colors = androidx.compose.material3.ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurface),
    ) {
        Text(label, maxLines = 1, softWrap = false)
    }

/**
 * "3 selected" on one line, or the count alone where that does not fit: the bar's buttons come first,
 * and the words were squeezed into a column one letter wide.
 */
@Composable
private fun SelectedCount(n: Int, modifier: Modifier) {
    val full = remember(n, say) { say.selected(n) }
    val short = remember(n, say) { say.selectedShort(n) }
    val style = androidx.compose.material3.LocalTextStyle.current
    val measurer = androidx.compose.ui.text.rememberTextMeasurer()
    androidx.compose.foundation.layout.BoxWithConstraints(modifier) {
        val room = constraints.maxWidth
        val fits = remember(full, style, room) { measurer.measure(full, style, maxLines = 1, softWrap = false).size.width <= room }
        Text(if (fits) full else short, maxLines = 1, softWrap = false, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
    }
}

/** Where a group's icons and words start: the head's cover and the format line start there too. */
private val SHEET_INSET = Space.gutter
/** A menu sheet's line: Android's 48 dp touch target, so a long menu fits the screen. */
internal val SHEET_ROW = 48.dp
/** Narrower than a page's glyphs, so six leave the line under the head room for the format. */
private val SHEET_GLYPH = 40.dp
private val SHEET_GLYPH_ICON = 20.dp
/** The head's glyphs end where a group's words do, their touch room past them. */
private val SHEET_GLYPH_END = SHEET_INSET - (SHEET_GLYPH - SHEET_GLYPH_ICON) / 2

/**
 * A link to a song, album or playlist, set before it is made: how long it works, whether whoever opens
 * it may download, and whether it opens in nori. Share link has it made and hands it to the system's share sheet.
 */
@Composable
fun ShareSheet(actions: ActionsViewModel) {
    val asked by actions.sharing.collectAsState()
    val making by actions.shareMaking.collectAsState()
    NoriSheet(asked, actions::closeShare) { (item, defaultInNori) ->
        var lasts by rememberKept(item) { dev.nori.music.ffi.ShareLasts.YEAR }
        var downloads by rememberKept(item) { false }
        var inNori by rememberKept(item) { defaultInNori }
        Column(Modifier.windowInsetsPadding(gestureBarRoom).padding(bottom = 12.dp)) {
            SheetHead(item.cover, item.title, item.line, glyph = if (item.kind == dev.nori.music.ffi.ShareKind.PLAYLIST) Iconoir.Playlist else Iconoir.MusicNote)
            HeadLine()
            GroupLabel(say.shareLastsLabel)
            val choices = dev.nori.music.ffi.ShareLasts.entries
            ChipRow(
                choices.map(say::shareLasts), { choices[it] == lasts }, Modifier.padding(horizontal = SHEET_SIDE),
                chipModifier = { Modifier.testTag("share-" + choices[it].name.lowercase()) },
            ) { lasts = choices[it] }
            SheetGroup {
                GroupRow(
                    say.shareDownloads, { downloads = !downloads }, Modifier.testTag("share-downloads"), minHeight = SHEET_ROW,
                    trailing = { NoriSwitch(downloads, { downloads = it }) },
                )
                GroupRow(
                    say.openInNori, { inNori = !inNori }, Modifier.testTag("share-in-nori"), divider = false, minHeight = SHEET_ROW,
                    trailing = { NoriSwitch(inNori, { inNori = it }) },
                )
            }
            PillButton(
                say.shareLinkButton, Iconoir.ShareIos, { actions.share(item, lasts, downloads, inNori) },
                Modifier.fillMaxWidth().padding(start = SHEET_SIDE, end = SHEET_SIDE, top = SHEET_SIDE).testTag("share-link"),
                prominent = true, enabled = !making,
            )
        }
    }
}
