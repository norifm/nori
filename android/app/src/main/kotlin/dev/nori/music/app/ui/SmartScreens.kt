package dev.nori.music.app.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.background
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.HistoryViewModel
import dev.nori.music.app.vm.Load
import dev.nori.music.app.vm.MixesViewModel
import dev.nori.music.app.vm.MixViewModel
import dev.nori.music.app.vm.MixCard
import androidx.compose.foundation.layout.fillMaxSize

import dev.nori.music.ffi.library.SmartEdit
import dev.nori.music.ffi.library.SmartEditGroup
import dev.nori.music.ffi.library.SmartPage
import dev.nori.music.ffi.library.SmartEditRule
import dev.nori.music.ffi.library.StatKind
import dev.nori.music.ffi.library.ServerHistory
import dev.nori.music.ffi.library.StatsSource
import dev.nori.music.data.key
import dev.nori.music.ffi.model.ListeningStats
import dev.nori.music.app.vm.SmartViewModel

@Composable
private fun <T> Pick(value: T, options: List<T>, modifier: Modifier = Modifier, label: (T) -> String = { it.toString() }, onPick: (T) -> Unit) {
    var open by rememberKept { false }
    // The quiet arrow says it opens a choice, as Settings' values do.
    Row(modifier.clip(androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover)).clickable { open = true }.padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(label(value), color = MaterialTheme.colorScheme.onSurface)
        Icon(Iconoir.NavArrowDown, null, Modifier.padding(start = 2.dp).size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    NoriPopover(open, { open = false }) { options.forEach { o -> PopoverItem(label(o), chosen = o == value) { onPick(o); open = false } } }
}

/** Mix tiles' colours by mix id, kept across scrolling so a tile scrolled back into view does not ask the core again. */
private val tileColours = android.util.LruCache<String, List<androidx.compose.ui.graphics.Color>>(64)

/** Mix cards' dyed paper by mix and season, kept for the same reason. */
private val cardColours = android.util.LruCache<Pair<String, Papers>, dev.nori.music.ffi.look.Palette>(64)

private fun tileColours(id: String) =
    tileColours[id] ?: dev.nori.music.ffi.library.mixTileColours(id).map { androidx.compose.ui.graphics.Color(it.toInt()) }.also { tileColours.put(id, it) }

/**
 * The covers of what is in a mix as a square: four in a mosaic, one alone, or nothing. New covers fade in
 * over the old ones, which stay whole under them: fading both at once let the mix's colour behind them
 * show through half way, a flash of it on every change (a song starred adds itself to Favorites).
 * Also the mosaic of what has no picture of its own: a genre, a decade, a playlist without a cover.
 */
@Composable
internal fun MixCovers(urls: List<String>, size: androidx.compose.ui.unit.Dp) {
    FrameCrossfade(urls, MIX_COVERS_FADE, Modifier.size(size)) { covers ->
        // Cells share the square by weight: halves rounded one by one left a pixel gap that showed at the seam.
        val cell = Modifier.fillMaxSize()
        when {
            covers.size >= 4 -> Column {
                Row(Modifier.weight(1f)) { Cover(covers[0], 0.dp, cell.weight(1f), radius = 0.dp, plate = false); Cover(covers[1], 0.dp, cell.weight(1f), radius = 0.dp, plate = false) }
                Row(Modifier.weight(1f)) { Cover(covers[2], 0.dp, cell.weight(1f), radius = 0.dp, plate = false); Cover(covers[3], 0.dp, cell.weight(1f), radius = 0.dp, plate = false) }
            }
            covers.isNotEmpty() -> Cover(covers[0], 0.dp, cell, radius = 0.dp, plate = false)
            else -> Box(Modifier.fillMaxSize())
        }
    }
}

/**
 * A mix's artwork on its page: its covers, the mix's colour rising from the bottom under its name.
 * Before there is anything in it, the colour alone.
 */
@Composable
private fun MixArt(card: MixCard, size: androidx.compose.ui.unit.Dp) {
    val c = remember(card.id) { tileColours(card.id) }
    val white = androidx.compose.ui.graphics.Color.White
    Box(Modifier.size(size).clip(TileShape).background(androidx.compose.ui.graphics.Brush.linearGradient(listOf(c[0], c[1])))) {
        MixCovers(card.covers, size)
        Box(Modifier.matchParentSize().background(androidx.compose.ui.graphics.Brush.verticalGradient(0.38f to c[2], 0.72f to c[3], 1f to c[4])))
        Column(Modifier.align(Alignment.BottomStart).padding(18.dp)) {
            Icon(if (card.favourites) Kanji.Sealed else Iconoir.Sparks, null, Modifier.size(22.dp), tint = white.copy(alpha = 0.9f))
            Text(
                card.title, Modifier.padding(top = 4.dp), style = MaterialTheme.typography.headlineSmall, color = white,
                maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
        }
    }
}

private val MIX_COVERS_FADE = FadeTimes(inMs = stage.fadeMs.toFloat(), outMs = stage.fadeMs.toFloat(), under = true)

private val MIX_CARD_WIDTH = 142.dp
private val MIX_FADE = Brush.verticalGradient(
    0.52f to Color.Black, 0.65f to Color.Black.copy(alpha = 0.84f),
    0.87f to Color.Black.copy(alpha = 0.16f), 1f to Color.Transparent,
)

/** Favorites keeps its seal even when the first cover is blank. */
@Composable
private fun MixCardView(card: MixCard, modifier: Modifier, onClick: () -> Unit) {
    val width = MIX_CARD_WIDTH
    val papers = LocalPapers.current
    val seal = card.favourites
    val tint = if (seal) null else rememberCoverPalette(card.covers.firstOrNull())
    val dyed = remember(card.id, papers) {
        cardColours[card.id to papers] ?: dev.nori.music.ffi.library.mixCardColours(card.id, papers.light, papers.dark, papers.darkTheme).also { cardColours.put(card.id to papers, it) }
    }
    val page = tint?.background ?: Color(dyed.page.toInt())
    val ink = tint?.let { Color(it.look[dev.nori.music.look.CoverLook.ON]) } ?: Color(dyed.ink.toInt())
    val accent = Color(dyed.accent.toInt())
    val seed = remember(card.id) { tileColours(card.id)[0] }
    val cardMenu = LocalCardMenu.current
    val menu = { cardMenu(dev.nori.music.app.vm.CardItem.OfMix(card)) }
    val press = remember { MutableInteractionSource() }
    val down by press.collectIsPressedAsState()
    Box(
        modifier.size(width, width + 30.dp).opensFrom("mix/${card.id}", Radius.tile).remoteRing(TileShape).clip(TileShape).background(page)
            .secondaryClick(menu).combinedClickable(interactionSource = press, indication = null, onClick = onClick, onLongClick = menu),
    ) {
        // Fade the artwork itself. Painting over it leaves hairlines when the shelf stretches.
        Box(
            Modifier.size(width)
                .graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
                .drawWithContent { drawContent(); drawRect(MIX_FADE, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn) }
                .background(if (seal) page else seed),
            contentAlignment = Alignment.Center,
        ) {
            when {
                seal -> Icon(Kanji.Sealed, null, Modifier.size(width * 0.46f), tint = accent)
                card.covers.isEmpty() -> Icon(Iconoir.Sparks, null, Modifier.size(width * 0.32f), tint = Color.White)
                else -> MixCovers(card.covers, width)
            }
        }
        Text(
            card.title, Modifier.align(Alignment.BottomStart).padding(start = Space.row, end = Space.row, bottom = Space.row),
            style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 18.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold)).atMost(1.3f),
            color = ink, maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
        )
        if (down) Box(Modifier.fillMaxSize().background(page.copy(alpha = 0.18f)))
    }
}

/** "For you": favourites first, then the mixes. Each card opens a page that shows what is in it. */
@Composable
fun MixTiles(vm: MixesViewModel = viewModel()) {
    val cards by vm.cards.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(cards.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        items(cards, key = { it.id }) { c -> MixCardView(c, itemMotion()) { nav.mix(c.id) } }
    }
}

/**
 * A mix as a page, laid out like a playlist: the mix's artwork, its name, Play and Shuffle, then the
 * songs. What is listed is exactly what plays - a tap on a row starts the mix at that row - and it
 * stays put while the page is open; Refresh in the list head asks for a new draw.
 */
@Composable
fun MixScreen(id: String, actions: ActionsViewModel, vm: MixViewModel = viewModel()) {
    LaunchedEffect(id) { vm.open(id) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.MIX) }) { m ->
        val whole = rememberPageWhole(m.songs, list.downloaded)
        val sealed = rememberSealed(m.songs, actions)
        val cardMenu = LocalCardMenu.current
        HeroPage(
            coverUrl = null,
            title = m.title,
            onLongPress = { cardMenu(dev.nori.music.app.vm.CardItem.OfMix(MixCard(m.id, m.title, m.covers, m.favourites))) },
            onPlay = if (m.songs.isEmpty()) null else { { actions.play(m.songs, from = m.origin) } },
            onShuffle = if (m.songs.isEmpty()) null else { { actions.shuffle(m.songs, m.origin) } },
            empty = m.songs.isEmpty(),
            queue = m.queue,
            // Its covers as the page's picture, as a cover heads an album's; a mix with none yet keeps its tile.
            mosaic = m.covers,
            art = { MixArt(MixCard(m.id, m.title, m.covers, m.favourites), 236.dp) },
            headLabel = if (m.songs.isEmpty()) "" else say.listCaption(m.songs.size, m.songs.sumOf { it.duration.toLong() }),
            // After Play, as a record's seal stands there: keep the mix on the account as a playlist.
            actions = {
                if (LocalRules.current.playlists && m.songs.isNotEmpty()) GlyphButton(Iconoir.PlusCircle, say.saveAsPlaylist) { actions.saveAsPlaylist(m.title, m.songs) }
            },
            headActions = {
                PageActionGlyphs(
                    dev.nori.music.ffi.library.PageKind.Mix(m.refreshable), m.songs, list.downloaded, actions,
                    // The favorites are kept downloaded as they change.
                    playlistId = remember(m.favourites) { if (m.favourites) dev.nori.music.ffi.favoritesKeptId() else null },
                    own = { if (it == dev.nori.music.ffi.library.PageAction.Refresh) ({ vm.refresh() }) else null },
                )
            },
        ) {
            if (m.songs.isEmpty()) item(key = "empty") {
                EmptyNote(if (m.favourites) Note.NO_FAVOURITE_SONGS else Note.NOTHING_TO_MIX)
            }
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, animated = true, from = m.origin, pageWhole = whole)
        }
    }
}

@Composable
fun SmartList(vm: SmartViewModel = viewModel()) {
    val saved by vm.saved.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    var deleting by rememberKept<dev.nori.music.ffi.model.SmartPlaylist?> { null }
    DeleteQuestion(deleting, { say.smartName(it) }, { vm.delete(it.id) }, { deleting = null })
    SaidFailures(vm.failures)
    val scroll = rememberLazyListState()
    LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
        item { ActionRow(say.newSmartPlaylist, Iconoir.Plus, { nav.smartEdit("") }) }
        items(saved, key = { it.id }) { p ->
            NavRow(
                remember(p, say) { say.smartName(p) }, { nav.smart(p.id) },
                action = {
                    TextAction(say.edit, { nav.smartEdit(p.id) })
                    IconButton({ deleting = p }, Modifier.size(40.dp)) { Icon(Iconoir.Xmark, say.delete, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
                },
                actionInset = 11.dp,
            )
        }
        item { SectionTitle(say.readyMade) }
        items(vm.defaults, key = { it.id }) { p ->
            NavRow(remember(p, say) { say.smartName(p) }, { nav.smart(p.id) }, action = { TextAction(say.copyIt, { nav.smartEdit(p.id) }) }, actionInset = 12.dp)
        }
        item { Text(noteText(Note.SMART_HELP), Modifier.padding(16.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
}

@Composable
fun SmartScreen(id: String, actions: ActionsViewModel, vm: SmartViewModel = viewModel()) {
    val version by vm.version.collectAsStateWithLifecycle()
    val load by produceState<Load<SmartPage>>(Load.Loading, id, version) { value = vm.open(id) }
    val nav = LocalNav.current
    val list = rememberSongListState(actions)
    val from = remember(id) { dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SMART, id) }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.MIX) }) { page ->
        val whole = rememberPageWhole(page.songs, list.downloaded)
        val sealed = rememberSealed(page.songs, actions)
        val any = page.songs.isNotEmpty()
        HeroPage(
            coverUrl = null,
            glyph = Iconoir.Playlist,
            title = remember(page.playlist, say) { say.smartName(page.playlist) },
            onPlay = if (any) { { actions.play(page.songs, from = from) } } else null,
            onShuffle = if (any) { { actions.shuffle(page.songs, from) } } else null,
            empty = !any,
            queue = remember(from) { dev.nori.music.ffi.library.PageQueue(from) },
            headLabel = remember(page, say) { say.listCaption(page.songs.size, page.seconds.toLong()) },
            headActions = {
                PageActionGlyphs(
                    dev.nori.music.ffi.library.PageKind.Smart, page.songs, list.downloaded, actions,
                    own = { if (it == dev.nori.music.ffi.library.PageAction.Edit) ({ nav.smartEdit(id) }) else null },
                )
            },
        ) {
            if (!any) item(key = "none") { EmptyNote(say.nothingMatches, icon = Iconoir.Search) }
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = from, pageWhole = whole)
        }
    }
}

/** What a page's view model could not do, said in the app's message. */
@Composable
private fun SaidFailures(failures: kotlinx.coroutines.flow.Flow<String>) {
    val tell = LocalMessages.current
    LaunchedEffect(failures) { failures.collect { tell(it) } }
}

@Composable
private fun MatchRules(all: Boolean, change: (Boolean) -> Unit, remove: (() -> Unit)? = null) {
    val line = remember { SlidingUnderlineState() }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()).padding(horizontal = GROUP_INSET, vertical = 10.dp)
            .slidingUnderline(line, if (all) 0 else 1), Arrangement.spacedBy(8.dp)) {
            Chip(say.matchAll, all, drawUnderline = false, onLabelPlaced = { line.placeLabel(0, it) }) { change(true) }
            Chip(say.matchAny, !all, drawUnderline = false, onLabelPlaced = { line.placeLabel(1, it) }) { change(false) }
        }
        if (remove != null) GlyphButton(Iconoir.Xmark, say.removeGroup, quiet = true, iconSize = 18.dp) { remove() }
    }
    Hairline(GROUP_INSET)
}

@Composable
private fun RuleRows(rules: List<SmartEditRule>, change: (List<SmartEditRule>) -> Unit) {
    val fields = remember { dev.nori.music.ffi.library.smartEditFields() }
    val schema = remember { dev.nori.music.ffi.library.smartEditSchema() }
    val numbers = remember { androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Number) }
    // Keep the value on its own line so the pickers never squeeze it out.
    rules.forEachIndexed { i, r ->
        fun set(n: SmartEditRule) { change(rules.toMutableList().also { it[i] = n }) }
        val date = r.field in schema.dates
        Row(Modifier.padding(start = GROUP_INSET - 8.dp, end = 4.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Pick(r.field, fields, label = say::smartField) { f -> change(dev.nori.music.ffi.library.smartEditField(rules, i.toUInt(), f)) }
            Pick(r.op, remember(r.field) { dev.nori.music.ffi.library.smartEditOps(r.field) }, label = { say.smartOp(it, date) }) { o -> set(r.copy(op = o)) }
            Spacer(Modifier.weight(1f))
            GlyphButton(Iconoir.Xmark, say.removeRule, quiet = true, iconSize = 18.dp) { change(rules.filterIndexed { index, _ -> index != i }) }
        }
        when (val kind = remember(r.op) { dev.nori.music.ffi.library.smartValueKind(r.op) }) {
            null -> Hairline(GROUP_INSET)
            else -> GroupField(
                r.value, { set(r.copy(value = it)) }, placeholder = say.smartValue(kind),
                keyboardOptions = if (kind == dev.nori.music.ffi.library.SmartValue.DAYS || (kind == dev.nori.music.ffi.library.SmartValue.ONE && r.field in schema.numbers)) numbers else androidx.compose.foundation.text.KeyboardOptions.Default,
            )
        }
    }
}

@Composable
fun SmartEditScreen(id: String, vm: SmartViewModel = viewModel()) {
    val load by produceState<Load<SmartEdit>>(Load.Loading, id) { value = vm.edit(id) }
    when (val read = load) {
        Load.Loading -> Unit
        is Load.Ready -> SmartForm(read.data, vm)
        is Load.Failed -> Column(Modifier.underStatusBar().padding(top = LocalStatusRoom.current)) {
            LargeTitle(say.smartPlaylist) {}
            Text(read.message, Modifier.padding(Space.gutter))
        }
    }
}

@Composable
private fun SmartForm(opened: SmartEdit, vm: SmartViewModel) {
    val nav = LocalNav.current
    var draft by rememberKept(opened) { opened }
    // Changes are not dropped by a stray back: back asks first.
    val changed = draft != opened
    val pages = LocalPages.current!!
    DisposableEffect(changed) { pages.asks = changed; onDispose { pages.asks = false } }
    var asking by rememberKept { false }
    BackHandler(changed) { asking = true }
    NoriDialog(asking, { asking = false }) {
        AlertCard(
            title = { Text(say.discardChanges) },
            confirmButton = { TextAction(say.discard, { asking = false; pages.asks = false; nav.back() }, destructive = true) },
            dismissButton = { TextAction(say.keepEditing, { asking = false }) },
        )
    }
    val schema = remember { dev.nori.music.ffi.library.smartEditSchema() }
    var error by remember(draft) { mutableStateOf<String?>(null) }
    val numbers = remember { androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Number) }
    Column(Modifier.underStatusBar().verticalScroll(rememberScrollState()).padding(top = LocalStatusRoom.current, bottom = 24.dp + LocalChromeInset.current)) {
        LargeTitle(say.smartPlaylist) {
            TextAction(say.save, { vm.save(draft, { error = it }) { nav.back() } })
        }
        error?.let { Text(it, Modifier.padding(Space.gutter), color = MaterialTheme.colorScheme.error) }
        GroupCard(Modifier.padding(top = 8.dp)) {
            GroupField(draft.name, { draft = draft.copy(name = it) }, placeholder = say.name, divider = false)
        }
        GroupLabel(say.rules)
        GroupCard {
            MatchRules(draft.all, { draft = draft.copy(all = it) })
            RuleRows(draft.rules) { rows ->
                val keepBlank = rows.isEmpty() && draft.groups.isEmpty()
                draft = draft.copy(rules = if (keepBlank) listOf(dev.nori.music.ffi.library.smartDefaultRule()) else rows)
            }
            draft.groups.forEachIndexed { index, group ->
                fun replace(next: SmartEditGroup) {
                    draft = draft.copy(groups = draft.groups.toMutableList().also { it[index] = next })
                }
                Column(Modifier.padding(6.dp).clip(CardShape).background(MaterialTheme.colorScheme.background).border(hairlineBorder(), CardShape)) {
                    MatchRules(group.all, { replace(group.copy(all = it)) }) {
                        draft = draft.copy(groups = draft.groups.filterIndexed { i, _ -> i != index })
                    }
                    RuleRows(group.rules) { replace(group.copy(rules = it)) }
                    GroupRow(say.addRule, { replace(group.copy(rules = group.rules + dev.nori.music.ffi.library.smartDefaultRule())) }, icon = Iconoir.Plus, divider = false)
                }
            }
            Row {
                GroupRow(say.addRule, { draft = draft.copy(rules = draft.rules + dev.nori.music.ffi.library.smartDefaultRule()) }, Modifier.weight(1f), icon = Iconoir.Plus, divider = false, wrapTitle = true)
                GroupRow(say.addGroup, { draft = draft.copy(groups = draft.groups + dev.nori.music.ffi.library.smartEditGroup(draft.all)) }, Modifier.weight(1f), icon = Iconoir.Plus, divider = false, wrapTitle = true)
            }
        }
        GroupLabel(say.order)
        GroupCard {
            GroupRow(say.sortBy) { Pick(draft.sortField, schema.sorts, label = say::smartField) { draft = draft.copy(sortField = it) } }
            GroupRow(say.descending, { draft = draft.copy(descending = !draft.descending) }) { NoriSwitch(draft.descending, null) }
            GroupField(
                remember(draft.limit) { dev.nori.music.ffi.library.smartLimitText(draft.limit) }, { draft = draft.copy(limit = dev.nori.music.ffi.library.smartLimitTyped(it)) },
                label = say.limit, placeholder = say.noLimit, keyboardOptions = numbers, divider = false,
            )
        }
    }
}

@Composable
fun HistoryList(actions: ActionsViewModel, vm: HistoryViewModel = viewModel()) {
    val history by vm.entries.collectAsStateWithLifecycle()
    SaidFailures(vm.failures)
    val nav = LocalNav.current
    LoadBox(history, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.SONGS) }) { entries ->
        val rows = rememberSongListState(actions)
        val list = rememberLazyListState()
        val zone = java.time.ZoneId.systemDefault()
        val locale = androidx.compose.ui.platform.LocalConfiguration.current.locales[0]
        val date = remember(locale) { java.time.format.DateTimeFormatter.ofLocalizedDate(java.time.format.FormatStyle.MEDIUM).withLocale(locale) }
        LaunchedEffect(list, entries.size) { snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= entries.size - 30 }.collect { if (it) vm.loadMore() } }
        val songs = rememberSealed(remember(entries) { entries.map { it.song } }, actions)
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            item {
                Row(Modifier.fillMaxWidth().padding(horizontal = Space.tight), horizontalArrangement = Arrangement.SpaceBetween) {
                    TextAction(say.listeningStats, nav::stats)
                    if (entries.isNotEmpty()) TextAction(say.clearHistory, vm::clear)
                }
            }
            if (entries.isEmpty()) item { Text(noteText(Note.NO_HISTORY), Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            // The heading travels with its row, so pagination and taps keep the original play indices.
            songRows(songs, actions, rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, keyPrefix = "h", heading = { i ->
                val time = entries[i].startedMs
                val previous = entries.getOrNull(i - 1)?.startedMs
                val label = remember(time, previous, date, zone) {
                    fun day(ms: Long) = java.time.Instant.ofEpochMilli(ms).atZone(zone).toLocalDate()
                    val at = time.takeIf { it > 0 }?.let(::day)
                    if (at != null && at != previous?.let(::day)) date.format(at) else null
                }
                if (label != null) SectionTitle(label, compact = true)
            })
        }
    }
}

/** The year in review, any time of year: everything comes from one query in the core. */
@Composable
fun StatsScreen(actions: ActionsViewModel, vm: HistoryViewModel = viewModel()) {
    var period by rememberSaveable { mutableStateOf(dev.nori.music.ffi.library.statsPeriodOpened()) }
    var source by rememberSaveable { mutableStateOf(StatsSource.DEVICE) }
    var ranking by rememberSaveable { mutableStateOf(Ranking.SONGS) }
    var expanded by rememberSaveable(period, source, ranking) { mutableStateOf(false) }
    LaunchedEffect(period, source) { vm.loadStats(period, source) }
    val s by vm.stats.collectAsStateWithLifecycle()
    val server by vm.server.collectAsStateWithLifecycle()
    Column(Modifier.underStatusBar().verticalScroll(rememberScrollState()).padding(top = LocalStatusRoom.current, bottom = 24.dp + LocalChromeInset.current)) {
        LargeTitle(say.listening) {
            Box(Modifier.padding(end = Space.tight)) {
                Pick(source, StatsSource.entries, label = say::statsSource) { source = it }
            }
        }
        if (source == StatsSource.DEVICE || (s as? Load.Ready)?.data?.dated != false) {
            ListeningTabs(period, dev.nori.music.ffi.library.StatsPeriod.entries, say::statsPeriod) { period = it }
        }
        LoadBox(s, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.GENRES) }) { page ->
            val st = page.stats
            val plays = remember(st.plays, say) { say.statsPlays(st.plays) }
            val peak = page.busiestHour?.toInt()
            val fromServer = page.source == StatsSource.SERVER_ACCOUNT
            val warning = fromServer && server != null && server != ServerHistory.CURRENT
            val (music, activity) = remember(page) {
                page.tiles.partition { it.kind == StatKind.SONGS || it.kind == StatKind.ARTISTS || it.kind == StatKind.ALBUMS }
            }
            val covers = remember(page) {
                st.topSongs.mapNotNull { it.song.coverArt }.distinct().take(3).mapNotNull { vm.cover(it, CoverSize.CARD) }
            }
            val scheme = MaterialTheme.colorScheme
            val words = say
            Column(Modifier.fillMaxWidth()) {
                if (warning) ServerNote(say.statsServerNote(server))
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = Space.section),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(Space.row),
                ) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        Text(
                            plays, style = MaterialTheme.typography.headlineMedium,
                            autoSize = TextAutoSize.StepBased(20.sp, 30.sp), maxLines = 2,
                        )
                        say.statsTime(page)?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                        Spacer(Modifier.height(2.dp))
                        if (covers.isEmpty()) {
                            Text(
                                music.joinToString("  ·  ") { words.statsCount(it) },
                                style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant,
                            )
                        } else music.forEach {
                            Text(say.statsCount(it), style = MaterialTheme.typography.bodyLarge, color = scheme.onSurfaceVariant)
                        }
                    }
                    if (covers.isNotEmpty()) Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) { TopCovers(covers) }
                }
                Hairline(startIndent = Space.gutter, endIndent = Space.gutter)
                Rankings(st, fromServer, ranking, { ranking = it }, expanded, { expanded = !expanded }, actions, vm)

                if (peak != null || activity.any { it.value > 0u }) {
                    SectionTitle(say.whenYouListen, compact = true)
                    if (peak != null) {
                        page.busiestWeekday?.let { day ->
                            Text(
                                say.statsDay(day.toInt()), Modifier.padding(horizontal = Space.gutter),
                                style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant,
                            )
                        }
                        HourChart(page.hours, peak)
                    }
                    Text(
                        activity.joinToString("  ·  ") { words.statsCount(it) },
                        Modifier.padding(horizontal = Space.gutter).padding(top = Space.tight),
                        style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant,
                    )
                }

                if (fromServer && !warning) ServerNote(say.statsServerNote(server))
            }
        }
    }
}

/** Let long translated labels scroll instead of squeezing the choices. */
@Composable
private fun <T> ListeningTabs(value: T, entries: List<T>, label: (T) -> String, choose: (T) -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val underline = remember { SlidingUnderlineState() }
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = Space.gutter)) {
        Row(
            Modifier.horizontalScroll(rememberScrollState()).widthIn(min = maxWidth).slidingUnderline(underline, entries.indexOf(value)).selectableGroup().remoteRestores(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            entries.forEachIndexed { index, item ->
                val selected = item == value
                val press = remember { MutableInteractionSource() }
                val textColor by androidx.compose.animation.animateColorAsState(
                    if (selected) scheme.onSurface else scheme.onSurfaceVariant, AppMotion.fadeIn(), label = "listening tab ink",
                )
                Box(
                    Modifier.remoteRing(CardShape).clip(CardShape).focusShown(press, scheme.onSurface)
                        .selectable(selected, interactionSource = press, indication = null, role = Role.Tab) { choose(item) }
                        .height(ACTION_SIDE).widthIn(min = ACTION_SIDE),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        label(item),
                        Modifier.padding(horizontal = 4.dp).onGloballyPositioned { underline.placeLabel(index, it) },
                        maxLines = 1,
                        style = MaterialTheme.typography.titleSmall,
                        color = textColor,
                    )
                }
            }
        }
    }
}

@Composable
private fun ServerNote(note: String) {
    Text(
        note, Modifier.padding(horizontal = Space.gutter).padding(top = Space.row),
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

/** Keep the most-played sleeve in front, with an edge of page showing between covers. */
@Composable
private fun TopCovers(urls: List<String>) {
    val paper = MaterialTheme.colorScheme.background
    BoxWithConstraints(Modifier.widthIn(max = 172.dp).fillMaxWidth()) {
        val step = maxWidth * 0.13f
        val side = maxWidth - step * urls.lastIndex - Space.tight * 2
        Box(Modifier.fillMaxWidth().height(side + Space.section), contentAlignment = Alignment.CenterStart) {
            for (i in urls.indices.reversed()) {
                val tilt = (i - urls.lastIndex / 2f) * 11f
                Box(Modifier.padding(start = Space.tight + step * i).graphicsLayer { rotationZ = tilt }
                    .border(2.dp, paper, CardShape)) {
                    Cover(urls[i], side, radius = Radius.card)
                }
            }
        }
    }
}

private val HOUR_TICKS = listOf(0, 6, 12, 18, 23)

@Composable
private fun HourChart(perHour: List<Float>, peak: Int) {
    val scheme = MaterialTheme.colorScheme
    val accent = scheme.primary
    val description = say.statsHour(peak)
    Column(
        Modifier.padding(horizontal = Space.gutter).padding(top = Space.tight)
            .clearAndSetSemantics { contentDescription = description },
    ) {
        HourLabels(listOf(peak)) { hour ->
            Text(hour.toString().padStart(2, '0') + ":00", style = MaterialTheme.typography.titleSmall, color = accent)
        }
        androidx.compose.foundation.Canvas(Modifier.fillMaxWidth().padding(vertical = Space.tight).height(48.dp)) {
            val step = size.width / 24
            fun x(hour: Int) = (hour + 0.5f) * step
            fun y(hour: Int) = size.height * (1f - perHour[hour])
            // Monotone cubic interpolation passes through each hour without adding extra peaks.
            fun slope(i: Int): Float {
                if (i == 0 || i == perHour.lastIndex) return 0f
                val left = y(i) - y(i - 1)
                val right = y(i + 1) - y(i)
                return if (left * right > 0f) 2f * left * right / (left + right) else 0f
            }
            val line = Path().apply {
                moveTo(x(0), y(0))
                for (i in 1 until perHour.size) {
                    cubicTo(
                        x(i - 1) + step / 3, y(i - 1) + slope(i - 1) / 3,
                        x(i) - step / 3, y(i) - slope(i) / 3,
                        x(i), y(i),
                    )
                }
            }
            val area = Path().apply {
                addPath(line)
                lineTo(x(perHour.lastIndex), size.height)
                lineTo(x(0), size.height)
                close()
            }
            drawPath(area, Brush.verticalGradient(listOf(accent.copy(alpha = 0.22f), accent.copy(alpha = 0.02f))))
            drawLine(accent.copy(alpha = 0.3f), Offset(x(peak), 0f), Offset(x(peak), size.height), 1.dp.toPx())
            drawPath(line, accent, style = Stroke(width = 1.8.dp.toPx()))
            val high = Offset(x(peak), y(peak))
            drawCircle(scheme.background, 6.dp.toPx(), high)
            drawCircle(accent, 4.dp.toPx(), high)
        }
        HourLabels(HOUR_TICKS) { Caption(it.toString().padStart(2, '0')) }
    }
}

/** Center each label on its hour, keeping midnight and the last hour inside the page. */
@Composable
private fun HourLabels(hours: List<Int>, label: @Composable (Int) -> Unit) {
    Layout(content = { hours.forEach { label(it) } }, modifier = Modifier.fillMaxWidth()) { children, constraints ->
        val labels = children.map { it.measure(constraints.copy(minWidth = 0)) }
        val width = constraints.maxWidth
        layout(width, labels.maxOf { it.height }) {
            labels.forEachIndexed { index, item ->
                val center = (hours[index] + 0.5f) * width / 24
                item.place((center - item.width / 2f).toInt().coerceIn(0, (width - item.width).coerceAtLeast(0)), 0)
            }
        }
    }
}

private enum class Ranking { SONGS, ARTISTS, ALBUMS, GENRES }

private const val TOP_PREVIEW = 5

@Composable
private fun Rankings(
    stats: ListeningStats, fromServer: Boolean, chosen: Ranking, choose: (Ranking) -> Unit,
    expanded: Boolean, toggle: () -> Unit, actions: ActionsViewModel, vm: HistoryViewModel,
) {
    val options = remember(stats) {
        buildList {
            if (stats.topSongs.isNotEmpty()) add(Ranking.SONGS)
            if (stats.topArtists.isNotEmpty()) add(Ranking.ARTISTS)
            if (stats.topAlbums.isNotEmpty()) add(Ranking.ALBUMS)
            if (stats.topGenres.isNotEmpty()) add(Ranking.GENRES)
        }
    }
    if (options.isEmpty()) return
    val selected = chosen.takeIf { it in options } ?: options.first()
    val words = say
    ListeningTabs(selected, options, {
        when (it) {
            Ranking.SONGS -> words.songs
            Ranking.ARTISTS -> words.artists
            Ranking.ALBUMS -> words.albums
            Ranking.GENRES -> words.genres
        }
    }, choose)
    val limit = if (expanded) Int.MAX_VALUE else TOP_PREVIEW
    val nav = LocalNav.current
    val count = if (selected == Ranking.SONGS) {
        val state = rememberSongListState(actions)
        val sheet = LocalPlayerSheet.current
        val artwork = stats.topSongs.any { it.song.coverArt != null }
        stats.topSongs.take(limit).forEachIndexed { index, top ->
            val song = top.song
            val current = song.key == state.playing
            NavRow(
                song.title, subtitle = song.artist, lit = current, trailing = top.plays.toString(), divider = false,
                leading = {
                    RankNumber(index)
                    if (artwork) Cover(vm.cover(song.coverArt, CoverSize.ROW), 40.dp, mark = song.source)
                },
                // A ranking can include hidden provider tracks. A tap requests only this song.
                onClick = { if (actions.tap(listOf(song), 0, from = null, playing = song.takeIf { current })) sheet.open() },
                onLongClick = { state.menu(song) },
            )
        }
        stats.topSongs.size
    } else {
        val rows = when (selected) {
            Ranking.ARTISTS -> stats.topArtists
            Ranking.ALBUMS -> stats.topAlbums
            else -> stats.topGenres
        }
        val artwork = selected == Ranking.ALBUMS && rows.any { it.coverArt != null }
        rows.take(limit).forEachIndexed { index, row ->
            val open: (() -> Unit)? = when {
                selected == Ranking.GENRES -> ({ nav.genre(row.name) })
                row.id.isBlank() -> null
                selected == Ranking.ARTISTS -> ({ nav.artist(row.id, source = row.source) })
                else -> ({ nav.album(row.id, source = row.source) })
            }
            NavRow(
                row.name, open, trailing = row.plays.toString(), divider = false,
                subtitle = if (selected == Ranking.ARTISTS) words.statsDuration(row.listenedMs, fromServer) else null,
                leading = {
                    RankNumber(index)
                    if (artwork) {
                        val art = if (open == null) Modifier else Modifier.opensFrom("album/${row.id}", Radius.cover)
                        Cover(vm.cover(row.coverArt, CoverSize.ROW), 40.dp, art, mark = row.source)
                    }
                },
            )
        }
        rows.size
    }
    if (count > TOP_PREVIEW) {
        Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            TextAction(if (expanded) words.showLess else words.showAll, toggle)
        }
    }
}

@Composable
private fun RankNumber(index: Int) {
    Text("${index + 1}", Modifier.width(28.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
