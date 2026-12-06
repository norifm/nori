package dev.nori.music.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.material3.Surface
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.background
import androidx.compose.ui.draw.clip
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.HistoryViewModel
import dev.nori.music.app.vm.MixesViewModel
import dev.nori.music.app.vm.MixViewModel
import dev.nori.music.app.vm.MixCard
import androidx.compose.foundation.layout.fillMaxSize

import dev.nori.music.ffi.SmartRecord
import dev.nori.music.ffi.library.DraftLeaf
import dev.nori.music.ffi.library.DraftRow
import dev.nori.music.ffi.library.DraftRule
import dev.nori.music.ffi.library.StatsPeriod
import dev.nori.music.ffi.library.StatsSource
import dev.nori.music.app.vm.SmartForm
import dev.nori.music.app.vm.SmartViewModel

@Composable
private fun <T> Pick(value: T, options: List<T>, modifier: Modifier = Modifier, enabled: Boolean = true, label: (T) -> String = { it.toString() }, onPick: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    // The quiet arrow says it opens a choice, as Settings' values do.
    Row(modifier.clip(androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover)).clickable(enabled = enabled) { open = true }.padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(label(value), color = MaterialTheme.colorScheme.onSurface, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
        if (enabled) Icon(Iconoir.NavArrowDown, null, Modifier.padding(start = 2.dp).size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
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
 */
@Composable
private fun MixCovers(urls: List<String>, size: androidx.compose.ui.unit.Dp) {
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

private val MIX_CARD_WIDTH = 150.dp
private val ART_FADE = androidx.compose.ui.graphics.Brush.verticalGradient(0.45f to androidx.compose.ui.graphics.Color.Black, 1f to androidx.compose.ui.graphics.Color.Transparent)
private val MIX_CARD_HEIGHT = 186.dp

/**
 * A mix on Home: a portrait card on the season's paper dyed with the mix's colour, its art a square on
 * top running into that paper, and its name low on the paper, over the end of the fade, in the card's
 * own ink. [fill]: as wide as the cell it is in, the same proportions.
 */
@Composable
internal fun MixCardView(card: MixCard, papers: Papers, modifier: Modifier = Modifier, fill: Boolean = false, onClick: () -> Unit) {
    if (fill) androidx.compose.foundation.layout.BoxWithConstraints(modifier) { MixCardBody(card, papers, maxWidth, Modifier, onClick) }
    else MixCardBody(card, papers, MIX_CARD_WIDTH, modifier, onClick)
}

@Composable
private fun MixCardBody(card: MixCard, papers: Papers, width: androidx.compose.ui.unit.Dp, modifier: Modifier, onClick: () -> Unit) {
    val dyed = remember(card.id, papers) {
        cardColours[card.id to papers] ?: dev.nori.music.ffi.library.mixCardColours(card.id, papers.light, papers.dark, papers.darkTheme).also { cardColours.put(card.id to papers, it) }
    }
    // The page of the mix opened from this card wears its first cover's colours (HeroPage), so the card
    // fades into the same ones when they are known; until then, the mix's own dyed paper.
    val tint = rememberCoverPalette(card.covers.firstOrNull())
    val page = tint?.background ?: androidx.compose.ui.graphics.Color(dyed.page.toInt())
    val ink = tint?.let { androidx.compose.ui.graphics.Color(it.look[dev.nori.music.look.CoverLook.ON]) } ?: androidx.compose.ui.graphics.Color(dyed.ink.toInt())
    val seed = remember(card.id) { tileColours(card.id)[0] }
    val cardMenu = LocalCardMenu.current
    Box(modifier.size(width, width * (MIX_CARD_HEIGHT / MIX_CARD_WIDTH)).clip(TileShape).background(page).combinedClickable(onClick = onClick, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfMix(card)) })) {
        // The art is rubbed out into the card's paper rather than painted over with it: a painted edge
        // let the covers show through as a light line wherever it fell between pixels (an overscroll stretch).
        Box(
            Modifier.size(width)
                .graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
                .drawWithContent { drawContent(); drawRect(ART_FADE, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn) }
                .background(seed),
        ) { MixCovers(card.covers, width) }
        Text(
            card.title, Modifier.align(Alignment.BottomStart).padding(start = 13.dp, end = 13.dp, bottom = 12.dp),
            style = titled(MaterialTheme.typography.titleLarge.copy(fontSize = 20.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold)),
            color = ink, maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
        )
    }
}

/** "For you": favourites first, then the mixes. Each card opens a page that shows what is in it. */
@Composable
fun MixTiles(vm: MixesViewModel = viewModel()) {
    val cards by vm.cards.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val papers = LocalPapers.current
    LazyRow(Modifier.bleedsToEdges(), rememberShelfState(cards.firstOrNull()?.id), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        items(cards, key = { it.id }) { c -> MixCardView(c, papers, itemMotion()) { nav.mix(c.id) } }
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
            onPlay = { if (m.songs.isNotEmpty()) actions.play(m.songs, from = m.origin) },
            onShuffle = { if (m.songs.isNotEmpty()) actions.shuffle(m.songs, m.origin) },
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
                    own = { if (it == dev.nori.music.ffi.library.PageAction.Refresh) ({ vm.refresh() }) else null },
                )
            },
        ) {
            if (m.songs.isEmpty()) item(key = "empty") {
                EmptyNote(if (m.favourites) Note.NO_FAVOURITE_SONGS else Note.NOTHING_TO_MIX)
            }
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, animated = true, from = m.origin, pageWhole = whole, table = true)
        }
    }
}

/**
 * A smart playlist's rules, on the server. Its owner and an admin edit them; for anyone else, and for a
 * profile signed in with an API key, they show as they are. An empty [id] is a new playlist.
 */
@Composable
fun SmartEditScreen(id: String, vm: SmartViewModel = viewModel()) {
    LaunchedEffect(id) { if (id.isNotEmpty()) vm.open(id) }
    val load by vm.record.collectAsStateWithLifecycle()
    if (id.isEmpty()) SmartEditor(id, null, vm) else LoadBox(load) { record -> SmartEditor(id, record, vm) }
}

@Composable
private fun SmartEditor(id: String, record: SmartRecord?, vm: SmartViewModel) {
    val nav = LocalNav.current
    val editable = record == null || (record.smart.editable && LocalRules.current.editsRules)
    val opened = remember(record) { vm.formOf(record) }
    var name by remember(opened) { mutableStateOf(opened.name) }
    var public by remember(opened) { mutableStateOf(opened.public) }
    var draft by remember(opened) { mutableStateOf(opened.draft) }
    var percent by remember(opened) { mutableStateOf(opened.draft.limit is dev.nori.music.ffi.library.DraftLimit.Percent) }
    var limit by remember(opened) { mutableStateOf(dev.nori.music.ffi.library.rulesLimitText(opened.draft.limit)) }
    var error by remember { mutableStateOf<String?>(null) }
    var deleting by remember { mutableStateOf<SmartRecord?>(null) }
    val playlists by vm.playlists.collectAsStateWithLifecycle()
    // Changes are not dropped by a stray back: back asks first.
    val changed = editable && (name != opened.name || public != opened.public || draft != opened.draft)
    val pages = LocalPages.current!!
    DisposableEffect(changed) { pages.asks = changed; onDispose { pages.asks = false } }
    var asking by remember { mutableStateOf(false) }
    BackHandler(changed) { asking = true }
    NoriDialog(asking, { asking = false }) {
        AlertCard(
            title = { Text(say.discardChanges) },
            confirmButton = { TextAction(say.discard, { asking = false; pages.asks = false; nav.back() }, destructive = true) },
            dismissButton = { TextAction(say.keepEditing, { asking = false }) },
        )
    }
    // The playlist's page is under the editor: a deleted playlist leaves both.
    DeleteQuestion(deleting, { it.name }, { r -> vm.delete(r.id, { pages.asks = false; nav.back(); nav.back() }, { error = it }) }, { deleting = null })
    val fields = remember { dev.nori.music.ffi.library.rulesFields() }
    val sorts = remember { dev.nori.music.ffi.library.rulesSortFields() }
    fun typed(text: String, asPercent: Boolean) {
        limit = text
        percent = asPercent
        draft = draft.copy(limit = dev.nori.music.ffi.library.rulesLimitTyped(text, asPercent))
    }
    Column(Modifier.underStatusBar().verticalScroll(rememberScrollState()).padding(top = LocalStatusRoom.current, bottom = 24.dp + LocalChromeInset.current)) {
        LargeTitle(if (record == null) say.newSmartPlaylist else say.smartPlaylist) {
            if (editable) TextAction(say.save, {
                error = vm.save(id, opened, SmartForm(name, public, draft), { pages.asks = false; nav.back() }, { error = it })
            })
        }
        if (!editable) Text(
            say.smartNote(record?.smart?.editable == true), Modifier.padding(horizontal = Space.gutter, vertical = 4.dp),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        GroupCard(Modifier.padding(top = 8.dp)) {
            GroupField(name, { name = it }, placeholder = say.name, enabled = editable, divider = editable || record != null)
            if (record != null && !editable) GroupRow(say.owner, value = record.owner, divider = true)
            if (editable) GroupRow(say.publicPlaylist, { public = !public }, divider = false) { NoriSwitch(public, null) }
        }
        if (record == null) {
            GroupLabel(say.startFrom)
            LazyRow(Modifier.bleedsToEdges(), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                items(vm.templates, key = { it.builtin.name }) { t ->
                    Chip(say.smartBuiltin(t.builtin), false) {
                        draft = dev.nori.music.ffi.library.rulesDraftOpen(t.rulesJson)
                        if (name.isBlank()) name = say.smartBuiltin(t.builtin)
                        limit = dev.nori.music.ffi.library.rulesLimitText(draft.limit)
                        percent = false
                    }
                }
            }
        }
        GroupLabel(say.rules)
        GroupCard {
            MatchChips(draft.all, editable) { draft = draft.copy(all = it) }
            Hairline(GROUP_INSET)
            draft.rows.forEachIndexed { i, row ->
                when (row) {
                    is DraftRow.Leaf -> LeafLines(
                        row.leaf, fields, playlists, editable,
                        onLeaf = { leaf -> draft = draft.copy(rows = draft.rows.toMutableList().also { it[i] = DraftRow.Leaf(leaf) }) },
                        onField = { draft = dev.nori.music.ffi.library.rulesDraftSetField(draft, i.toUInt(), null, it) },
                        onTag = { draft = dev.nori.music.ffi.library.rulesDraftSetTag(draft, i.toUInt(), null) },
                        onOp = { draft = dev.nori.music.ffi.library.rulesDraftSetOp(draft, i.toUInt(), null, it) },
                        onRemove = { draft = dev.nori.music.ffi.library.rulesDraftRemove(draft, null, i.toUInt()) },
                    )
                    is DraftRow.Group -> Column(Modifier.padding(start = 12.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(Iconoir.MagicWand, null, Modifier.padding(start = GROUP_INSET).size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                            MatchChips(row.all, editable) { all -> draft = draft.copy(rows = draft.rows.toMutableList().also { it[i] = row.copy(all = all) }) }
                        }
                        row.leaves.forEachIndexed { j, leaf ->
                            LeafLines(
                                leaf, fields, playlists, editable,
                                onLeaf = { l -> draft = draft.copy(rows = draft.rows.toMutableList().also { it[i] = row.copy(leaves = row.leaves.toMutableList().also { ls -> ls[j] = l }) }) },
                                onField = { draft = dev.nori.music.ffi.library.rulesDraftSetField(draft, i.toUInt(), j.toUInt(), it) },
                                onTag = { draft = dev.nori.music.ffi.library.rulesDraftSetTag(draft, i.toUInt(), j.toUInt()) },
                                onOp = { draft = dev.nori.music.ffi.library.rulesDraftSetOp(draft, i.toUInt(), j.toUInt(), it) },
                                onRemove = { draft = dev.nori.music.ffi.library.rulesDraftRemove(draft, i.toUInt(), j.toUInt()) },
                            )
                        }
                        if (editable) GroupRow(say.addRule, { draft = dev.nori.music.ffi.library.rulesDraftAddRule(draft, i.toUInt()) }, icon = Iconoir.Plus, divider = true)
                    }
                }
            }
            if (editable) {
                GroupRow(say.addRule, { draft = dev.nori.music.ffi.library.rulesDraftAddRule(draft, null) }, icon = Iconoir.Plus)
                GroupRow(say.addGroup, { draft = dev.nori.music.ffi.library.rulesDraftAddGroup(draft) }, icon = Iconoir.Plus, divider = false)
            }
        }
        GroupLabel(say.order)
        GroupCard {
            draft.sort.forEachIndexed { i, key ->
                GroupRow(say.sortBy) {
                    Pick(key.field, sorts, enabled = editable, label = say::smartField) { f -> draft = draft.copy(sort = draft.sort.toMutableList().also { it[i] = key.copy(field = f) }) }
                }
                GroupRow(say.descending, if (editable) ({ draft = draft.copy(sort = draft.sort.toMutableList().also { it[i] = key.copy(descending = !key.descending) }) }) else null,
                    trailing = {
                        NoriSwitch(key.descending, null, enabled = editable)
                        if (editable) GlyphButton(Iconoir.Xmark, say.remove, quiet = true, iconSize = 18.dp) { draft = draft.copy(sort = draft.sort.filterIndexed { k, _ -> k != i }) }
                    })
            }
            if (editable) GroupRow(say.addSort, { draft = draft.copy(sort = draft.sort + dev.nori.music.ffi.library.DraftSort("title", false)) }, icon = Iconoir.Plus)
            GroupRow(say.limit) {
                Chip(say.songs, !percent) { if (editable) typed(limit, false) }
                Spacer(Modifier.width(6.dp))
                Chip(say.percent, percent) { if (editable) typed(limit, true) }
            }
            GroupField(limit, { typed(it, percent) }, placeholder = say.noLimit, enabled = editable, keyboardOptions = NUMBERS)
            GroupField(draft.refresh, { draft = draft.copy(refresh = it) }, label = say.refreshDelay, placeholder = say.refreshHint, enabled = editable, divider = false)
        }
        error?.let { Text(it, Modifier.padding(Space.gutter), color = MaterialTheme.colorScheme.error) }
        if (editable && record != null) TextAction(say.delete, { deleting = record }, Modifier.padding(horizontal = 8.dp, vertical = 8.dp), destructive = true)
    }
}

private val NUMBERS = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Number)

/** The chips that say whether every rule of a group must match, or any one. */
@Composable
private fun MatchChips(all: Boolean, editable: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.padding(horizontal = GROUP_INSET, vertical = 10.dp), Arrangement.spacedBy(8.dp)) {
        Chip(say.matchAll, all) { if (editable) onChange(true) }
        Chip(say.matchAny, !all) { if (editable) onChange(false) }
    }
}

/**
 * One rule as lines: its field and comparison, then what to compare with (a flag, a playlist, a range's
 * two ends or one value). A rule the form can't show unchanged is its JSON, quiet. Which operators a field
 * takes and what its value is are the core's ([dev.nori.music.ffi.library.rulesRuleShape]).
 */
@Composable
private fun LeafLines(
    leaf: DraftLeaf, fields: List<String>, playlists: List<dev.nori.music.ffi.model.Playlist>, editable: Boolean,
    onLeaf: (DraftLeaf) -> Unit, onField: (String) -> Unit, onTag: () -> Unit, onOp: (String) -> Unit, onRemove: () -> Unit,
) {
    when (leaf) {
        is DraftLeaf.Kept -> {
            Row(Modifier.padding(start = GROUP_INSET, end = 4.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(leaf.json, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 3, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                if (editable) GlyphButton(Iconoir.Xmark, say.removeRule, quiet = true, iconSize = 18.dp, onClick = onRemove)
            }
            Hairline(GROUP_INSET)
        }
        is DraftLeaf.Rule -> {
            val rule = leaf.rule
            val shape = remember(rule.field, rule.tag, rule.op) { dev.nori.music.ffi.library.rulesRuleShape(rule) }
            fun set(next: DraftRule) = onLeaf(DraftLeaf.Rule(next))
            Row(Modifier.padding(start = GROUP_INSET - 8.dp, end = 4.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                // A tag the server adds has no entry of its own: it is typed by name under the line.
                Pick<String?>(if (rule.tag) null else rule.field, fields + listOf<String?>(null), Modifier.weight(1f, fill = false), enabled = editable, label = { it?.let(say::smartField) ?: say.otherTag }) { f -> if (f == null) onTag() else onField(f) }
                Pick(rule.op, shape.ops, enabled = editable, label = say::smartOp) { onOp(it) }
                Spacer(Modifier.weight(1f))
                if (editable) GlyphButton(Iconoir.Xmark, say.removeRule, quiet = true, iconSize = 18.dp, onClick = onRemove)
            }
            if (rule.tag) GroupField(rule.field, { set(rule.copy(field = it)) }, placeholder = say.tagName, enabled = editable)
            when {
                shape.input == dev.nori.music.ffi.library.Input.FLAG -> GroupRow(say.smartFlag(rule.value == "true"), if (editable) ({ set(rule.copy(value = if (rule.value == "true") "false" else "true")) }) else null) {
                    NoriSwitch(rule.value == "true", null, enabled = editable)
                }
                shape.input == dev.nori.music.ffi.library.Input.PLAYLIST -> GroupRow(say.playlist) {
                    val ids = remember(playlists, rule.value) { (playlists.map { it.id } + listOfNotNull(rule.value.takeIf { v -> v.isNotEmpty() && playlists.none { it.id == v } })).distinct() }
                    Pick(rule.value, ids, enabled = editable, label = { id -> playlists.firstOrNull { it.id == id }?.name ?: id.ifEmpty { say.pickPlaylist } }) { set(rule.copy(value = it)) }
                }
                shape.range -> {
                    val number = shape.input == dev.nori.music.ffi.library.Input.NUMBER
                    GroupField(rule.value, { set(rule.copy(value = it)) }, label = say.from, placeholder = say.smartValue(shape.input), enabled = editable, keyboardOptions = if (number) NUMBERS else androidx.compose.foundation.text.KeyboardOptions.Default)
                    GroupField(rule.upper, { set(rule.copy(upper = it)) }, label = say.to, placeholder = say.smartValue(shape.input), enabled = editable, keyboardOptions = if (number) NUMBERS else androidx.compose.foundation.text.KeyboardOptions.Default)
                }
                else -> GroupField(
                    rule.value, { set(rule.copy(value = it)) }, placeholder = say.smartValue(shape.input), enabled = editable,
                    keyboardOptions = if (shape.input == dev.nori.music.ffi.library.Input.NUMBER || shape.input == dev.nori.music.ffi.library.Input.DAYS) NUMBERS else androidx.compose.foundation.text.KeyboardOptions.Default,
                )
            }
        }
    }
}

@Composable
fun HistoryList(actions: ActionsViewModel, vm: HistoryViewModel = viewModel()) {
    val entries by vm.entries.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val rows = rememberSongListState(actions)
    val list = rememberLazyListState()
    LaunchedEffect(list, entries.size) { snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= entries.size - 30 }.collect { if (it) vm.loadMore() } }
    val songs = rememberSealed(remember(entries) { entries.map { it.song } }, actions)
    LazyColumn(Modifier.fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
        item { Row(Modifier.padding(horizontal = 8.dp)) { TextAction(say.listeningStats, nav::stats); TextAction(say.clearHistory, vm::clear) } }
        if (entries.isEmpty()) item { Text(noteText(Note.NO_HISTORY), Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant) }
        songRows(songs, actions, rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, keyPrefix = "h", table = true)
    }
}

/** The year in review, any time of year: everything comes from one query in the core. */
@Composable
fun StatsScreen(vm: HistoryViewModel = viewModel()) {
    var period by remember { mutableStateOf(dev.nori.music.ffi.library.statsPeriodOpened()) }
    var source by remember { mutableStateOf(StatsSource.DEVICE) }
    LaunchedEffect(period, source) { vm.loadStats(period, source) }
    val s by vm.stats.collectAsStateWithLifecycle()
    val server by vm.server.collectAsStateWithLifecycle()
    Column(Modifier.underStatusBar().verticalScroll(rememberScrollState()).padding(top = LocalStatusRoom.current, bottom = 24.dp + LocalChromeInset.current)) {
        LargeTitle(say.listening)
        LazyRow(Modifier.bleedsToEdges(), contentPadding = edgePadding(horizontal = Space.gutter, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            items(StatsSource.entries) { from -> Chip(say.statsSource(from), source == from) { source = from } }
        }
        LazyRow(Modifier.bleedsToEdges(), contentPadding = edgePadding(horizontal = Space.gutter, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            items(StatsPeriod.entries) { p -> Chip(say.statsPeriod(p), period == p) { period = p } }
        }
        val page = s ?: return@Column
        val st = page.stats
        val tiles = remember(page) { say.statsTiles(page) }
        val habit = remember(page) { say.statsHabit(page) }
        val headline = remember(page) { say.statsHeadline(page) }
        val fromServer = page.source == StatsSource.SERVER_ACCOUNT

        // The headline: two numbers worth reading from across the room, the rest as a grid of tiles.
        Column(Modifier.padding(horizontal = Space.gutter, vertical = 14.dp)) {
            Text("${st.plays}", style = MaterialTheme.typography.displaySmall)
            Text(headline, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (fromServer) Text(
                say.statsServerNote(server), Modifier.padding(top = 6.dp),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Row(Modifier.padding(horizontal = 14.dp), Arrangement.spacedBy(8.dp)) {
            tiles.take(3).forEach { (value, label) -> StatTile(value, label, Modifier.weight(1f)) }
        }
        Row(Modifier.padding(horizontal = 14.dp, vertical = 8.dp), Arrangement.spacedBy(8.dp)) {
            tiles.drop(3).forEach { (value, label) -> StatTile(value, label, Modifier.weight(1f)) }
        }

        habit?.let { said ->
            SectionTitle(say.whenYouListen)
            HourChart(page.hours)
            Text(
                said,
                Modifier.padding(horizontal = Space.gutter, vertical = 6.dp),
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        if (st.topSongs.isNotEmpty()) SectionTitle(say.topSongs)
        st.topSongs.forEachIndexed { i, t -> RankRow(i + 1, t.song.title, t.song.artist, "${t.plays}") }
        if (st.topArtists.isNotEmpty()) SectionTitle(say.topArtists)
        st.topArtists.forEachIndexed { i, t -> RankRow(i + 1, t.name, if (fromServer) "" else duration(t.listenedMs / 1000), "${t.plays}") }
        if (st.topAlbums.isNotEmpty()) SectionTitle(say.topAlbums)
        st.topAlbums.forEachIndexed { i, t -> RankRow(i + 1, t.name, "", "${t.plays}") }
        if (st.topGenres.isNotEmpty()) SectionTitle(say.topGenres)
        st.topGenres.forEachIndexed { i, t -> RankRow(i + 1, t.name, "", "${t.plays}") }
    }
}

/** One number and what it counts, on its own plate. */
@Composable
private fun StatTile(value: String, label: String, modifier: Modifier = Modifier) {
    Surface(
        shape = CardShape, color = LocalLook.current.color(dev.nori.music.look.CoverLook.VEIL_6),
        contentColor = MaterialTheme.colorScheme.onSurface, modifier = modifier,
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 12.dp)) {
            Text(value, style = MaterialTheme.typography.headlineSmall, maxLines = 1)
            Caption(label, Modifier.padding(top = 2.dp))
        }
    }
}

/** The hours marked under the listening-day chart. */
private val HOUR_TICKS = listOf("00", "06", "12", "18", "23")

/** Twenty-four bars, drawn: the shape of a listening day says more than "most around 20:00" alone. */
@Composable
private fun HourChart(perHour: List<Float>) {
    val bar = MaterialTheme.colorScheme.onSurface
    val dim = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.12f)
    Column(Modifier.padding(horizontal = Space.gutter)) {
        androidx.compose.foundation.Canvas(Modifier.fillMaxWidth().height(96.dp)) {
            val gap = size.width / 24f * 0.28f
            val w = size.width / 24f - gap
            perHour.forEachIndexed { h, share ->
                val x = h * (w + gap)
                val tall = size.height * share
                drawRoundRect(dim, androidx.compose.ui.geometry.Offset(x, 0f), androidx.compose.ui.geometry.Size(w, size.height), androidx.compose.ui.geometry.CornerRadius(w / 2f, w / 2f))
                if (share > 0f) drawRoundRect(
                    bar, androidx.compose.ui.geometry.Offset(x, size.height - tall),
                    androidx.compose.ui.geometry.Size(w, tall), androidx.compose.ui.geometry.CornerRadius(w / 2f, w / 2f),
                )
            }
        }
        Row(Modifier.fillMaxWidth().padding(top = 4.dp), Arrangement.SpaceBetween) {
            HOUR_TICKS.forEach { Caption(it) }
        }
    }
}

/** A place in a chart: rank, what it is, and how often. */
@Composable
private fun RankRow(rank: Int, title: String, subtitle: String, count: String) =
    NavRow(title, subtitle = subtitle, trailing = count, leadingText = "$rank")
